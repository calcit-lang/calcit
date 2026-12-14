//! Perceus-native JSON, Cirru EDN, and monomorphized `DataShape` codecs.
//!
//! All buffers, intermediate AST arenas, growable string builders, and decoded
//! values allocate through Perceus `FN_ALLOC` and release through `FN_FREE` /
//! `FN_RC_DROP`, maintaining a single `$live_allocs` ledger with zero leaks on
//! both `:ok` and `:err` paths.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use calcit_core::calcit::{CalcitNumericRefinement, CalcitProc, CalcitTypeAnnotation};
use calcit_core::perceus_rc::{PerceusDefKind, PerceusExpr, PerceusExprKind, PerceusProgram};
use calcit_core::typed_ir::TypedLiteral;
use cirru_edn::EdnTag;
use wasm_encoder::{BlockType, CodeSection, Function, FunctionSection, Ieee64, Instruction, TypeSection, ValType};

use crate::compiled_fn::CompiledFn;
use crate::number_format;
use crate::number_parse::{compile_number_parse_slice, compile_number_parse_slice_validator};
use crate::perceus_codegen::{
  CompileEnv, DESC_BUFFER, DESC_LIST_HEAP, DESC_LIST_SCALAR, DESC_REF_HEAP, DESC_REF_SCALAR, DESC_SET_HEAP, DESC_SET_SCALAR,
  DESC_STRING, EnumLayout, FN_ALLOC, FN_DISPATCH_EQ_BORROW, FN_F64_TO_STR, FN_FREE, FN_LIST_PREPARE_APPEND, FN_MAP_PREPARE_INSERT,
  FN_MAP_PREPARE_OVERWRITE, FN_RC_DROP, FN_RC_DUP, FN_STR_EQ_BORROW, FN_STR_FROM_RODATA, FREE_LIST_MAX_BYTES, LARGE_BLOCK_SIZE_TAG,
  LocalEffTypeMap, MIN_ALLOC_BYTES, PerceusCodegenError, PerceusWasmCtx, StructLayout, TypeRegistry, classify_ownership,
  compute_header_size_tag, effective_ownership, extract_applied_type_args, extract_list_elem_type, extract_map_kv_types,
  extract_set_elem_type, intern_wasm_sig, map_desc_id, mem_f64, mem_i32, mem_u8, resolve_effective_expr_type,
  resolve_enum_variant_payload_type, unwrap_schema_alias, wasm_val_type,
};

// ---------------------------------------------------------------------------
// Compile-Time DataShape JSON Parser (zero external crate dependencies)
// ---------------------------------------------------------------------------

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
  },
  Enum {
    id: String,
    name: String,
    variants: Vec<(String, Vec<usize>)>,
  },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ShapeGraph {
  pub(crate) root: usize,
  pub(crate) nodes: Vec<ShapeNode>,
}

impl ShapeGraph {
  fn contains_record(&self, root: usize) -> bool {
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
        _ => {}
      }
    }
    false
  }
}

#[derive(Clone, Debug)]
enum MiniJson {
  Null,
  #[allow(dead_code)]
  Bool(bool),
  Num(i64),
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

  fn as_usize(&self) -> Option<usize> {
    match self {
      MiniJson::Num(n) if *n >= 0 => Some(*n as usize),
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
        let s = std::str::from_utf8(&self.bytes[start..self.pos]).map_err(|e| e.to_string())?;
        let n = s.parse::<i64>().map_err(|e| e.to_string())?;
        Ok(MiniJson::Num(n))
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
        ShapeNode::Struct { id, name, fields }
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
      _ => true,
    };
    if !valid_children {
      return Err(format!("DataShape node {index} has an out-of-bounds child index"));
    }
  }
  Ok(ShapeGraph { root, nodes })
}

fn shape_node_to_type_annotation(
  graph: &ShapeGraph,
  idx: usize,
  registry: &TypeRegistry,
  depth: usize,
) -> Result<Arc<CalcitTypeAnnotation>, String> {
  shape_node_to_type_annotation_with_opts(graph, idx, registry, depth, false)
}

fn shape_node_to_type_annotation_with_opts(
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
    ShapeNode::String | ShapeNode::Symbol => Ok(Arc::new(CalcitTypeAnnotation::String)),
    ShapeNode::Tag => Ok(Arc::new(CalcitTypeAnnotation::Tag)),
    ShapeNode::Buffer => Ok(Arc::new(CalcitTypeAnnotation::Buffer)),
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
    ShapeNode::Struct { id, name, fields } => {
      if let Some(def) = registry
        .named_structs
        .get(id.as_str())
        .or_else(|| registry.named_structs.get(name.as_str()))
      {
        if def.generics.is_empty() {
          return Ok(Arc::new(CalcitTypeAnnotation::StructValue(def.clone())));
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
          return Ok(Arc::new(CalcitTypeAnnotation::EnumValue(def.clone())));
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
  }
}

// ---------------------------------------------------------------------------
// Module Codec Plan & Program Pre-Pass
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct EdnShapeDecoderSpec {
  shape_json: String,
  graph: ShapeGraph,
  node_types: Vec<Arc<CalcitTypeAnnotation>>,
  node_fn_indices: Vec<u32>,
  entry_try_fn_idx: u32,
}

#[derive(Clone, Debug)]
enum MapDecodeInputKind {
  JsonValue,
  EdnValue,
  TypedMap {
    key_ty: Arc<CalcitTypeAnnotation>,
    val_ty: Arc<CalcitTypeAnnotation>,
  },
  TypedList {
    elem_ty: Arc<CalcitTypeAnnotation>,
  },
}

#[derive(Clone, Debug)]
struct MapShapeDecoderSpec {
  key: String,
  input_kind: MapDecodeInputKind,
  graph: ShapeGraph,
  node_types: Vec<Arc<CalcitTypeAnnotation>>,
  node_fn_indices: Vec<u32>,
  entry_try_fn_idx: u32,
  child_key_decoder_key: Option<String>,
  child_val_decoder_key: Option<String>,
}

#[derive(Clone, Debug)]
struct MapEncodeTask {
  node_idx: usize,
  in_ty: Arc<CalcitTypeAnnotation>,
  out_ty: Arc<CalcitTypeAnnotation>,
  fn_idx: u32,
}

#[derive(Clone, Debug)]
struct MapShapeEncoderSpec {
  graph: ShapeGraph,
  node_in_types: Vec<Arc<CalcitTypeAnnotation>>,
  tasks: Vec<MapEncodeTask>,
  task_lookup: HashMap<(usize, String), usize>,
  root_task_idx: usize,
  entry_fn_idx: u32,
}

#[derive(Clone, Debug)]
struct JsonSerializeSpec {
  ty: Arc<CalcitTypeAnnotation>,
  pretty: bool,
  fn_idx: u32,
}

#[derive(Clone, Debug)]
struct EdnFormatSpec {
  ty: Arc<CalcitTypeAnnotation>,
  fn_idx: u32,
}

#[derive(Default)]
pub(crate) struct CodecModulePlan {
  number_fns: Vec<CompiledFn>,
  pub(crate) number_format_idx: Option<u32>,
  pub(crate) number_format_fixed_idx: Option<u32>,
  number_parse_idx: Option<u32>,
  edn_number_validator_idx: Option<u32>,
  pub(crate) number_format_data: Vec<u8>,
  uses_sb: bool,
  uses_json_eq: bool,
  uses_edn_eq: bool,
  uses_json_fmt_dynamic: bool,
  uses_json_fmt_ev: bool,
  uses_edn_fmt_dynamic: bool,
  uses_json_parse: bool,
  uses_cirru_parser: bool,
  uses_edn_value_parse: bool,
  uses_number_parse: bool,

  fn_sb_new: u32,
  fn_sb_ensure: u32,
  fn_sb_push_u8: u32,
  fn_sb_push_bytes: u32,
  fn_sb_push_indent: u32,
  fn_sb_push_json_str: u32,
  fn_sb_push_cirru_token: u32,
  fn_sb_push_json_f64: u32,
  fn_sb_push_edn_f64: u32,
  uses_edn_number_format: bool,
  uses_number_format: bool,
  fn_sb_finish: u32,
  fn_sb_free: u32,

  fn_json_eq: u32,
  fn_edn_eq: u32,
  fn_json_fmt_jv: u32,
  fn_json_fmt_ev: u32,
  fn_edn_fmt_ev: u32,

  fn_parse_num_slice: u32,
  fn_parse_edn_number: u32,
  fn_json_skip_ws: u32,
  fn_json_parse_str: u32,
  fn_json_parse_val: u32,
  fn_json_parse_entry: u32,

  fn_cirru_alloc_node: u32,
  fn_cirru_push_child: u32,
  fn_cirru_same_form: u32,
  fn_cirru_has_later_key: u32,
  fn_cirru_parse_items: u32,
  fn_cirru_append_form: u32,
  fn_cirru_parse: u32,
  fn_cirru_free_arena: u32,
  fn_edn_parse_ev_node: u32,
  fn_edn_parse_ev_entry: u32,

  json_serializers: BTreeMap<String, JsonSerializeSpec>,
  edn_formatters: BTreeMap<String, EdnFormatSpec>,
  edn_decoders: BTreeMap<String, EdnShapeDecoderSpec>,
  map_decoders: BTreeMap<String, MapShapeDecoderSpec>,
  map_encoders: BTreeMap<String, MapShapeEncoderSpec>,
}

fn is_nominal_named(ty: &CalcitTypeAnnotation, short_name: &str) -> bool {
  if let Some(exp) = unwrap_schema_alias(ty) {
    return is_nominal_named(exp.as_ref(), short_name);
  }
  let is_core_identity = |name: &str| {
    let stripped = name.trim_start_matches('\'');
    stripped == short_name || stripped.strip_prefix("calcit.core/") == Some(short_name)
  };
  match ty {
    CalcitTypeAnnotation::TypeRef(name, _) => is_core_identity(name),
    CalcitTypeAnnotation::Enum(def, _) | CalcitTypeAnnotation::EnumValue(def) => {
      is_core_identity(def.definition_ref().map_or_else(|| def.name().ref_str(), AsRef::as_ref))
    }
    _ => false,
  }
}

fn result_str_err_type(ok_ty: Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("calcit.core/Result"),
    Arc::new(vec![ok_ty, Arc::new(CalcitTypeAnnotation::String)]),
  ))
}

pub(crate) fn prepare_codecs_for_program(
  program: &PerceusProgram,
  registry: &mut TypeRegistry,
) -> Result<CodecModulePlan, PerceusCodegenError> {
  let mut plan = CodecModulePlan::default();

  for (ns, module) in &program.modules {
    for (def_name, def) in &module.defs {
      let owner = format!("{ns}/{def_name}");
      match &def.kind {
        PerceusDefKind::Function(f) => {
          let mut local_types = LocalEffTypeMap::new();
          for p in &f.params {
            scan_type_for_eq(&mut plan, p.ty.as_ref());
            local_types.entry(p.local()).or_default().push(p.ty.clone());
          }
          scan_type_for_eq(&mut plan, f.return_ty.as_ref());
          for expr in &f.body {
            scan_expr_for_codecs(&owner, expr, &mut local_types, &mut plan, registry)?;
          }
        }
        PerceusDefKind::GlobalRef { init, value_ty } => {
          scan_type_for_eq(&mut plan, value_ty.as_ref());
          let mut local_types = LocalEffTypeMap::new();
          scan_expr_for_codecs(&owner, init, &mut local_types, &mut plan, registry)?;
        }
        PerceusDefKind::Const(e) => {
          let mut local_types = LocalEffTypeMap::new();
          scan_expr_for_codecs(&owner, e, &mut local_types, &mut plan, registry)?;
        }
        PerceusDefKind::ImplDef(impl_def) => {
          for (m_tag, m_expr) in &impl_def.methods {
            let m_owner = format!("{owner}.{}", m_tag.ref_str());
            let mut local_types = LocalEffTypeMap::new();
            scan_expr_for_codecs(&m_owner, m_expr, &mut local_types, &mut plan, registry)?;
          }
        }
        _ => {}
      }
    }
  }

  if plan.uses_json_parse {
    let jv_ty = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/JsonValue"),
      Arc::new(Vec::new()),
    ));
    registry.collect_type(jv_ty.as_ref());
    registry.collect_type(result_str_err_type(jv_ty).as_ref());
    registry.uses_heap_list = true;
    registry.uses_heap_map = true;
    plan.uses_sb = true;
    registry.intern_string(b"invalid JSON syntax");
  }
  if plan.uses_edn_value_parse {
    let ev_ty = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/EdnValue"),
      Arc::new(Vec::new()),
    ));
    registry.collect_type(ev_ty.as_ref());
    registry.collect_type(result_str_err_type(ev_ty).as_ref());
    registry.uses_heap_list = true;
    registry.uses_heap_set = true;
    registry.uses_heap_map = true;
    plan.uses_cirru_parser = true;
    plan.uses_sb = true;
    plan.uses_edn_eq = true;
    registry.intern_string(b"invalid Cirru EDN syntax");
  }
  if plan.uses_cirru_parser {
    plan.uses_sb = true;
    registry.intern_string(b"invalid Cirru EDN syntax");
    registry.intern_string(b"Cirru EDN failed DataShape validation");
    registry.intern_string(b"E_WASM_EDN_ENUM: Cirru EDN enum type, variant, or payload does not match the requested type");
    registry.intern_string(b"E_WASM_EDN_STRUCT: Cirru EDN struct type or fields do not match the requested type");
  }
  if !plan.map_decoders.is_empty() {
    registry.intern_string(b"map value failed DataShape validation");
  }
  if plan.uses_sb {
    for lit in [
      "null", "true", "false", "nil", "&unit", "do ", "\n", " ", ",", ":", "\"", "[", "]", "{", "}", "%{}", "(%{}", "%::", "(%::",
      "[]", "([]", "([])", "{}", "#{}", "(#{}", "(#{})", "(", ")", "({}", "({})", "|", "\"|", " at ",
    ] {
      registry.intern_string(lit.as_bytes());
    }
    registry.uses_str_format = true;
    registry.ensure_scalar_format_strings();
  }

  Ok(plan)
}

fn scan_type_for_eq(plan: &mut CodecModulePlan, ty: &CalcitTypeAnnotation) {
  if is_nominal_named(ty, "JsonValue") {
    plan.uses_json_eq = true;
  }
  if is_nominal_named(ty, "EdnValue") {
    plan.uses_edn_eq = true;
  }
  match ty {
    CalcitTypeAnnotation::List(i) | CalcitTypeAnnotation::Set(i) | CalcitTypeAnnotation::Ref(i, _) => {
      scan_type_for_eq(plan, i.as_ref());
    }
    CalcitTypeAnnotation::Map(k, v) => {
      scan_type_for_eq(plan, k.as_ref());
      scan_type_for_eq(plan, v.as_ref());
    }
    CalcitTypeAnnotation::Enum(_, args)
    | CalcitTypeAnnotation::Struct(_, args)
    | CalcitTypeAnnotation::TypeRef(_, args)
    | CalcitTypeAnnotation::Tuple(args) => {
      for a in args.iter() {
        scan_type_for_eq(plan, a.as_ref());
      }
    }
    _ => {}
  }
}

fn json_empty_map(ty: &CalcitTypeAnnotation) -> bool {
  extract_map_kv_types(ty).is_some_and(|(key, value)| [key, value].iter().any(|ty| matches!(ty.as_ref(), CalcitTypeAnnotation::Never)))
}

fn json_serializer_key(registry: &TypeRegistry, ty: &CalcitTypeAnnotation, pretty: bool) -> Option<String> {
  let key = if json_empty_map(ty) {
    "empty-map".to_owned()
  } else {
    registry.monomorphized_type_key(ty, 0)?
  };
  Some(format!("json:{}:{key}", if pretty { "pretty" } else { "compact" }))
}

fn register_json_serializer_for_type(
  owner: &str,
  ty: &Arc<CalcitTypeAnnotation>,
  pretty: bool,
  plan: &mut CodecModulePlan,
  registry: &mut TypeRegistry,
  depth: usize,
) -> Result<String, PerceusCodegenError> {
  if depth > 40 {
    return Err(PerceusCodegenError::new(owner, "JSON serializer type nesting exceeded limit"));
  }
  plan.uses_sb = true;
  let norm = unwrap_schema_alias(ty.as_ref()).unwrap_or_else(|| ty.clone());
  registry.collect_type(norm.as_ref());
  if is_nominal_named(norm.as_ref(), "JsonValue") {
    plan.uses_json_fmt_dynamic = true;
    plan.uses_json_eq = true;
  }
  if is_nominal_named(norm.as_ref(), "EdnValue") {
    plan.uses_json_fmt_ev = true;
    plan.uses_edn_eq = true;
  }
  let full_key = json_serializer_key(registry, norm.as_ref(), pretty)
    .ok_or_else(|| PerceusCodegenError::new(owner, format!("cannot serialize non-concrete type `{norm:?}` to JSON")))?;
  if plan.json_serializers.contains_key(&full_key) {
    return Ok(full_key);
  }
  plan.json_serializers.insert(
    full_key.clone(),
    JsonSerializeSpec {
      ty: norm.clone(),
      pretty,
      fn_idx: 0,
    },
  );

  // An uninhabited key or value type leaves no entries to serialize.
  if json_empty_map(norm.as_ref()) {
    registry.intern_string(b"{}");
    return Ok(full_key);
  }

  // Recursively register child types and intern field/variant names.
  if let Some(elem) = extract_list_elem_type(norm.as_ref()).or_else(|| extract_set_elem_type(norm.as_ref())) {
    register_json_serializer_for_type(owner, &elem, pretty, plan, registry, depth + 1)?;
  } else if let Some((kt, vt)) = extract_map_kv_types(norm.as_ref()) {
    let key = unwrap_schema_alias(kt.as_ref()).unwrap_or_else(|| kt.clone());
    if !matches!(
      key.as_ref(),
      CalcitTypeAnnotation::Tag | CalcitTypeAnnotation::String | CalcitTypeAnnotation::Never
    ) {
      return Err(PerceusCodegenError::new(owner, "JSON object keys must be String or Tag"));
    }
    register_json_serializer_for_type(owner, &key, false, plan, registry, depth + 1)?;
    register_json_serializer_for_type(owner, &vt, pretty, plan, registry, depth + 1)?;
  } else if let CalcitTypeAnnotation::Tuple(slots) = norm.as_ref() {
    for s in slots.iter() {
      register_json_serializer_for_type(owner, s, pretty, plan, registry, depth + 1)?;
    }
  } else if let Some(tmpl) = registry.resolve_struct_template(None, norm.as_ref()) {
    let applied = extract_applied_type_args(norm.as_ref());
    let mut bindings = HashMap::new();
    for (g, a) in tmpl.generics.iter().zip(applied.iter()) {
      bindings.insert(g.clone(), a.clone());
    }
    for f in &tmpl.fields {
      registry.intern_string(f.tag.ref_str().as_bytes());
      let fty = if bindings.is_empty() {
        f.ty.clone()
      } else {
        f.ty.substitute_type_vars(&bindings)
      };
      register_json_serializer_for_type(owner, &fty, pretty, plan, registry, depth + 1)?;
    }
  } else if !is_nominal_named(norm.as_ref(), "JsonValue")
    && !is_nominal_named(norm.as_ref(), "EdnValue")
    && let Some(tmpl) = registry.resolve_enum_template(None, norm.as_ref())
  {
    let applied = extract_applied_type_args(norm.as_ref());
    let mut bindings = HashMap::new();
    for (g, a) in tmpl.generics.iter().zip(applied.iter()) {
      bindings.insert(g.clone(), a.clone());
    }
    for v in &tmpl.variants {
      registry.intern_string(v.tag.ref_str().as_bytes());
      for pt in &v.payload_types {
        let sub = if bindings.is_empty() {
          pt.clone()
        } else {
          pt.substitute_type_vars(&bindings)
        };
        register_json_serializer_for_type(owner, &sub, pretty, plan, registry, depth + 1)?;
      }
    }
  }
  Ok(full_key)
}

fn register_edn_formatter_for_type(
  owner: &str,
  ty: &Arc<CalcitTypeAnnotation>,
  plan: &mut CodecModulePlan,
  registry: &mut TypeRegistry,
  depth: usize,
) -> Result<String, PerceusCodegenError> {
  if depth > 40 {
    return Err(PerceusCodegenError::new(owner, "Cirru EDN formatter type nesting exceeded limit"));
  }
  plan.uses_sb = true;
  let norm = unwrap_schema_alias(ty.as_ref()).unwrap_or_else(|| ty.clone());
  registry.collect_type(norm.as_ref());
  if matches!(
    norm.as_ref(),
    CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_) | CalcitTypeAnnotation::AnonymousEnum
  ) || matches!(norm.as_ref(), CalcitTypeAnnotation::EnumValue(d) if d.definition_ref().map(|r| r.as_ref()) == Some("calcit.core/AnonymousEnum"))
  {
    plan.uses_edn_number_format = true;
  }
  if is_nominal_named(norm.as_ref(), "EdnValue") {
    plan.uses_edn_fmt_dynamic = true;
    plan.uses_edn_number_format = true;
    plan.uses_edn_eq = true;
  }
  let base_key = registry
    .monomorphized_type_key(norm.as_ref(), 0)
    .ok_or_else(|| PerceusCodegenError::new(owner, format!("cannot format non-concrete type `{norm:?}` to Cirru EDN")))?;
  let full_key = format!("edn:{base_key}");
  if plan.edn_formatters.contains_key(&full_key) {
    return Ok(full_key);
  }
  plan.edn_formatters.insert(
    full_key.clone(),
    EdnFormatSpec {
      ty: norm.clone(),
      fn_idx: 0,
    },
  );

  if let CalcitTypeAnnotation::Nullable(inner, _) = norm.as_ref() {
    register_edn_formatter_for_type(owner, inner, plan, registry, depth + 1)?;
  } else if let Some(elem) = extract_list_elem_type(norm.as_ref()).or_else(|| extract_set_elem_type(norm.as_ref())) {
    register_edn_formatter_for_type(owner, &elem, plan, registry, depth + 1)?;
  } else if let Some((kt, vt)) = extract_map_kv_types(norm.as_ref()) {
    register_edn_formatter_for_type(owner, &kt, plan, registry, depth + 1)?;
    register_edn_formatter_for_type(owner, &vt, plan, registry, depth + 1)?;
  } else if let CalcitTypeAnnotation::Tuple(slots) = norm.as_ref() {
    for s in slots.iter() {
      register_edn_formatter_for_type(owner, s, plan, registry, depth + 1)?;
    }
  } else if let Some(tmpl) = registry.resolve_struct_template(None, norm.as_ref()) {
    let short_name = tmpl.base_key.rsplit_once('/').map(|(_, s)| s).unwrap_or(&tmpl.base_key);
    registry.intern_string(format!("'{short_name}").as_bytes());
    let applied = extract_applied_type_args(norm.as_ref());
    let mut bindings = HashMap::new();
    for (g, a) in tmpl.generics.iter().zip(applied.iter()) {
      bindings.insert(g.clone(), a.clone());
    }
    for f in &tmpl.fields {
      registry.intern_string(format!(":{}", f.tag.ref_str()).as_bytes());
      let fty = if bindings.is_empty() {
        f.ty.clone()
      } else {
        f.ty.substitute_type_vars(&bindings)
      };
      register_edn_formatter_for_type(owner, &fty, plan, registry, depth + 1)?;
    }
  } else if !is_nominal_named(norm.as_ref(), "EdnValue")
    && let Some(tmpl) = registry.resolve_enum_template(None, norm.as_ref())
  {
    let short_name = tmpl.base_key.rsplit_once('/').map(|(_, s)| s).unwrap_or(&tmpl.base_key);
    registry.intern_string(format!("'{short_name}").as_bytes());
    let applied = extract_applied_type_args(norm.as_ref());
    let mut bindings = HashMap::new();
    for (g, a) in tmpl.generics.iter().zip(applied.iter()) {
      bindings.insert(g.clone(), a.clone());
    }
    for v in &tmpl.variants {
      registry.intern_string(format!("'{}", v.tag.ref_str()).as_bytes());
      for pt in &v.payload_types {
        let sub = if bindings.is_empty() {
          pt.clone()
        } else {
          pt.substitute_type_vars(&bindings)
        };
        register_edn_formatter_for_type(owner, &sub, plan, registry, depth + 1)?;
      }
    }
  }
  Ok(full_key)
}

fn option_needs_tagged_some(graph: &ShapeGraph, inner: usize) -> bool {
  match graph.nodes.get(inner) {
    Some(ShapeNode::Nil | ShapeNode::MapOption { .. }) => true,
    Some(ShapeNode::Enum { id, name, .. }) => {
      matches!(id.as_str(), "calcit.core/Option" | "Option") || (id.is_empty() && name == "Option")
    }
    _ => false,
  }
}

fn prepare_shape_graph_types(
  owner: &str,
  graph: &ShapeGraph,
  plan: &mut CodecModulePlan,
  registry: &mut TypeRegistry,
) -> Result<Vec<Arc<CalcitTypeAnnotation>>, PerceusCodegenError> {
  prepare_shape_graph_types_with_opts(owner, graph, plan, registry, false)
}

fn prepare_shape_graph_types_with_opts(
  owner: &str,
  graph: &ShapeGraph,
  plan: &mut CodecModulePlan,
  registry: &mut TypeRegistry,
  allow_ref: bool,
) -> Result<Vec<Arc<CalcitTypeAnnotation>>, PerceusCodegenError> {
  let mut node_types = Vec::with_capacity(graph.nodes.len());
  for idx in 0..graph.nodes.len() {
    let ty = shape_node_to_type_annotation_with_opts(graph, idx, registry, 0, allow_ref)
      .map_err(|msg| PerceusCodegenError::new(owner, msg))?;
    registry.collect_type(ty.as_ref());
    scan_type_for_eq(plan, ty.as_ref());
    match &graph.nodes[idx] {
      ShapeNode::MapOption { inner, .. } => {
        if option_needs_tagged_some(graph, *inner) {
          registry.uses_heap_list = true;
          registry.intern_string(b"some");
        }
      }
      ShapeNode::List(inner) => {
        let inner_ty = shape_node_to_type_annotation_with_opts(graph, *inner, registry, 0, allow_ref)
          .map_err(|msg| PerceusCodegenError::new(owner, msg))?;
        if classify_ownership(inner_ty.as_ref()).is_heap_managed() {
          registry.uses_heap_list = true;
        }
      }
      ShapeNode::Set(inner) => {
        let inner_ty = shape_node_to_type_annotation_with_opts(graph, *inner, registry, 0, allow_ref)
          .map_err(|msg| PerceusCodegenError::new(owner, msg))?;
        if classify_ownership(inner_ty.as_ref()).is_heap_managed() {
          registry.uses_heap_set = true;
        }
      }
      ShapeNode::Map { key, value } => {
        let kt = shape_node_to_type_annotation_with_opts(graph, *key, registry, 0, allow_ref)
          .map_err(|msg| PerceusCodegenError::new(owner, msg))?;
        let vt = shape_node_to_type_annotation_with_opts(graph, *value, registry, 0, allow_ref)
          .map_err(|msg| PerceusCodegenError::new(owner, msg))?;
        if classify_ownership(kt.as_ref()).is_heap_managed() || classify_ownership(vt.as_ref()).is_heap_managed() {
          registry.uses_heap_map = true;
        }
      }
      ShapeNode::Struct { id, name, fields } => {
        registry.intern_string(format!("'{name}").as_bytes());
        registry.intern_string(format!(":{name}").as_bytes());
        if !id.is_empty() {
          registry.intern_string(format!("'{id}").as_bytes());
          registry.intern_string(format!(":{id}").as_bytes());
        }
        for (fname, _) in fields {
          registry.intern_tag(&EdnTag::new(fname.as_str()));
          registry.intern_string(fname.as_bytes());
          registry.intern_string(format!(":{fname}").as_bytes());
          registry.intern_string(format!("|{fname}").as_bytes());
        }
      }
      ShapeNode::Enum { id, name, variants } => {
        if (matches!(id.as_str(), "calcit.core/Option" | "Option") || (id.is_empty() && name == "Option"))
          && let Some(some_inner) = variants.iter().find(|(v, _)| v == "some").and_then(|(_, ps)| ps.first().copied())
          && option_needs_tagged_some(graph, some_inner)
        {
          registry.uses_heap_list = true;
          registry.intern_string(b"some");
        }
        if is_nominal_named(ty.as_ref(), "EdnValue") {
          plan.uses_edn_value_parse = true;
        }
        if is_nominal_named(ty.as_ref(), "JsonValue") {
          plan.uses_json_parse = true;
        }
        registry.intern_string(format!("'{name}").as_bytes());
        registry.intern_string(format!(":{name}").as_bytes());
        if !id.is_empty() {
          registry.intern_string(format!("'{id}").as_bytes());
          registry.intern_string(format!(":{id}").as_bytes());
        }
        for (vname, _) in variants {
          registry.intern_tag(&EdnTag::new(vname.as_str()));
          registry.intern_string(vname.as_bytes());
          registry.intern_string(format!("'{vname}").as_bytes());
          registry.intern_string(format!(":{vname}").as_bytes());
        }
      }
      _ => {}
    }
    node_types.push(ty);
  }
  if let Some(root_ty) = node_types.get(graph.root).cloned() {
    registry.collect_type(result_str_err_type(root_ty).as_ref());
  }
  Ok(node_types)
}

fn register_edn_shape_decoder(
  owner: &str,
  shape_json: &str,
  plan: &mut CodecModulePlan,
  registry: &mut TypeRegistry,
) -> Result<(), PerceusCodegenError> {
  plan.uses_cirru_parser = true;
  plan.uses_sb = true;
  if plan.edn_decoders.contains_key(shape_json) {
    return Ok(());
  }
  let graph = parse_shape_graph_json(shape_json).map_err(|msg| PerceusCodegenError::new(owner, msg))?;
  let node_types = prepare_shape_graph_types(owner, &graph, plan, registry)?;
  let node_count = graph.nodes.len();
  plan.edn_decoders.insert(
    shape_json.to_owned(),
    EdnShapeDecoderSpec {
      shape_json: shape_json.to_owned(),
      graph,
      node_types,
      node_fn_indices: vec![0; node_count],
      entry_try_fn_idx: 0,
    },
  );
  Ok(())
}

fn classify_map_decode_input(
  owner: &str,
  input_ty: &CalcitTypeAnnotation,
) -> Result<(String, MapDecodeInputKind), PerceusCodegenError> {
  if let Some(exp) = unwrap_schema_alias(input_ty) {
    return classify_map_decode_input(owner, exp.as_ref());
  }
  if is_nominal_named(input_ty, "JsonValue") {
    return Ok(("jv".to_owned(), MapDecodeInputKind::JsonValue));
  }
  if is_nominal_named(input_ty, "EdnValue") {
    return Ok(("ev".to_owned(), MapDecodeInputKind::EdnValue));
  }
  if let Some((kt, vt)) = extract_map_kv_types(input_ty) {
    let k_str = format!("{kt:?}");
    let v_str = format!("{vt:?}");
    return Ok((
      format!("map:{k_str}->{v_str}"),
      MapDecodeInputKind::TypedMap { key_ty: kt, val_ty: vt },
    ));
  }
  if let Some(et) = extract_list_elem_type(input_ty)
    && classify_map_decode_input(owner, et.as_ref()).is_ok()
  {
    return Ok((format!("list:{et:?}"), MapDecodeInputKind::TypedList { elem_ty: et }));
  }
  Err(PerceusCodegenError::new(
    owner,
    format!(
      "`decode-map-as` / `try-decode-map-as` on Perceus WASM requires a concrete `JsonValue`, `EdnValue`, or `Map` input, got `{input_ty:?}`"
    ),
  ))
}

fn register_map_shape_decoder(
  owner: &str,
  input_ty: &CalcitTypeAnnotation,
  shape_json: &str,
  plan: &mut CodecModulePlan,
  registry: &mut TypeRegistry,
) -> Result<String, PerceusCodegenError> {
  let graph = parse_shape_graph_json(shape_json).map_err(|msg| PerceusCodegenError::new(owner, msg))?;
  register_map_shape_decoder_graph(owner, input_ty, shape_json, graph, plan, registry)
}

fn register_map_shape_decoder_graph(
  owner: &str,
  input_ty: &CalcitTypeAnnotation,
  shape_key: &str,
  graph: ShapeGraph,
  plan: &mut CodecModulePlan,
  registry: &mut TypeRegistry,
) -> Result<String, PerceusCodegenError> {
  let (in_tag, input_kind) = classify_map_decode_input(owner, input_ty)?;
  let key = format!("{in_tag}::{shape_key}");
  if plan.map_decoders.contains_key(&key) {
    return Ok(key);
  }
  let node_types = prepare_shape_graph_types(owner, &graph, plan, registry)?;
  let mut child_key_decoder_key = None;
  let mut child_val_decoder_key = None;
  if let MapDecodeInputKind::TypedMap { key_ty, val_ty } = &input_kind
    && let ShapeNode::Map {
      key: k_node,
      value: v_node,
    } = graph.nodes[graph.root]
  {
    let target_map_key = registry.monomorphized_type_key(node_types[graph.root].as_ref(), 0);
    let in_map_key = registry.monomorphized_type_key(&CalcitTypeAnnotation::Map(key_ty.clone(), val_ty.clone()), 0);
    if target_map_key != in_map_key {
      let target_k_ty = &node_types[k_node];
      let target_v_ty = &node_types[v_node];
      if classify_ownership(target_k_ty.as_ref()).is_heap_managed() || classify_ownership(target_v_ty.as_ref()).is_heap_managed() {
        registry.uses_heap_map = true;
      }
      scan_type_for_eq(plan, target_k_ty.as_ref());
      if registry.monomorphized_type_key(key_ty.as_ref(), 0) != registry.monomorphized_type_key(target_k_ty.as_ref(), 0)
        && classify_map_decode_input(owner, key_ty.as_ref()).is_ok()
      {
        let sub_graph = ShapeGraph {
          nodes: graph.nodes.clone(),
          root: k_node,
        };
        let sub_shape_key = format!("{shape_key}#node:{k_node}");
        child_key_decoder_key = Some(register_map_shape_decoder_graph(
          owner,
          key_ty.as_ref(),
          &sub_shape_key,
          sub_graph,
          plan,
          registry,
        )?);
      }
      if classify_map_decode_input(owner, val_ty.as_ref()).is_ok() {
        let sub_graph = ShapeGraph {
          nodes: graph.nodes.clone(),
          root: v_node,
        };
        let sub_shape_key = format!("{shape_key}#node:{v_node}");
        child_val_decoder_key = Some(register_map_shape_decoder_graph(
          owner,
          val_ty.as_ref(),
          &sub_shape_key,
          sub_graph,
          plan,
          registry,
        )?);
      }
    }
  } else if let MapDecodeInputKind::TypedList { elem_ty } = &input_kind
    && let ShapeNode::List(elem_node) = graph.nodes[graph.root]
  {
    let target_list_key = registry.monomorphized_type_key(node_types[graph.root].as_ref(), 0);
    let in_list_key = registry.monomorphized_type_key(&CalcitTypeAnnotation::List(elem_ty.clone()), 0);
    if target_list_key != in_list_key {
      let target_e_ty = &node_types[elem_node];
      if classify_ownership(target_e_ty.as_ref()).is_heap_managed() {
        registry.uses_heap_list = true;
      }
      if classify_map_decode_input(owner, elem_ty.as_ref()).is_ok() {
        let sub_graph = ShapeGraph {
          nodes: graph.nodes.clone(),
          root: elem_node,
        };
        let sub_shape_key = format!("{shape_key}#node:{elem_node}");
        child_val_decoder_key = Some(register_map_shape_decoder_graph(
          owner,
          elem_ty.as_ref(),
          &sub_shape_key,
          sub_graph,
          plan,
          registry,
        )?);
      }
    }
  }
  let node_count = graph.nodes.len();
  plan.map_decoders.insert(
    key.clone(),
    MapShapeDecoderSpec {
      key: key.clone(),
      input_kind,
      graph,
      node_types,
      node_fn_indices: vec![0; node_count],
      entry_try_fn_idx: 0,
      child_key_decoder_key,
      child_val_decoder_key,
    },
  );
  Ok(key)
}

fn map_encoder_spec_key(
  owner: &str,
  out_ty: &CalcitTypeAnnotation,
  shape_json: &str,
  registry: &TypeRegistry,
) -> Result<String, PerceusCodegenError> {
  let out_norm = unwrap_schema_alias(out_ty).unwrap_or_else(|| Arc::new(out_ty.clone()));
  let out_key = registry
    .monomorphized_type_key(out_norm.as_ref(), 0)
    .ok_or_else(|| PerceusCodegenError::new(owner, format!("cannot encode-map-as to non-concrete output type `{out_norm:?}`")))?;
  Ok(format!("enc::{out_key}::{shape_json}"))
}

#[allow(clippy::too_many_arguments)]
fn collect_map_encode_task(
  owner: &str,
  graph: &ShapeGraph,
  node_in_types: &[Arc<CalcitTypeAnnotation>],
  node_idx: usize,
  raw_out_ty: &Arc<CalcitTypeAnnotation>,
  tasks: &mut Vec<MapEncodeTask>,
  task_lookup: &mut HashMap<(usize, String), usize>,
  plan: &mut CodecModulePlan,
  registry: &mut TypeRegistry,
  depth: usize,
) -> Result<usize, PerceusCodegenError> {
  if depth > 64 {
    return Err(PerceusCodegenError::new(owner, "encode-map-as DataShape nesting exceeded limit"));
  }
  let out_ty = unwrap_schema_alias(raw_out_ty.as_ref()).unwrap_or_else(|| raw_out_ty.clone());
  registry.collect_type(out_ty.as_ref());
  scan_type_for_eq(plan, out_ty.as_ref());
  let out_key = registry
    .monomorphized_type_key(out_ty.as_ref(), 0)
    .ok_or_else(|| PerceusCodegenError::new(owner, format!("non-concrete encode-map-as target `{out_ty:?}`")))?;
  if let Some(&existing) = task_lookup.get(&(node_idx, out_key.clone())) {
    return Ok(existing);
  }
  let in_ty = unwrap_schema_alias(node_in_types[node_idx].as_ref()).unwrap_or_else(|| node_in_types[node_idx].clone());
  registry.collect_type(in_ty.as_ref());
  let task_idx = tasks.len();
  tasks.push(MapEncodeTask {
    node_idx,
    in_ty: in_ty.clone(),
    out_ty: out_ty.clone(),
    fn_idx: 0,
  });
  task_lookup.insert((node_idx, out_key), task_idx);

  let node = &graph.nodes[node_idx];
  if is_nominal_named(out_ty.as_ref(), "EdnValue") {
    let ev_ty = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/EdnValue"),
      Arc::new(Vec::new()),
    ));
    registry.collect_type(ev_ty.as_ref());
    registry.uses_heap_list = true;
    registry.uses_heap_set = true;
    registry.uses_heap_map = true;
    plan.uses_edn_eq = true;
    let tag_names: Vec<String> = registry.tag_ids.keys().cloned().collect();
    for t in tag_names {
      registry.intern_string(t.as_bytes());
    }
    registry.intern_string(b"");
    if is_nominal_named(in_ty.as_ref(), "EdnValue") {
      return Ok(task_idx);
    }
    match node {
      ShapeNode::Ref(inner) | ShapeNode::MapOption { inner, .. } | ShapeNode::List(inner) | ShapeNode::Set(inner) => {
        collect_map_encode_task(
          owner,
          graph,
          node_in_types,
          *inner,
          &ev_ty,
          tasks,
          task_lookup,
          plan,
          registry,
          depth + 1,
        )?;
      }
      ShapeNode::Tuple(slots) => {
        for &s in slots {
          collect_map_encode_task(
            owner,
            graph,
            node_in_types,
            s,
            &ev_ty,
            tasks,
            task_lookup,
            plan,
            registry,
            depth + 1,
          )?;
        }
      }
      ShapeNode::Map { key, value } => {
        collect_map_encode_task(
          owner,
          graph,
          node_in_types,
          *key,
          &ev_ty,
          tasks,
          task_lookup,
          plan,
          registry,
          depth + 1,
        )?;
        collect_map_encode_task(
          owner,
          graph,
          node_in_types,
          *value,
          &ev_ty,
          tasks,
          task_lookup,
          plan,
          registry,
          depth + 1,
        )?;
      }
      ShapeNode::Struct { fields, .. } => {
        for (fname, fnode) in fields {
          registry.intern_string(fname.as_bytes());
          let actual = match graph.nodes[*fnode] {
            ShapeNode::MapOption { inner, .. } => inner,
            _ => *fnode,
          };
          collect_map_encode_task(
            owner,
            graph,
            node_in_types,
            actual,
            &ev_ty,
            tasks,
            task_lookup,
            plan,
            registry,
            depth + 1,
          )?;
        }
      }
      ShapeNode::Enum { variants, .. } => {
        for (vname, payloads) in variants {
          registry.intern_string(vname.as_bytes());
          for &p in payloads {
            collect_map_encode_task(
              owner,
              graph,
              node_in_types,
              p,
              &ev_ty,
              tasks,
              task_lookup,
              plan,
              registry,
              depth + 1,
            )?;
          }
        }
      }
      _ => {}
    }
    return Ok(task_idx);
  }

  match node {
    ShapeNode::Ref(inner) => {
      let CalcitTypeAnnotation::Ref(out_inner, _) = out_ty.as_ref() else {
        return Err(PerceusCodegenError::new(
          owner,
          format!("expected Ref output for Ref shape, got `{out_ty:?}`"),
        ));
      };
      collect_map_encode_task(
        owner,
        graph,
        node_in_types,
        *inner,
        out_inner,
        tasks,
        task_lookup,
        plan,
        registry,
        depth + 1,
      )?;
    }
    ShapeNode::List(inner) => {
      let out_elem = extract_list_elem_type(out_ty.as_ref())
        .ok_or_else(|| PerceusCodegenError::new(owner, format!("expected List output for List shape, got `{out_ty:?}`")))?;
      if classify_ownership(out_elem.as_ref()).is_heap_managed() {
        registry.uses_heap_list = true;
      }
      collect_map_encode_task(
        owner,
        graph,
        node_in_types,
        *inner,
        &out_elem,
        tasks,
        task_lookup,
        plan,
        registry,
        depth + 1,
      )?;
    }
    ShapeNode::Set(inner) => {
      let out_elem = extract_set_elem_type(out_ty.as_ref())
        .ok_or_else(|| PerceusCodegenError::new(owner, format!("expected Set output for Set shape, got `{out_ty:?}`")))?;
      if classify_ownership(out_elem.as_ref()).is_heap_managed() {
        registry.uses_heap_set = true;
      }
      scan_type_for_eq(plan, out_elem.as_ref());
      collect_map_encode_task(
        owner,
        graph,
        node_in_types,
        *inner,
        &out_elem,
        tasks,
        task_lookup,
        plan,
        registry,
        depth + 1,
      )?;
    }
    ShapeNode::Map { key, value } => {
      let (out_k, out_v) = extract_map_kv_types(out_ty.as_ref())
        .ok_or_else(|| PerceusCodegenError::new(owner, format!("expected Map output for Map shape, got `{out_ty:?}`")))?;
      if classify_ownership(out_k.as_ref()).is_heap_managed() || classify_ownership(out_v.as_ref()).is_heap_managed() {
        registry.uses_heap_map = true;
      }
      collect_map_encode_task(
        owner,
        graph,
        node_in_types,
        *key,
        &out_k,
        tasks,
        task_lookup,
        plan,
        registry,
        depth + 1,
      )?;
      collect_map_encode_task(
        owner,
        graph,
        node_in_types,
        *value,
        &out_v,
        tasks,
        task_lookup,
        plan,
        registry,
        depth + 1,
      )?;
    }
    ShapeNode::Tuple(slots) => {
      let CalcitTypeAnnotation::Tuple(out_slots) = out_ty.as_ref() else {
        return Err(PerceusCodegenError::new(
          owner,
          format!("expected Tuple output for Tuple shape, got `{out_ty:?}`"),
        ));
      };
      if out_slots.len() != slots.len() {
        return Err(PerceusCodegenError::new(owner, "Tuple arity mismatch in encode-map-as"));
      }
      for (&s, out_s) in slots.iter().zip(out_slots.iter()) {
        collect_map_encode_task(owner, graph, node_in_types, s, out_s, tasks, task_lookup, plan, registry, depth + 1)?;
      }
    }
    ShapeNode::Struct { fields, .. } => {
      let (out_k, out_v) = extract_map_kv_types(out_ty.as_ref())
        .ok_or_else(|| PerceusCodegenError::new(owner, format!("expected Map output for Struct encode-map-as, got `{out_ty:?}`")))?;
      let use_str_keys = match out_k.as_ref() {
        CalcitTypeAnnotation::Tag => false,
        CalcitTypeAnnotation::String => true,
        _ => {
          return Err(PerceusCodegenError::new(
            owner,
            format!("expected Tag or String map key for Struct encode-map-as, got `{out_k:?}`"),
          ));
        }
      };
      if use_str_keys || classify_ownership(out_v.as_ref()).is_heap_managed() {
        registry.uses_heap_map = true;
      }
      for (fname, fnode) in fields {
        if use_str_keys {
          registry.intern_string(fname.as_bytes());
        } else {
          registry.intern_tag(&EdnTag::new(fname.as_str()));
        }
        let actual = match graph.nodes[*fnode] {
          ShapeNode::MapOption { inner, .. }
            if !(is_nominal_named(out_v.as_ref(), "EdnValue") && option_needs_tagged_some(graph, inner)) =>
          {
            inner
          }
          _ => *fnode,
        };
        collect_map_encode_task(
          owner,
          graph,
          node_in_types,
          actual,
          &out_v,
          tasks,
          task_lookup,
          plan,
          registry,
          depth + 1,
        )?;
      }
    }
    ShapeNode::Enum { variants, .. } => {
      let out_tmpl = registry
        .resolve_enum_template(None, out_ty.as_ref())
        .ok_or_else(|| PerceusCodegenError::new(owner, format!("missing Enum template for `{out_ty:?}` in encode-map-as")))?;
      let applied = extract_applied_type_args(out_ty.as_ref());
      let mut bindings = HashMap::new();
      for (g, a) in out_tmpl.generics.iter().zip(applied.iter()) {
        bindings.insert(g.clone(), a.clone());
      }
      for (vname, payloads) in variants {
        if let Some(ov) = out_tmpl.variants.iter().find(|v| v.tag.ref_str() == vname.as_str()) {
          for (&pnode, opt_ty) in payloads.iter().zip(ov.payload_types.iter()) {
            let sub = if bindings.is_empty() {
              opt_ty.clone()
            } else {
              opt_ty.substitute_type_vars(&bindings)
            };
            collect_map_encode_task(
              owner,
              graph,
              node_in_types,
              pnode,
              &sub,
              tasks,
              task_lookup,
              plan,
              registry,
              depth + 1,
            )?;
          }
        }
      }
    }
    ShapeNode::MapOption { inner, .. } => {
      if out_ty.is_option_type() {
        let applied = extract_applied_type_args(out_ty.as_ref());
        let inner_out = applied
          .first()
          .ok_or_else(|| PerceusCodegenError::new(owner, format!("Option output missing inner type for `{out_ty:?}`")))?;
        collect_map_encode_task(
          owner,
          graph,
          node_in_types,
          *inner,
          inner_out,
          tasks,
          task_lookup,
          plan,
          registry,
          depth + 1,
        )?;
      } else {
        return Err(PerceusCodegenError::new(
          owner,
          format!("expected Option output for MapOption encode-map-as, got `{out_ty:?}`"),
        ));
      }
    }
    _ => {}
  }
  Ok(task_idx)
}

fn register_map_shape_encoder(
  owner: &str,
  out_ty: &Arc<CalcitTypeAnnotation>,
  shape_json: &str,
  plan: &mut CodecModulePlan,
  registry: &mut TypeRegistry,
) -> Result<String, PerceusCodegenError> {
  let out_norm = unwrap_schema_alias(out_ty.as_ref()).unwrap_or_else(|| out_ty.clone());
  registry.collect_type(out_norm.as_ref());
  let key = map_encoder_spec_key(owner, out_norm.as_ref(), shape_json, registry)?;
  if plan.map_encoders.contains_key(&key) {
    return Ok(key);
  }
  let graph =
    parse_shape_graph_json(shape_json).map_err(|err| PerceusCodegenError::new(owner, format!("invalid DataShape JSON: {err}")))?;
  let node_in_types = prepare_shape_graph_types_with_opts(owner, &graph, plan, registry, true)?;
  let mut tasks = Vec::new();
  let mut task_lookup = HashMap::new();
  let root_task_idx = collect_map_encode_task(
    owner,
    &graph,
    &node_in_types,
    graph.root,
    &out_norm,
    &mut tasks,
    &mut task_lookup,
    plan,
    registry,
    0,
  )?;
  plan.map_encoders.insert(
    key.clone(),
    MapShapeEncoderSpec {
      graph,
      node_in_types,
      tasks,
      task_lookup,
      root_task_idx,
      entry_fn_idx: 0,
    },
  );
  Ok(key)
}

fn scan_expr_for_codecs(
  owner: &str,
  expr: &PerceusExpr,
  local_types: &mut LocalEffTypeMap,
  plan: &mut CodecModulePlan,
  registry: &mut TypeRegistry,
) -> Result<(), PerceusCodegenError> {
  let eff_ty = resolve_effective_expr_type(expr, local_types);
  scan_type_for_eq(plan, eff_ty.as_ref());

  match &expr.kind {
    PerceusExprKind::Dup { body, .. } | PerceusExprKind::Drop { body, .. } | PerceusExprKind::DropReuse { body, .. } => {
      scan_expr_for_codecs(owner, body, local_types, plan, registry)?;
    }
    PerceusExprKind::Let { binding, init, body } => {
      let init_eff = resolve_effective_expr_type(init, local_types);
      scan_expr_for_codecs(owner, init, local_types, plan, registry)?;
      let key = binding.local();
      local_types.entry(key.clone()).or_default().push(init_eff);
      for b in body {
        scan_expr_for_codecs(owner, b, local_types, plan, registry)?;
      }
      if let Some(s) = local_types.get_mut(&key) {
        s.pop();
      }
    }
    PerceusExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      scan_expr_for_codecs(owner, cond, local_types, plan, registry)?;
      scan_expr_for_codecs(owner, then_branch, local_types, plan, registry)?;
      scan_expr_for_codecs(owner, else_branch, local_types, plan, registry)?;
    }
    PerceusExprKind::Do(xs)
    | PerceusExprKind::Recur(xs)
    | PerceusExprKind::ListLiteral { elements: xs, .. }
    | PerceusExprKind::SetLiteral { elements: xs, .. } => {
      for x in xs {
        scan_expr_for_codecs(owner, x, local_types, plan, registry)?;
      }
    }
    PerceusExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        scan_expr_for_codecs(owner, k, local_types, plan, registry)?;
        scan_expr_for_codecs(owner, v, local_types, plan, registry)?;
      }
    }
    PerceusExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        scan_expr_for_codecs(owner, v, local_types, plan, registry)?;
      }
    }
    PerceusExprKind::StructFieldGet { target, .. } => {
      scan_expr_for_codecs(owner, target, local_types, plan, registry)?;
    }
    PerceusExprKind::StructFieldUpdate { target, updates } => {
      scan_expr_for_codecs(owner, target, local_types, plan, registry)?;
      for u in updates {
        scan_expr_for_codecs(owner, &u.value, local_types, plan, registry)?;
      }
    }
    PerceusExprKind::ReuseAlloc { kind, .. } => match kind {
      calcit_core::perceus_rc::ReuseAllocKind::StructUpdate { updates } => {
        for u in updates {
          scan_expr_for_codecs(owner, &u.value, local_types, plan, registry)?;
        }
      }
      calcit_core::perceus_rc::ReuseAllocKind::StructConstruct { fields, .. } => {
        for (_, v) in fields {
          scan_expr_for_codecs(owner, v, local_types, plan, registry)?;
        }
      }
      calcit_core::perceus_rc::ReuseAllocKind::EnumConstruct { payloads, .. } => {
        for p in payloads {
          scan_expr_for_codecs(owner, p, local_types, plan, registry)?;
        }
      }
    },
    PerceusExprKind::EnumConstruct { payloads, .. } => {
      for p in payloads {
        scan_expr_for_codecs(owner, p, local_types, plan, registry)?;
      }
    }
    PerceusExprKind::Match { scrutinee, enum_def, arms } => {
      let scrut_eff = resolve_effective_expr_type(scrutinee, local_types);
      scan_expr_for_codecs(owner, scrutinee, local_types, plan, registry)?;
      for arm in arms {
        let mut bound = Vec::new();
        if let calcit_core::perceus_rc::PerceusMatchPattern::Variant {
          tag,
          variant_index,
          bindings,
        } = &arm.pattern
        {
          for (j, b) in bindings.iter().enumerate() {
            let b_ty = resolve_enum_variant_payload_type(enum_def.as_ref(), scrut_eff.as_ref(), tag, *variant_index, j)
              .unwrap_or_else(|| b.ty.clone());
            let key = b.local();
            local_types.entry(key.clone()).or_default().push(b_ty);
            bound.push(key);
          }
        }
        scan_expr_for_codecs(owner, &arm.body, local_types, plan, registry)?;
        for key in bound {
          if let Some(s) = local_types.get_mut(&key) {
            s.pop();
          }
        }
      }
    }
    PerceusExprKind::Lambda { captures, func } => {
      let mut inner = LocalEffTypeMap::new();
      for p in &func.params {
        inner.entry(p.local()).or_default().push(p.ty.clone());
      }
      for c in captures {
        let ce = local_types
          .get(&c.local())
          .and_then(|s| s.last().cloned())
          .unwrap_or_else(|| c.ty.clone());
        inner.entry(c.local()).or_default().push(ce);
      }
      for b in &func.body {
        scan_expr_for_codecs(owner, b, &mut inner, plan, registry)?;
      }
    }
    PerceusExprKind::CallDynamic { callee, args } => {
      scan_expr_for_codecs(owner, callee, local_types, plan, registry)?;
      for a in args {
        scan_expr_for_codecs(owner, a, local_types, plan, registry)?;
      }
    }
    PerceusExprKind::AnyBox { value, .. } => {
      scan_expr_for_codecs(owner, value, local_types, plan, registry)?;
    }
    PerceusExprKind::DynBox { value, trait_def } => {
      let t_name = trait_def.name.ref_str().trim_start_matches(':');
      if matches!(t_name, "Debug" | "ToString") {
        let v_eff = resolve_effective_expr_type(value, local_types);
        if is_numeric_str_format_target(v_eff.as_ref()) {
          plan.uses_number_format = true;
        }
        if is_compound_str_format_target(v_eff.as_ref()) {
          let _ = register_edn_formatter_for_type(owner, &v_eff, plan, registry, 0);
        }
      }
      scan_expr_for_codecs(owner, value, local_types, plan, registry)?;
    }
    PerceusExprKind::AnyDowncast { boxed, .. } => {
      scan_expr_for_codecs(owner, boxed, local_types, plan, registry)?;
    }
    PerceusExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      if callee_ns.as_ref() == "calcit.core" {
        scan_core_codec_op(owner, &expr.ty, callee_def.as_ref(), args, local_types, plan, registry)?;
        // Also detect first-class `calcit.core/<codec>` passed into `map` / `and-then`!
        if matches!(
          callee_def.as_ref(),
          "map" | "option:map" | "result:map" | "and-then" | "option:and-then" | "result:and-then"
        ) && let (Some(recv), Some(cb)) = (args.first(), args.get(1))
        {
          scan_combinator_core_callback(owner, recv, cb, local_types, plan, registry)?;
        }
      } else if callee_ns.as_ref() == "calcit.internal" && callee_def.as_ref() == "&core-debug-value" {
        scan_core_codec_op(owner, &expr.ty, "&str", args, local_types, plan, registry)?;
      }
      for a in args {
        scan_expr_for_codecs(owner, a, local_types, plan, registry)?;
      }
    }
    PerceusExprKind::CallProc { proc, args } => {
      match proc {
        CalcitProc::JsonStringify => {
          if let Some(a0) = args.first() {
            let a_eff = resolve_effective_expr_type(a0, local_types);
            register_json_serializer_for_type(owner, &a_eff, false, plan, registry, 0)?;
          }
        }
        CalcitProc::FormatCirruEdn => {
          if let Some(a0) = args.first() {
            let a_eff = resolve_effective_expr_type(a0, local_types);
            register_edn_formatter_for_type(owner, &a_eff, plan, registry, 0)?;
          }
        }
        CalcitProc::Raise => {
          for a in args {
            let a_eff = resolve_effective_expr_type(a, local_types);
            if is_numeric_str_format_target(a_eff.as_ref()) {
              plan.uses_number_format = true;
            }
          }
        }
        CalcitProc::NativeNumberFormat => {
          plan.uses_number_format = true;
        }
        CalcitProc::ParseFloat => {
          plan.uses_number_parse = true;
        }
        CalcitProc::NativeStr | CalcitProc::TurnString | CalcitProc::NativeStrConcat => {
          for a in args {
            let a_eff = resolve_effective_expr_type(a, local_types);
            if is_numeric_str_format_target(a_eff.as_ref()) {
              plan.uses_number_format = true;
            }
            if is_compound_str_format_target(a_eff.as_ref()) {
              let _ = register_edn_formatter_for_type(owner, &a_eff, plan, registry, 0);
            }
          }
        }
        _ => {}
      }
      for a in args {
        scan_expr_for_codecs(owner, a, local_types, plan, registry)?;
      }
    }
    PerceusExprKind::CallMethod { receiver, method, args } => {
      let clean = method.trim_start_matches('.').trim_start_matches(':');
      let recv_eff = resolve_effective_expr_type(receiver, local_types);
      match clean {
        "to-json" => {
          register_json_serializer_for_type(owner, &recv_eff, false, plan, registry, 0)?;
        }
        "to-json-pretty" => {
          register_json_serializer_for_type(owner, &recv_eff, true, plan, registry, 0)?;
        }
        "to-edn" => {
          register_edn_formatter_for_type(owner, &recv_eff, plan, registry, 0)?;
        }
        "to-string" | "format" if is_numeric_str_format_target(recv_eff.as_ref()) => {
          plan.uses_number_format = true;
        }
        "join-str" | "join-string" => {
          if extract_list_elem_type(recv_eff.as_ref()).is_some_and(|et| is_numeric_str_format_target(et.as_ref())) {
            plan.uses_number_format = true;
          }
        }
        "map" | "and-then" => {
          if let Some(cb) = args.first() {
            scan_combinator_core_callback(owner, receiver, cb, local_types, plan, registry)?;
          }
        }
        _ => {}
      }
      scan_expr_for_codecs(owner, receiver, local_types, plan, registry)?;
      for a in args {
        scan_expr_for_codecs(owner, a, local_types, plan, registry)?;
      }
    }
    PerceusExprKind::TraitCall {
      trait_ref,
      method,
      receiver,
      args,
      ..
    } => {
      let clean = method.ref_str().trim_start_matches('.').trim_start_matches(':');
      let recv_eff = resolve_effective_expr_type(receiver, local_types);
      match clean {
        "to-json" => {
          register_json_serializer_for_type(owner, &recv_eff, false, plan, registry, 0)?;
        }
        "to-json-pretty" => {
          register_json_serializer_for_type(owner, &recv_eff, true, plan, registry, 0)?;
        }
        "to-edn" => {
          register_edn_formatter_for_type(owner, &recv_eff, plan, registry, 0)?;
        }
        "to-string" | "format" if is_numeric_str_format_target(recv_eff.as_ref()) => {
          plan.uses_number_format = true;
        }
        "join-str" | "join-string"
          if extract_list_elem_type(recv_eff.as_ref()).is_some_and(|et| is_numeric_str_format_target(et.as_ref())) =>
        {
          plan.uses_number_format = true;
        }
        _ => {}
      }
      scan_expr_for_codecs(owner, trait_ref, local_types, plan, registry)?;
      scan_expr_for_codecs(owner, receiver, local_types, plan, registry)?;
      for a in args {
        scan_expr_for_codecs(owner, a, local_types, plan, registry)?;
      }
    }
    PerceusExprKind::ResetRef { target, value } => {
      scan_expr_for_codecs(owner, target, local_types, plan, registry)?;
      scan_expr_for_codecs(owner, value, local_types, plan, registry)?;
    }
    _ => {}
  }
  Ok(())
}

fn scan_combinator_core_callback(
  owner: &str,
  recv: &PerceusExpr,
  cb: &PerceusExpr,
  local_types: &mut LocalEffTypeMap,
  plan: &mut CodecModulePlan,
  registry: &mut TypeRegistry,
) -> Result<(), PerceusCodegenError> {
  let PerceusExprKind::GlobalRef { ns, def, .. } = &cb.kind else {
    return Ok(());
  };
  if ns.as_ref() != "calcit.core" {
    return Ok(());
  }
  let recv_eff = resolve_effective_expr_type(recv, local_types);
  let payload_ty = extract_applied_type_args(recv_eff.as_ref())
    .into_iter()
    .next()
    .or_else(|| cb.ty.resolve_to_fn().and_then(|s| s.arg_types.first().cloned()));
  if let Some(pty) = payload_ty {
    match def.as_ref() {
      "format-cirru-edn" | "edn:format" => {
        register_edn_formatter_for_type(owner, &pty, plan, registry, 0)?;
      }
      "json:stringify" | "json-stringify" => {
        register_json_serializer_for_type(owner, &pty, false, plan, registry, 0)?;
      }
      "json:pretty" | "json-pretty" => {
        register_json_serializer_for_type(owner, &pty, true, plan, registry, 0)?;
      }
      "json:parse" | "&try-parse-json-value" => {
        plan.uses_json_parse = true;
      }
      "edn:parse" | "&edn:parse-pure" => {
        plan.uses_edn_value_parse = true;
      }
      _ => {}
    }
  }
  Ok(())
}

fn static_check_typed_value_against_shape(
  input_ty: &CalcitTypeAnnotation,
  graph: &ShapeGraph,
  node_idx: usize,
  path: &str,
) -> Result<(), String> {
  if let Some(expanded) = unwrap_schema_alias(input_ty) {
    return static_check_typed_value_against_shape(expanded.as_ref(), graph, node_idx, path);
  }
  if let CalcitTypeAnnotation::TypeSlot(slot) = input_ty
    && let Some(resolved) = calcit_core::calcit::resolve_type_slot(slot.as_ref())
  {
    return static_check_typed_value_against_shape(resolved.as_ref(), graph, node_idx, path);
  }
  match &graph.nodes[node_idx] {
    ShapeNode::Ref(inner) => static_check_typed_value_against_shape(input_ty, graph, *inner, path),
    ShapeNode::Dynamic => Ok(()),
    ShapeNode::Nil => {
      if matches!(input_ty, CalcitTypeAnnotation::Nil) {
        Ok(())
      } else {
        Err(format!("decode-map-as failed at {path}: expected nil, got {input_ty}"))
      }
    }
    ShapeNode::Unit => {
      if matches!(input_ty, CalcitTypeAnnotation::Unit) {
        Ok(())
      } else {
        Err(format!("decode-map-as failed at {path}: expected unit, got {input_ty}"))
      }
    }
    ShapeNode::Bool => {
      if matches!(input_ty, CalcitTypeAnnotation::Bool) {
        Ok(())
      } else {
        Err(format!("decode-map-as failed at {path}: expected bool, got {input_ty}"))
      }
    }
    ShapeNode::Number | ShapeNode::Numeric(_) => {
      if matches!(input_ty, CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_)) {
        Ok(())
      } else {
        Err(format!("decode-map-as failed at {path}: expected number, got {input_ty}"))
      }
    }
    ShapeNode::String => {
      if matches!(input_ty, CalcitTypeAnnotation::String) {
        Ok(())
      } else {
        Err(format!("decode-map-as failed at {path}: expected string, got {input_ty}"))
      }
    }
    ShapeNode::Tag => {
      if matches!(input_ty, CalcitTypeAnnotation::Tag) {
        Ok(())
      } else {
        Err(format!("decode-map-as failed at {path}: expected tag, got {input_ty}"))
      }
    }
    ShapeNode::MapOption { inner, .. } => {
      if matches!(input_ty, CalcitTypeAnnotation::Nil) {
        Ok(())
      } else {
        static_check_typed_value_against_shape(input_ty, graph, *inner, path)
      }
    }
    ShapeNode::List(elem_node) => {
      if let Some(elem_ty) = extract_list_elem_type(input_ty) {
        if matches!(elem_ty.as_ref(), CalcitTypeAnnotation::Never) {
          Ok(())
        } else {
          static_check_typed_value_against_shape(elem_ty.as_ref(), graph, *elem_node, &format!("{path}[0]"))
        }
      } else if let CalcitTypeAnnotation::Tuple(slots) = input_ty {
        for (idx, slot_ty) in slots.iter().enumerate() {
          static_check_typed_value_against_shape(slot_ty.as_ref(), graph, *elem_node, &format!("{path}[{idx}]"))?;
        }
        Ok(())
      } else {
        Err(format!("decode-map-as failed at {path}: expected list, got {input_ty}"))
      }
    }
    ShapeNode::Tuple(expected_slots) => {
      if let CalcitTypeAnnotation::Tuple(actual_slots) = input_ty {
        if actual_slots.len() != expected_slots.len() {
          return Err(format!(
            "decode-map-as failed at {path}: expected tuple of length {}, got {}",
            expected_slots.len(),
            actual_slots.len()
          ));
        }
        for (idx, (a, e)) in actual_slots.iter().zip(expected_slots.iter()).enumerate() {
          static_check_typed_value_against_shape(a.as_ref(), graph, *e, &format!("{path}[{idx}]"))?;
        }
        Ok(())
      } else {
        Err(format!("decode-map-as failed at {path}: expected tuple, got {input_ty}"))
      }
    }
    _ => Err(format!("decode-map-as failed at {path}: incompatible input type `{input_ty}`")),
  }
}

fn emit_cg_numeric_refinement_fits(cg: &mut PerceusWasmCtx<'_>, kind: CalcitNumericRefinement, val_f64: u32) {
  use CalcitNumericRefinement::*;
  let (min, max) = match kind {
    Int8 => (-128.0, 127.0),
    UInt8 => (0.0, 255.0),
    Int16 => (-32_768.0, 32_767.0),
    UInt16 => (0.0, 65_535.0),
    Int32 => (-2_147_483_648.0, 2_147_483_647.0),
    UInt32 => (0.0, 4_294_967_295.0),
    Int64 => (-9_007_199_254_740_991.0, 9_007_199_254_740_991.0),
    UInt64 => (0.0, 9_007_199_254_740_991.0),
    Char => (0.0, 1_114_111.0),
    Float64 => {
      cg.emit(Instruction::I32Const(1));
      return;
    }
    Float32 => {
      cg.emit(Instruction::LocalGet(val_f64));
      cg.emit(Instruction::LocalGet(val_f64));
      cg.emit(Instruction::F64Eq);
      cg.emit(Instruction::LocalGet(val_f64));
      cg.emit(Instruction::F64Abs);
      cg.emit(Instruction::F64Const(Ieee64::from(f32::MAX as f64)));
      cg.emit(Instruction::F64Le);
      cg.emit(Instruction::I32And);
      return;
    }
  };
  // Finite, integer, and within [min, max].
  cg.emit(Instruction::LocalGet(val_f64));
  cg.emit(Instruction::LocalGet(val_f64));
  cg.emit(Instruction::F64Trunc);
  cg.emit(Instruction::F64Eq);
  cg.emit(Instruction::LocalGet(val_f64));
  cg.emit(Instruction::F64Const(Ieee64::from(min)));
  cg.emit(Instruction::F64Ge);
  cg.emit(Instruction::I32And);
  cg.emit(Instruction::LocalGet(val_f64));
  cg.emit(Instruction::F64Const(Ieee64::from(max)));
  cg.emit(Instruction::F64Le);
  cg.emit(Instruction::I32And);
  if matches!(kind, Char) {
    // Reject UTF-16 surrogate code points 0xD800..=0xDFFF.
    cg.emit(Instruction::LocalGet(val_f64));
    cg.emit(Instruction::F64Const(Ieee64::from(0xD800 as f64)));
    cg.emit(Instruction::F64Lt);
    cg.emit(Instruction::LocalGet(val_f64));
    cg.emit(Instruction::F64Const(Ieee64::from(0xDFFF as f64)));
    cg.emit(Instruction::F64Gt);
    cg.emit(Instruction::I32Or);
    cg.emit(Instruction::I32And);
  }
}

fn emit_static_try_decode_map_as(
  cg: &mut PerceusWasmCtx<'_>,
  expr_ty: &CalcitTypeAnnotation,
  input_arg: &PerceusExpr,
  in_eff: &CalcitTypeAnnotation,
  shape_json: &str,
  unwrap_or_trap: bool,
) -> Result<(), PerceusCodegenError> {
  let graph = parse_shape_graph_json(shape_json).map_err(|msg| PerceusCodegenError::new(cg.owner, msg))?;
  let check_res = static_check_typed_value_against_shape(in_eff, &graph, graph.root, "$");
  if unwrap_or_trap {
    match check_res {
      Ok(()) => {
        cg.emit_expr(input_arg)?;
        return Ok(());
      }
      Err(_) => {
        cg.emit_expr(input_arg)?;
        if effective_ownership(input_arg.ownership, in_eff).is_heap_managed() && wasm_val_type(in_eff) == ValType::I32 {
          cg.emit(Instruction::Call(FN_RC_DROP));
        } else {
          cg.emit(Instruction::Drop);
        }
        cg.emit(Instruction::Unreachable);
        return Ok(());
      }
    }
  }
  let r_layout = cg.resolve_enum_layout(None, expr_ty, None)?.clone();
  let ok_idx = r_layout
    .resolve_variant_index(&EdnTag::new("ok"), None)
    .ok_or_else(|| PerceusCodegenError::new(cg.owner, "Result layout missing `:ok`"))?;
  let err_idx = r_layout
    .resolve_variant_index(&EdnTag::new("err"), None)
    .ok_or_else(|| PerceusCodegenError::new(cg.owner, "Result layout missing `:err`"))?;
  match check_res {
    Ok(()) => {
      let ok_ty = extract_applied_type_args(expr_ty).into_iter().next();
      if let ShapeNode::Numeric(kind) = &graph.nodes[graph.root] {
        let num_tmp = cg.alloc_local(ValType::F64);
        cg.emit_expr(input_arg)?;
        cg.emit(Instruction::LocalSet(num_tmp));
        emit_cg_numeric_refinement_fits(cg, *kind, num_tmp);
        cg.emit(Instruction::If(BlockType::Result(ValType::I32)));
        cg.block_depth += 1;
        {
          let ptr = cg.alloc_local(ValType::I32);
          cg.emit(Instruction::I32Const(r_layout.total_bytes));
          cg.emit(Instruction::Call(FN_ALLOC));
          cg.emit(Instruction::LocalTee(ptr));
          cg.emit(Instruction::I32Const(r_layout.kind_and_size));
          cg.emit(Instruction::I32Store(mem_i32(4)));
          cg.emit(Instruction::LocalGet(ptr));
          cg.emit(Instruction::I32Const(ok_idx as i32));
          cg.emit(Instruction::I32Store(mem_i32(8)));
          cg.emit(Instruction::LocalGet(ptr));
          cg.emit(Instruction::LocalGet(num_tmp));
          cg.emit_store_slot(EnumLayout::payload_offset(0), ValType::F64);
          cg.emit(Instruction::LocalGet(ptr));
        }
        cg.emit(Instruction::Else);
        {
          let msg = format!("decode-map-as failed at $: number does not fit {}", kind.tag_name());
          let (addr, len) = cg.registry.lookup_string(msg.as_bytes());
          let msg_tmp = cg.alloc_local(ValType::I32);
          cg.emit(Instruction::I32Const(addr));
          cg.emit(Instruction::I32Const(len));
          cg.emit(Instruction::Call(FN_STR_FROM_RODATA));
          cg.emit(Instruction::LocalSet(msg_tmp));
          let ptr = cg.alloc_local(ValType::I32);
          cg.emit(Instruction::I32Const(r_layout.total_bytes));
          cg.emit(Instruction::Call(FN_ALLOC));
          cg.emit(Instruction::LocalTee(ptr));
          cg.emit(Instruction::I32Const(r_layout.kind_and_size));
          cg.emit(Instruction::I32Store(mem_i32(4)));
          cg.emit(Instruction::LocalGet(ptr));
          cg.emit(Instruction::I32Const(err_idx as i32));
          cg.emit(Instruction::I32Store(mem_i32(8)));
          cg.emit(Instruction::LocalGet(ptr));
          cg.emit(Instruction::LocalGet(msg_tmp));
          cg.emit_store_slot(EnumLayout::payload_offset(0), ValType::I32);
          cg.emit(Instruction::LocalGet(ptr));
        }
        cg.emit(Instruction::End);
        cg.block_depth -= 1;
        return Ok(());
      }
      let wraps_list_to_option = if let (Some(in_elem), Some(out_elem)) = (
        extract_list_elem_type(in_eff),
        ok_ty.as_ref().and_then(|t| extract_list_elem_type(t.as_ref())),
      ) && out_elem.is_option_type()
        && !in_elem.is_option_type()
      {
        Some((in_elem, out_elem))
      } else {
        None
      };
      let wraps_direct_option = if let Some(out_t) = ok_ty.as_ref()
        && out_t.is_option_type()
        && !in_eff.is_option_type()
      {
        Some(out_t.clone())
      } else {
        None
      };
      let ok_vt = r_layout
        .variants
        .get(ok_idx)
        .and_then(|v| v.payloads.first().map(|(vt, _)| *vt))
        .unwrap_or_else(|| wasm_val_type(in_eff));
      let val_tmp = cg.alloc_local(ok_vt);
      if let Some((in_elem, out_elem)) = wraps_list_to_option {
        let opt_layout = cg.resolve_enum_layout(None, out_elem.as_ref(), None)?.clone();
        let none_idx = opt_layout.resolve_variant_index(&EdnTag::new("none"), None).unwrap_or(0) as i32;
        let some_idx = opt_layout.resolve_variant_index(&EdnTag::new("some"), None).unwrap_or(1) as i32;
        let opt_inner = extract_applied_type_args(out_elem.as_ref()).into_iter().next();
        let inner_accepts_nil = opt_inner.as_ref().is_some_and(|t| matches!(t.as_ref(), CalcitTypeAnnotation::Nil));
        let in_elem_is_nullable = matches!(in_elem.as_ref(), CalcitTypeAnnotation::Nullable(_, _));
        let in_elem_is_nil = matches!(in_elem.as_ref(), CalcitTypeAnnotation::Nil);
        let in_elem_vt = wasm_val_type(in_elem.as_ref());
        let in_elem_heap = classify_ownership(in_elem.as_ref()).is_heap_managed() && in_elem_vt == ValType::I32;
        cg.emit_expr(input_arg)?;
        let src_tmp = cg.alloc_local(ValType::I32);
        cg.emit(Instruction::LocalSet(src_tmp));
        let len_tmp = cg.alloc_local(ValType::I32);
        cg.emit(Instruction::LocalGet(src_tmp));
        cg.emit(Instruction::I32Load(mem_i32(8)));
        cg.emit(Instruction::LocalSet(len_tmp));
        let dst_tmp = cg.emit_alloc_list_of_len(len_tmp, DESC_LIST_HEAP);
        let i_tmp = cg.alloc_local(ValType::I32);
        cg.emit(Instruction::I32Const(0));
        cg.emit(Instruction::LocalSet(i_tmp));
        cg.emit(Instruction::Block(BlockType::Empty));
        cg.emit(Instruction::Loop(BlockType::Empty));
        cg.block_depth += 2;
        {
          cg.emit(Instruction::LocalGet(i_tmp));
          cg.emit(Instruction::LocalGet(len_tmp));
          cg.emit(Instruction::I32GeU);
          cg.emit(Instruction::BrIf(1));
          let e_tmp = cg.alloc_local(in_elem_vt);
          cg.emit(Instruction::LocalGet(src_tmp));
          cg.emit(Instruction::LocalGet(i_tmp));
          cg.emit(Instruction::I32Const(3));
          cg.emit(Instruction::I32Shl);
          cg.emit(Instruction::I32Add);
          cg.emit_load_slot(16, in_elem_vt);
          cg.emit(Instruction::LocalSet(e_tmp));
          if in_elem_heap {
            cg.emit(Instruction::LocalGet(e_tmp));
            cg.emit(Instruction::Call(FN_RC_DUP));
          }
          let elem_out_ptr = if in_elem_is_nullable {
            // `Nullable<T>` is already represented as `Option<T>`.
            e_tmp
          } else {
            let opt_ptr = cg.alloc_local(ValType::I32);
            cg.emit(Instruction::I32Const(opt_layout.total_bytes));
            cg.emit(Instruction::Call(FN_ALLOC));
            cg.emit(Instruction::LocalTee(opt_ptr));
            cg.emit(Instruction::I32Const(opt_layout.kind_and_size));
            cg.emit(Instruction::I32Store(mem_i32(4)));
            if in_elem_is_nil && !inner_accepts_nil {
              cg.emit(Instruction::LocalGet(opt_ptr));
              cg.emit(Instruction::I32Const(none_idx));
              cg.emit(Instruction::I32Store(mem_i32(8)));
            } else {
              cg.emit(Instruction::LocalGet(opt_ptr));
              cg.emit(Instruction::I32Const(some_idx));
              cg.emit(Instruction::I32Store(mem_i32(8)));
              cg.emit(Instruction::LocalGet(opt_ptr));
              cg.emit(Instruction::LocalGet(e_tmp));
              cg.emit_store_slot(EnumLayout::payload_offset(0), in_elem_vt);
            }
            opt_ptr
          };
          cg.emit(Instruction::LocalGet(dst_tmp));
          cg.emit(Instruction::LocalGet(i_tmp));
          cg.emit(Instruction::I32Const(3));
          cg.emit(Instruction::I32Shl);
          cg.emit(Instruction::I32Add);
          cg.emit(Instruction::LocalGet(elem_out_ptr));
          cg.emit_store_slot(16, ValType::I32);
          cg.emit(Instruction::LocalGet(i_tmp));
          cg.emit(Instruction::I32Const(1));
          cg.emit(Instruction::I32Add);
          cg.emit(Instruction::LocalSet(i_tmp));
          cg.emit(Instruction::Br(0));
        }
        cg.emit(Instruction::End);
        cg.emit(Instruction::End);
        cg.block_depth -= 2;
        if !input_arg.borrowed {
          cg.emit(Instruction::LocalGet(src_tmp));
          cg.emit(Instruction::Call(FN_RC_DROP));
        }
        cg.emit(Instruction::LocalGet(dst_tmp));
        cg.emit(Instruction::LocalSet(val_tmp));
      } else if let Some(out_opt_ty) = wraps_direct_option {
        if matches!(in_eff, CalcitTypeAnnotation::Nullable(_, _)) {
          cg.emit_expr(input_arg)?;
          cg.emit(Instruction::LocalSet(val_tmp));
        } else {
          let opt_layout = cg.resolve_enum_layout(None, out_opt_ty.as_ref(), None)?.clone();
          let none_idx = opt_layout.resolve_variant_index(&EdnTag::new("none"), None).unwrap_or(0) as i32;
          let some_idx = opt_layout.resolve_variant_index(&EdnTag::new("some"), None).unwrap_or(1) as i32;
          let opt_inner = extract_applied_type_args(out_opt_ty.as_ref()).into_iter().next();
          let inner_accepts_nil = opt_inner.as_ref().is_some_and(|t| matches!(t.as_ref(), CalcitTypeAnnotation::Nil));
          let in_vt = wasm_val_type(in_eff);
          let raw_tmp = cg.alloc_local(in_vt);
          cg.emit_expr(input_arg)?;
          cg.emit(Instruction::LocalSet(raw_tmp));
          let opt_ptr = cg.alloc_local(ValType::I32);
          cg.emit(Instruction::I32Const(opt_layout.total_bytes));
          cg.emit(Instruction::Call(FN_ALLOC));
          cg.emit(Instruction::LocalTee(opt_ptr));
          cg.emit(Instruction::I32Const(opt_layout.kind_and_size));
          cg.emit(Instruction::I32Store(mem_i32(4)));
          if matches!(in_eff, CalcitTypeAnnotation::Nil) && !inner_accepts_nil {
            cg.emit(Instruction::LocalGet(opt_ptr));
            cg.emit(Instruction::I32Const(none_idx));
            cg.emit(Instruction::I32Store(mem_i32(8)));
          } else {
            cg.emit(Instruction::LocalGet(opt_ptr));
            cg.emit(Instruction::I32Const(some_idx));
            cg.emit(Instruction::I32Store(mem_i32(8)));
            cg.emit(Instruction::LocalGet(opt_ptr));
            cg.emit(Instruction::LocalGet(raw_tmp));
            cg.emit_store_slot(EnumLayout::payload_offset(0), in_vt);
          }
          cg.emit(Instruction::LocalGet(opt_ptr));
          cg.emit(Instruction::LocalSet(val_tmp));
        }
      } else {
        cg.emit_expr(input_arg)?;
        cg.emit(Instruction::LocalSet(val_tmp));
      }
      let ptr = cg.alloc_local(ValType::I32);
      cg.emit(Instruction::I32Const(r_layout.total_bytes));
      cg.emit(Instruction::Call(FN_ALLOC));
      cg.emit(Instruction::LocalTee(ptr));
      cg.emit(Instruction::I32Const(r_layout.kind_and_size));
      cg.emit(Instruction::I32Store(mem_i32(4)));
      cg.emit(Instruction::LocalGet(ptr));
      cg.emit(Instruction::I32Const(ok_idx as i32));
      cg.emit(Instruction::I32Store(mem_i32(8)));
      cg.emit(Instruction::LocalGet(ptr));
      cg.emit(Instruction::LocalGet(val_tmp));
      cg.emit_store_slot(EnumLayout::payload_offset(0), ok_vt);
      cg.emit(Instruction::LocalGet(ptr));
      Ok(())
    }
    Err(msg) => {
      cg.emit_expr(input_arg)?;
      if effective_ownership(input_arg.ownership, in_eff).is_heap_managed() && wasm_val_type(in_eff) == ValType::I32 {
        cg.emit(Instruction::Call(FN_RC_DROP));
      } else {
        cg.emit(Instruction::Drop);
      }
      let (addr, len) = cg.registry.lookup_string(msg.as_bytes());
      let msg_tmp = cg.alloc_local(ValType::I32);
      cg.emit(Instruction::I32Const(addr));
      cg.emit(Instruction::I32Const(len));
      cg.emit(Instruction::Call(FN_STR_FROM_RODATA));
      cg.emit(Instruction::LocalSet(msg_tmp));
      let ptr = cg.alloc_local(ValType::I32);
      cg.emit(Instruction::I32Const(r_layout.total_bytes));
      cg.emit(Instruction::Call(FN_ALLOC));
      cg.emit(Instruction::LocalTee(ptr));
      cg.emit(Instruction::I32Const(r_layout.kind_and_size));
      cg.emit(Instruction::I32Store(mem_i32(4)));
      cg.emit(Instruction::LocalGet(ptr));
      cg.emit(Instruction::I32Const(err_idx as i32));
      cg.emit(Instruction::I32Store(mem_i32(8)));
      cg.emit(Instruction::LocalGet(ptr));
      cg.emit(Instruction::LocalGet(msg_tmp));
      cg.emit_store_slot(EnumLayout::payload_offset(0), ValType::I32);
      cg.emit(Instruction::LocalGet(ptr));
      Ok(())
    }
  }
}

fn scan_core_codec_op(
  owner: &str,
  expr_ty: &Arc<CalcitTypeAnnotation>,
  name: &str,
  args: &[PerceusExpr],
  local_types: &mut LocalEffTypeMap,
  plan: &mut CodecModulePlan,
  registry: &mut TypeRegistry,
) -> Result<(), PerceusCodegenError> {
  match name {
    "json:stringify" | "json-stringify" => {
      if let Some(a0) = args.first() {
        let a_eff = resolve_effective_expr_type(a0, local_types);
        register_json_serializer_for_type(owner, &a_eff, false, plan, registry, 0)?;
      }
    }
    "json:pretty" | "json-pretty" => {
      if let Some(a0) = args.first() {
        let a_eff = resolve_effective_expr_type(a0, local_types);
        register_json_serializer_for_type(owner, &a_eff, true, plan, registry, 0)?;
      }
    }
    "format-cirru-edn" | "edn:format" => {
      if let Some(a0) = args.first() {
        let a_eff = resolve_effective_expr_type(a0, local_types);
        register_edn_formatter_for_type(owner, &a_eff, plan, registry, 0)?;
      }
    }
    "str" | "str-spaced" | "println" | "eprintln" | "echo" | "&str" | "to-string" | "turn-string" | "assert=" | "assert!=" => {
      for a in args {
        let a_eff = resolve_effective_expr_type(a, local_types);
        if is_numeric_str_format_target(a_eff.as_ref()) {
          plan.uses_number_format = true;
        }
        if is_compound_str_format_target(a_eff.as_ref()) {
          let _ = register_edn_formatter_for_type(owner, &a_eff, plan, registry, 0);
        }
      }
    }
    "&apply-proc" => {
      if args.len() >= 2 && matches!(&args[0].kind, PerceusExprKind::Literal(TypedLiteral::Str(s)) if s.as_ref() == "raise") {
        for a in &args[1..args.len() - 1] {
          let a_eff = resolve_effective_expr_type(a, local_types);
          if is_numeric_str_format_target(a_eff.as_ref()) {
            plan.uses_number_format = true;
          }
        }
        let tail_eff = resolve_effective_expr_type(&args[args.len() - 1], local_types);
        if extract_list_elem_type(tail_eff.as_ref()).is_some_and(|et| is_numeric_str_format_target(et.as_ref())) {
          plan.uses_number_format = true;
        }
      }
    }
    "&number:format" | "format-number" => {
      plan.uses_number_format = true;
    }
    "parse-float" => {
      plan.uses_number_parse = true;
    }
    "join-str" | "join-string" => {
      if let Some(a0) = args.first() {
        let a_eff = resolve_effective_expr_type(a0, local_types);
        if extract_list_elem_type(a_eff.as_ref()).is_some_and(|et| is_numeric_str_format_target(et.as_ref())) {
          plan.uses_number_format = true;
        }
      }
    }
    "json:parse" | "&try-parse-json-value" => {
      plan.uses_json_parse = true;
    }
    "edn:parse" | "&edn:parse-pure" => {
      plan.uses_edn_value_parse = true;
    }
    "try-parse-cirru-edn-as" | "parse-cirru-edn-as" => {
      let Some(PerceusExprKind::Literal(TypedLiteral::Str(shape_json))) = args.get(1).map(|a| &a.kind) else {
        return Err(PerceusCodegenError::new(
          owner,
          format!("`{name}` requires a static DataShape descriptor literal"),
        ));
      };
      register_edn_shape_decoder(owner, shape_json.as_ref(), plan, registry)?;
    }
    "try-decode-map-as" | "decode-map-as" => {
      let Some(input_arg) = args.first() else {
        return Err(PerceusCodegenError::new(owner, format!("`{name}` requires an input argument")));
      };
      let Some(PerceusExprKind::Literal(TypedLiteral::Str(shape_json))) = args.get(1).map(|a| &a.kind) else {
        if name == "decode-map-as" {
          return Ok(());
        }
        return Err(PerceusCodegenError::new(
          owner,
          format!("`{name}` requires a static DataShape descriptor literal"),
        ));
      };
      let in_eff = resolve_effective_expr_type(input_arg, local_types);
      if classify_map_decode_input(owner, in_eff.as_ref()).is_err() {
        if name == "decode-map-as" {
          return Ok(());
        }
        let graph = parse_shape_graph_json(shape_json.as_ref()).map_err(|msg| PerceusCodegenError::new(owner, msg))?;
        registry.register_enum_spec(None, expr_ty.as_ref(), None);
        if let Some(ok_t) = extract_applied_type_args(expr_ty.as_ref()).into_iter().next() {
          registry.collect_type(ok_t.as_ref());
        }
        if let ShapeNode::Numeric(kind) = &graph.nodes[graph.root] {
          let msg = format!("decode-map-as failed at $: number does not fit {}", kind.tag_name());
          registry.intern_string(msg.as_bytes());
        }
        if let Err(msg) = static_check_typed_value_against_shape(in_eff.as_ref(), &graph, graph.root, "$") {
          registry.intern_string(msg.as_bytes());
        }
        return Ok(());
      }
      register_map_shape_decoder(owner, in_eff.as_ref(), shape_json.as_ref(), plan, registry)?;
    }
    "encode-map-as" => {
      let Some(PerceusExprKind::Literal(TypedLiteral::Str(shape_json))) = args.get(1).map(|a| &a.kind) else {
        return Err(PerceusCodegenError::new(
          owner,
          "`encode-map-as` requires a static DataShape descriptor literal",
        ));
      };
      register_map_shape_encoder(owner, expr_ty, shape_json.as_ref(), plan, registry)?;
    }
    _ => {}
  }
  Ok(())
}

// ---------------------------------------------------------------------------
// Function Registration & WASM Emission
// ---------------------------------------------------------------------------

impl CodecModulePlan {
  pub(crate) fn number_runtime_end(&self) -> i32 {
    if self.number_format_idx.is_some() {
      // The format table lies beyond both the parser's scratch and the formatter's stack.
      number_format::NUMBER_TABLE_BASE + self.number_format_data.len() as i32
    } else if self.number_parse_idx.is_some() {
      number_format::NUMBER_SCRATCH + 1024
    } else {
      0
    }
  }

  pub(crate) fn number_parse_fn(&self) -> Option<u32> {
    self.number_parse_idx
  }

  pub(crate) fn number_validator_fn(&self) -> Option<u32> {
    self.edn_number_validator_idx
  }

  fn plan_number_functions(&mut self, mut base: u32, stack_global: u32) -> Result<(), PerceusCodegenError> {
    if self.uses_number_format || !self.json_serializers.is_empty() || self.uses_edn_number_format {
      let (format, data) = number_format::load_number_functions(base, stack_global)
        .map_err(|err| PerceusCodegenError::new("Perceus number formatter", err))?;
      self.number_format_idx = Some(format.format_f64_idx);
      self.number_format_fixed_idx = Some(format.format_f64_fixed_idx);
      self.number_format_data = data;
      base += format.fns.len() as u32;
      self.number_fns.extend(format.fns);
    }
    if self.uses_json_parse || self.uses_cirru_parser || self.uses_number_parse {
      self
        .number_fns
        .extend(compile_number_parse_slice(base, number_format::NUMBER_SCRATCH));
      self.number_parse_idx = Some(base + 2);
      if self.uses_cirru_parser || self.uses_number_parse {
        self.edn_number_validator_idx = Some(base + 3);
        self.number_fns.push(compile_number_parse_slice_validator());
      }
    }
    Ok(())
  }

  pub(crate) fn register_functions(
    &mut self,
    type_sec: &mut TypeSection,
    sig_cache: &mut HashMap<(Vec<ValType>, Vec<ValType>), u32>,
    func_sec: &mut FunctionSection,
    mut next_idx: u32,
    stack_global: u32,
  ) -> Result<u32, PerceusCodegenError> {
    self.plan_number_functions(next_idx, stack_global)?;
    let mut reg = |params: Vec<ValType>, results: Vec<ValType>| -> u32 {
      let sig = intern_wasm_sig(type_sec, sig_cache, params, results);
      func_sec.function(sig);
      let idx = next_idx;
      next_idx += 1;
      idx
    };

    for function in &self.number_fns {
      reg(function.params.clone(), function.results.clone());
    }

    if self.uses_sb {
      self.fn_sb_new = reg(vec![], vec![ValType::I32]);
      self.fn_sb_ensure = reg(vec![ValType::I32, ValType::I32], vec![]);
      self.fn_sb_push_u8 = reg(vec![ValType::I32, ValType::I32], vec![]);
      self.fn_sb_push_bytes = reg(vec![ValType::I32, ValType::I32, ValType::I32], vec![]);
      self.fn_sb_push_indent = reg(vec![ValType::I32, ValType::I32], vec![]);
      self.fn_sb_push_json_str = reg(vec![ValType::I32, ValType::I32, ValType::I32], vec![]);
      self.fn_sb_push_cirru_token = reg(vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32], vec![]);
      if !self.json_serializers.is_empty() {
        self.fn_sb_push_json_f64 = reg(vec![ValType::I32, ValType::F64], vec![]);
      }
      if self.uses_edn_number_format {
        self.fn_sb_push_edn_f64 = reg(vec![ValType::I32, ValType::F64], vec![]);
      }
      self.fn_sb_finish = reg(vec![ValType::I32], vec![ValType::I32]);
      self.fn_sb_free = reg(vec![ValType::I32], vec![]);
    }

    if self.uses_json_eq {
      self.fn_json_eq = reg(vec![ValType::I32, ValType::I32], vec![ValType::I32]);
    }
    if self.uses_edn_eq {
      self.fn_edn_eq = reg(vec![ValType::I32, ValType::I32], vec![ValType::I32]);
    }
    if self.uses_json_fmt_dynamic {
      // (sb: i32, jv_ptr: i32, pretty: i32, depth: i32)
      self.fn_json_fmt_jv = reg(vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32], vec![]);
    }
    if self.uses_json_fmt_ev {
      // (sb: i32, ev_ptr: i32, pretty: i32, depth: i32)
      self.fn_json_fmt_ev = reg(vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32], vec![]);
    }
    if self.uses_edn_fmt_dynamic {
      // (sb: i32, ev_ptr: i32, nested: i32)
      self.fn_edn_fmt_ev = reg(vec![ValType::I32, ValType::I32, ValType::I32], vec![]);
    }

    if self.uses_json_parse || self.uses_cirru_parser {
      // $parse_num_slice(ptr: i32, len: i32, out_f64_ptr: i32) -> end_offset_or_neg1: i32
      self.fn_parse_num_slice = reg(vec![ValType::I32, ValType::I32, ValType::I32], vec![ValType::I32]);
    }

    if self.uses_json_parse {
      self.fn_json_skip_ws = reg(vec![ValType::I32, ValType::I32, ValType::I32], vec![ValType::I32]);
      self.fn_json_parse_str = reg(vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32], vec![ValType::I32]);
      self.fn_json_parse_val = reg(vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32], vec![ValType::I32]);
      self.fn_json_parse_entry = reg(vec![ValType::I32], vec![ValType::I32]);
    }

    if self.uses_cirru_parser {
      self.fn_parse_edn_number = reg(vec![ValType::I32, ValType::I32, ValType::I32], vec![ValType::I32]);
      self.fn_cirru_alloc_node = reg(vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32], vec![ValType::I32]);
      self.fn_cirru_push_child = reg(vec![ValType::I32, ValType::I32], vec![ValType::I32]);
      let typed_map = self
        .edn_decoders
        .values()
        .any(|spec| spec.graph.nodes.iter().any(|node| matches!(node, ShapeNode::Map { .. })));
      let typed_record_set = self.edn_decoders.values().any(|spec| {
        spec.graph.nodes.iter().any(|node| match node {
          ShapeNode::Set(inner) => spec.graph.contains_record(*inner),
          _ => false,
        })
      });
      if typed_map || typed_record_set {
        self.fn_cirru_same_form = reg(vec![ValType::I32; 4], vec![ValType::I32]);
      }
      if typed_map {
        self.fn_cirru_has_later_key = reg(vec![ValType::I32; 5], vec![ValType::I32]);
      }
      self.fn_cirru_parse_items = reg(
        vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32, ValType::I32],
        vec![ValType::I32],
      );
      self.fn_cirru_append_form = reg(vec![ValType::I32, ValType::I32, ValType::I32], vec![]);
      self.fn_cirru_parse = reg(vec![ValType::I32], vec![ValType::I32]);
      self.fn_cirru_free_arena = reg(vec![ValType::I32], vec![]);
    }

    if self.uses_edn_value_parse {
      self.fn_edn_parse_ev_node = reg(vec![ValType::I32, ValType::I32, ValType::I32], vec![ValType::I32]);
      self.fn_edn_parse_ev_entry = reg(vec![ValType::I32], vec![ValType::I32]);
    }

    for spec in self.json_serializers.values_mut() {
      let vt = wasm_val_type(spec.ty.as_ref());
      // (sb: i32, val: vt, depth: i32) -> ()
      spec.fn_idx = reg(vec![ValType::I32, vt, ValType::I32], vec![]);
    }

    for spec in self.edn_formatters.values_mut() {
      let vt = wasm_val_type(spec.ty.as_ref());
      // (sb: i32, val: vt, nested: i32) -> ()
      spec.fn_idx = reg(vec![ValType::I32, vt, ValType::I32], vec![]);
    }

    for spec in self.edn_decoders.values_mut() {
      for slot in &mut spec.node_fn_indices {
        // (arena: i32, node_idx: i32, out_box: i32) -> ok: i32
        *slot = reg(vec![ValType::I32, ValType::I32, ValType::I32], vec![ValType::I32]);
      }
      // entry(str_ptr: i32) -> Result<T, String>: i32
      spec.entry_try_fn_idx = reg(vec![ValType::I32], vec![ValType::I32]);
    }

    for spec in self.map_decoders.values_mut() {
      let in_vt = match &spec.input_kind {
        MapDecodeInputKind::JsonValue
        | MapDecodeInputKind::EdnValue
        | MapDecodeInputKind::TypedMap { .. }
        | MapDecodeInputKind::TypedList { .. } => ValType::I32,
      };
      for idx in 0..spec.node_fn_indices.len() {
        let node_in_vt = if idx == spec.graph.root {
          in_vt
        } else {
          match &spec.input_kind {
            MapDecodeInputKind::JsonValue | MapDecodeInputKind::EdnValue => ValType::I32,
            MapDecodeInputKind::TypedMap { val_ty, .. } => wasm_val_type(val_ty.as_ref()),
            MapDecodeInputKind::TypedList { elem_ty } => wasm_val_type(elem_ty.as_ref()),
          }
        };
        spec.node_fn_indices[idx] = reg(vec![node_in_vt, ValType::I32], vec![ValType::I32]);
      }
      spec.entry_try_fn_idx = reg(vec![in_vt], vec![ValType::I32]);
    }

    for spec in self.map_encoders.values_mut() {
      for task in &mut spec.tasks {
        let in_vt = wasm_val_type(task.in_ty.as_ref());
        let out_vt = wasm_val_type(task.out_ty.as_ref());
        task.fn_idx = reg(vec![in_vt], vec![out_vt]);
      }
      let root_task = &spec.tasks[spec.root_task_idx];
      let root_in_vt = wasm_val_type(root_task.in_ty.as_ref());
      let root_out_vt = wasm_val_type(root_task.out_ty.as_ref());
      spec.entry_fn_idx = reg(vec![root_in_vt], vec![root_out_vt]);
    }

    Ok(next_idx)
  }

  pub(crate) fn emit_functions(
    &self,
    env: &CompileEnv<'_>,
    type_sec: &mut TypeSection,
    sig_cache: &mut HashMap<(Vec<ValType>, Vec<ValType>), u32>,
    code_sec: &mut CodeSection,
  ) -> Result<(), PerceusCodegenError> {
    let io = env.import_offset;
    for function in &self.number_fns {
      let mut wasm = Function::new_with_locals_types(function.locals.iter().copied());
      for instruction in &function.instructions {
        wasm.instruction(instruction);
      }
      wasm.instruction(&Instruction::End);
      code_sec.function(&wasm);
    }
    if self.uses_sb {
      code_sec.function(&build_fn_sb_new(io));
      code_sec.function(&build_fn_sb_ensure(io));
      code_sec.function(&build_fn_sb_push_u8(self.fn_sb_ensure));
      code_sec.function(&build_fn_sb_push_bytes(self.fn_sb_ensure));
      code_sec.function(&build_fn_sb_push_indent(self.fn_sb_push_u8));
      code_sec.function(&build_fn_sb_push_json_str(self.fn_sb_push_u8));
      code_sec.function(&build_fn_sb_push_cirru_token(self.fn_sb_push_u8, self.fn_sb_push_bytes));
      if !self.json_serializers.is_empty() {
        code_sec.function(&build_fn_sb_push_json_f64(
          self.fn_sb_push_bytes,
          self.number_format_idx.expect("JSON number formatter"),
        ));
      }
      if self.uses_edn_number_format {
        code_sec.function(&build_fn_sb_push_edn_f64(
          io,
          self.fn_sb_push_bytes,
          self.number_format_idx.expect("EDN number formatter"),
        ));
      }
      code_sec.function(&build_fn_sb_finish(io));
      code_sec.function(&build_fn_sb_free(io));
    }

    if self.uses_json_eq {
      code_sec.function(&build_fn_json_eq(env)?);
    }
    if self.uses_edn_eq {
      code_sec.function(&build_fn_edn_eq(env)?);
    }
    if self.uses_json_fmt_dynamic {
      code_sec.function(&build_fn_json_fmt_jv(self, env)?);
    }
    if self.uses_json_fmt_ev {
      code_sec.function(&build_fn_json_fmt_ev(self, env)?);
    }
    if self.uses_edn_fmt_dynamic {
      code_sec.function(&build_fn_edn_fmt_ev(self, env)?);
    }

    if self.uses_json_parse || self.uses_cirru_parser {
      code_sec.function(&build_fn_parse_num_slice(self.number_parse_idx.expect("number parser")));
    }
    if self.uses_json_parse {
      code_sec.function(&build_fn_json_skip_ws());
      code_sec.function(&build_fn_json_parse_str(self));
      code_sec.function(&build_fn_json_parse_val(self, env)?);
      code_sec.function(&build_fn_json_parse_entry(self, env)?);
    }

    if self.uses_cirru_parser {
      code_sec.function(&build_fn_parse_edn_number(
        self.edn_number_validator_idx.expect("EDN number validator"),
        self.number_parse_idx.expect("EDN number parser"),
      ));
      code_sec.function(&build_fn_cirru_alloc_node(io));
      code_sec.function(&build_fn_cirru_push_child(io));
      if self.fn_cirru_same_form != 0 {
        code_sec.function(&build_fn_cirru_same_form(self.fn_cirru_same_form, self.fn_parse_edn_number));
      }
      if self.fn_cirru_has_later_key != 0 {
        code_sec.function(&build_fn_cirru_has_later_key(self.fn_cirru_same_form));
      }
      code_sec.function(&build_fn_cirru_parse_items(self));
      code_sec.function(&build_fn_cirru_append_form(self));
      code_sec.function(&build_fn_cirru_parse(self, io));
      code_sec.function(&build_fn_cirru_free_arena(self, io));
    }

    if self.uses_edn_value_parse {
      code_sec.function(&build_fn_edn_parse_ev_node(self, env)?);
      code_sec.function(&build_fn_edn_parse_ev_entry(self, env)?);
    }

    for spec in self.json_serializers.values() {
      code_sec.function(&build_fn_json_serializer(self, spec, env, type_sec, sig_cache)?);
    }

    for spec in self.edn_formatters.values() {
      code_sec.function(&build_fn_edn_formatter(self, spec, env, type_sec, sig_cache)?);
    }

    for spec in self.edn_decoders.values() {
      for node_idx in 0..spec.graph.nodes.len() {
        code_sec.function(&build_fn_edn_decode_node(self, spec, node_idx, env, type_sec, sig_cache)?);
      }
      code_sec.function(&build_fn_edn_decode_entry(self, spec, env)?);
    }

    for spec in self.map_decoders.values() {
      for node_idx in 0..spec.graph.nodes.len() {
        code_sec.function(&build_fn_map_decode_node(self, spec, node_idx, env, type_sec, sig_cache)?);
      }
      code_sec.function(&build_fn_map_decode_entry(self, spec, env)?);
    }

    for spec in self.map_encoders.values() {
      for task_idx in 0..spec.tasks.len() {
        code_sec.function(&build_fn_map_encode_node(self, spec, task_idx, env)?);
      }
      code_sec.function(&build_fn_map_encode_entry(spec, env));
    }

    Ok(())
  }
}

// ---------------------------------------------------------------------------
// Call-Site Dispatchers from `perceus_codegen`
// ---------------------------------------------------------------------------

pub(crate) fn try_emit_codec_nominal_borrowed_equals(
  cg: &mut PerceusWasmCtx<'_>,
  ty: &CalcitTypeAnnotation,
  a_local: u32,
  b_local: u32,
) -> Result<bool, PerceusCodegenError> {
  if is_nominal_named(ty, "JsonValue") && cg.codecs.uses_json_eq {
    cg.emit_raw(Instruction::LocalGet(a_local));
    cg.emit_raw(Instruction::LocalGet(b_local));
    cg.emit_raw(Instruction::Call(cg.codecs.fn_json_eq));
    return Ok(true);
  }
  if is_nominal_named(ty, "EdnValue") && cg.codecs.uses_edn_eq {
    cg.emit_raw(Instruction::LocalGet(a_local));
    cg.emit_raw(Instruction::LocalGet(b_local));
    cg.emit_raw(Instruction::Call(cg.codecs.fn_edn_eq));
    return Ok(true);
  }
  Ok(false)
}

pub(crate) fn try_emit_codec_method(
  cg: &mut PerceusWasmCtx<'_>,
  _expr_ty: &CalcitTypeAnnotation,
  receiver: &PerceusExpr,
  recv_ty: &CalcitTypeAnnotation,
  method: &str,
  args: &[PerceusExpr],
) -> Result<bool, PerceusCodegenError> {
  match method {
    "to-json" => {
      cg.expect_arity(".to-json", args, 0)?;
      emit_json_stringify_call(cg, receiver, recv_ty, false)?;
      Ok(true)
    }
    "to-json-pretty" => {
      cg.expect_arity(".to-json-pretty", args, 0)?;
      emit_json_stringify_call(cg, receiver, recv_ty, true)?;
      Ok(true)
    }
    "to-edn" => {
      cg.expect_arity(".to-edn", args, 0)?;
      emit_edn_format_call(cg, receiver, recv_ty, None, false)?;
      Ok(true)
    }
    _ => Ok(false),
  }
}

pub(crate) fn try_emit_codec_proc(
  cg: &mut PerceusWasmCtx<'_>,
  expr_ty: &CalcitTypeAnnotation,
  proc: CalcitProc,
  args: &[PerceusExpr],
) -> Result<bool, PerceusCodegenError> {
  match proc {
    CalcitProc::JsonStringify => try_emit_codec_core_call(cg, expr_ty, "json:stringify", args),
    CalcitProc::FormatCirruEdn => try_emit_codec_core_call(cg, expr_ty, "format-cirru-edn", args),
    _ => Ok(false),
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CodecCoreIntrinsic {
  JsonStringify { pretty: bool },
  EdnFormat { legacy_args: bool },
  JsonParse,
  EdnParse,
  ParseCirruEdnAs { unwrap: bool },
  DecodeMapAs { unwrap: bool },
  EncodeMapAs,
}

impl CodecCoreIntrinsic {
  fn from_name(name: &str) -> Option<Self> {
    match name {
      "json:stringify" | "json-stringify" => Some(Self::JsonStringify { pretty: false }),
      "json:pretty" | "json-pretty" => Some(Self::JsonStringify { pretty: true }),
      "format-cirru-edn" => Some(Self::EdnFormat { legacy_args: true }),
      "edn:format" => Some(Self::EdnFormat { legacy_args: false }),
      "json:parse" | "&try-parse-json-value" => Some(Self::JsonParse),
      "edn:parse" | "&edn:parse-pure" => Some(Self::EdnParse),
      "try-parse-cirru-edn-as" => Some(Self::ParseCirruEdnAs { unwrap: false }),
      "parse-cirru-edn-as" => Some(Self::ParseCirruEdnAs { unwrap: true }),
      "try-decode-map-as" => Some(Self::DecodeMapAs { unwrap: false }),
      "decode-map-as" => Some(Self::DecodeMapAs { unwrap: true }),
      "encode-map-as" => Some(Self::EncodeMapAs),
      _ => None,
    }
  }
}

pub(crate) fn is_codec_core_intrinsic(name: &str) -> bool {
  CodecCoreIntrinsic::from_name(name).is_some()
}

pub(crate) fn try_emit_codec_core_call(
  cg: &mut PerceusWasmCtx<'_>,
  expr_ty: &CalcitTypeAnnotation,
  name: &str,
  args: &[PerceusExpr],
) -> Result<bool, PerceusCodegenError> {
  let Some(intrinsic) = CodecCoreIntrinsic::from_name(name) else {
    return Ok(false);
  };
  match intrinsic {
    CodecCoreIntrinsic::JsonStringify { pretty } => {
      cg.expect_arity(name, args, 1)?;
      let val_eff = cg.effective_type(&args[0]);
      emit_json_stringify_call(cg, &args[0], val_eff.as_ref(), pretty)?;
      Ok(true)
    }
    CodecCoreIntrinsic::EdnFormat { legacy_args } => {
      if args.is_empty() || args.len() > 2 {
        return Err(PerceusCodegenError::new(
          cg.owner,
          format!("`{name}` expects 1 or 2 arguments, got {}", args.len()),
        ));
      }
      let val_eff = cg.effective_type(&args[0]);
      emit_edn_format_call(cg, &args[0], val_eff.as_ref(), args.get(1), legacy_args)?;
      Ok(true)
    }
    CodecCoreIntrinsic::JsonParse => {
      cg.expect_arity(name, args, 1)?;
      cg.emit_expr(&args[0])?;
      cg.emit_raw(Instruction::Call(cg.codecs.fn_json_parse_entry));
      Ok(true)
    }
    CodecCoreIntrinsic::EdnParse => {
      cg.expect_arity(name, args, 1)?;
      cg.emit_expr(&args[0])?;
      cg.emit_raw(Instruction::Call(cg.codecs.fn_edn_parse_ev_entry));
      Ok(true)
    }
    CodecCoreIntrinsic::ParseCirruEdnAs { unwrap } => {
      cg.expect_arity(name, args, 2)?;
      let PerceusExprKind::Literal(TypedLiteral::Str(shape_json)) = &args[1].kind else {
        return Err(PerceusCodegenError::new(
          cg.owner,
          format!("`{name}` requires a static DataShape descriptor literal"),
        ));
      };
      let spec = cg
        .codecs
        .edn_decoders
        .get(shape_json.as_ref())
        .ok_or_else(|| PerceusCodegenError::new(cg.owner, format!("missing pre-registered EDN decoder for `{name}`")))?;
      let entry_idx = spec.entry_try_fn_idx;
      let root_ty = spec.node_types[spec.graph.root].clone();
      cg.emit_expr(&args[0])?;
      cg.emit_raw(Instruction::Call(entry_idx));
      if unwrap {
        emit_unwrap_codec_result_or_trap(cg, &root_ty, expr_ty)?;
      }
      Ok(true)
    }
    CodecCoreIntrinsic::DecodeMapAs { unwrap } => {
      cg.expect_arity(name, args, 2)?;
      let PerceusExprKind::Literal(TypedLiteral::Str(shape_json)) = &args[1].kind else {
        if unwrap {
          return Ok(false);
        }
        return Err(PerceusCodegenError::new(
          cg.owner,
          format!("`{name}` requires a static DataShape descriptor literal"),
        ));
      };
      let in_eff = cg.effective_type(&args[0]);
      let (in_tag, _) = match classify_map_decode_input(cg.owner, in_eff.as_ref()) {
        Ok(pair) => pair,
        Err(_) if unwrap => return Ok(false),
        Err(_) => {
          emit_static_try_decode_map_as(cg, expr_ty, &args[0], in_eff.as_ref(), shape_json.as_ref(), false)?;
          return Ok(true);
        }
      };
      let key = format!("{in_tag}::{shape_json}");
      let spec = cg
        .codecs
        .map_decoders
        .get(&key)
        .ok_or_else(|| PerceusCodegenError::new(cg.owner, format!("missing pre-registered map decoder for `{name}`")))?;
      let entry_idx = spec.entry_try_fn_idx;
      let root_ty = spec.node_types[spec.graph.root].clone();
      cg.emit_expr(&args[0])?;
      cg.emit_raw(Instruction::Call(entry_idx));
      if unwrap {
        emit_unwrap_codec_result_or_trap(cg, &root_ty, expr_ty)?;
      }
      Ok(true)
    }
    CodecCoreIntrinsic::EncodeMapAs => {
      cg.expect_arity(name, args, 2)?;
      let PerceusExprKind::Literal(TypedLiteral::Str(shape_json)) = &args[1].kind else {
        return Err(PerceusCodegenError::new(
          cg.owner,
          "`encode-map-as` requires a static DataShape descriptor literal",
        ));
      };
      let key = map_encoder_spec_key(cg.owner, expr_ty, shape_json.as_ref(), cg.registry)?;
      let entry_idx = cg
        .codecs
        .map_encoders
        .get(&key)
        .map(|s| s.entry_fn_idx)
        .ok_or_else(|| PerceusCodegenError::new(cg.owner, format!("missing pre-registered map encoder `{key}`")))?;
      cg.emit_expr(&args[0])?;
      cg.emit_raw(Instruction::Call(entry_idx));
      Ok(true)
    }
  }
}

fn emit_unwrap_codec_result_or_trap(
  cg: &mut PerceusWasmCtx<'_>,
  ok_ty: &Arc<CalcitTypeAnnotation>,
  expr_ty: &CalcitTypeAnnotation,
) -> Result<(), PerceusCodegenError> {
  let res_ty = result_str_err_type(ok_ty.clone());
  let r_layout = cg.resolve_enum_layout(None, res_ty.as_ref(), None)?;
  let ok_idx = r_layout
    .resolve_variant_index(&EdnTag::new("ok"), None)
    .ok_or_else(|| PerceusCodegenError::new(cg.owner, "Result layout missing `:ok`"))?;
  let v_ty = wasm_val_type(expr_ty);
  let is_heap = classify_ownership(expr_ty).is_heap_managed() && v_ty == ValType::I32;

  let r_tmp = cg.alloc_local(ValType::I32);
  cg.emit(Instruction::LocalTee(r_tmp));
  cg.emit(Instruction::I32Load(mem_i32(8)));
  cg.emit(Instruction::I32Const(ok_idx as i32));
  cg.emit(Instruction::I32Eq);
  cg.emit(Instruction::If(BlockType::Result(v_ty)));
  cg.block_depth += 1;
  {
    let v_tmp = cg.alloc_local(v_ty);
    cg.emit(Instruction::LocalGet(r_tmp));
    cg.emit_load_slot(EnumLayout::payload_offset(0), v_ty);
    cg.emit(Instruction::LocalSet(v_tmp));
    if is_heap {
      cg.emit(Instruction::LocalGet(v_tmp));
      cg.emit(Instruction::Call(FN_RC_DUP));
    }
    cg.emit(Instruction::LocalGet(r_tmp));
    cg.emit(Instruction::Call(FN_RC_DROP));
    cg.emit(Instruction::LocalGet(v_tmp));
  }
  cg.emit(Instruction::Else);
  {
    cg.emit(Instruction::LocalGet(r_tmp));
    cg.emit(Instruction::Call(FN_RC_DROP));
    cg.emit(Instruction::Unreachable);
  }
  cg.emit(Instruction::End);
  cg.block_depth -= 1;
  Ok(())
}

fn emit_json_stringify_call(
  cg: &mut PerceusWasmCtx<'_>,
  val_expr: &PerceusExpr,
  val_ty: &CalcitTypeAnnotation,
  pretty: bool,
) -> Result<(), PerceusCodegenError> {
  let norm = unwrap_schema_alias(val_ty).unwrap_or_else(|| Arc::new(val_ty.clone()));
  let full_key = json_serializer_key(cg.registry, norm.as_ref(), pretty)
    .ok_or_else(|| PerceusCodegenError::new(cg.owner, format!("cannot serialize `{norm:?}` to JSON")))?;
  let spec = cg
    .codecs
    .json_serializers
    .get(&full_key)
    .ok_or_else(|| PerceusCodegenError::new(cg.owner, format!("missing JSON serializer for `{full_key}`")))?;
  let fn_idx = spec.fn_idx;
  let vt = wasm_val_type(norm.as_ref());
  let is_heap = effective_ownership(val_expr.ownership, norm.as_ref()).is_heap_managed() && vt == ValType::I32;

  cg.emit_expr(val_expr)?;
  let val_tmp = cg.alloc_local(vt);
  cg.emit(Instruction::LocalSet(val_tmp));

  let sb = cg.alloc_local(ValType::I32);
  cg.emit_raw(Instruction::Call(cg.codecs.fn_sb_new));
  cg.emit(Instruction::LocalTee(sb));
  cg.emit(Instruction::LocalGet(val_tmp));
  cg.emit(Instruction::I32Const(0));
  cg.emit_raw(Instruction::Call(fn_idx));

  if is_heap {
    cg.emit(Instruction::LocalGet(val_tmp));
    cg.emit(Instruction::Call(FN_RC_DROP));
  }

  cg.emit(Instruction::LocalGet(sb));
  cg.emit(Instruction::I32Load(mem_i32(SB_FAILED_OFFSET)));
  cg.emit(Instruction::If(BlockType::Empty));
  cg.emit(Instruction::LocalGet(sb));
  cg.emit_raw(Instruction::Call(cg.codecs.fn_sb_free));
  cg.emit(Instruction::Unreachable);
  cg.emit(Instruction::End);
  cg.emit(Instruction::LocalGet(sb));
  cg.emit_raw(Instruction::Call(cg.codecs.fn_sb_finish));
  Ok(())
}

fn is_edn_top_level_scalar(ty: &CalcitTypeAnnotation) -> bool {
  if let Some(exp) = unwrap_schema_alias(ty) {
    return is_edn_top_level_scalar(exp.as_ref());
  }
  matches!(
    ty,
    CalcitTypeAnnotation::Nil
      | CalcitTypeAnnotation::Unit
      | CalcitTypeAnnotation::Bool
      | CalcitTypeAnnotation::Number
      | CalcitTypeAnnotation::Numeric(_)
      | CalcitTypeAnnotation::String
      | CalcitTypeAnnotation::Symbol
      | CalcitTypeAnnotation::Tag
  )
}

fn emit_edn_format_call(
  cg: &mut PerceusWasmCtx<'_>,
  val_expr: &PerceusExpr,
  val_ty: &CalcitTypeAnnotation,
  flag_expr: Option<&PerceusExpr>,
  wrap_newlines: bool,
) -> Result<(), PerceusCodegenError> {
  let norm = unwrap_schema_alias(val_ty).unwrap_or_else(|| Arc::new(val_ty.clone()));
  let base_key = cg
    .registry
    .monomorphized_type_key(norm.as_ref(), 0)
    .ok_or_else(|| PerceusCodegenError::new(cg.owner, format!("cannot format `{norm:?}` to Cirru EDN")))?;
  let full_key = format!("edn:{base_key}");
  let spec = cg
    .codecs
    .edn_formatters
    .get(&full_key)
    .ok_or_else(|| PerceusCodegenError::new(cg.owner, format!("missing Cirru EDN formatter for `{full_key}`")))?;
  let fn_idx = spec.fn_idx;
  let vt = wasm_val_type(norm.as_ref());
  let is_heap = effective_ownership(val_expr.ownership, norm.as_ref()).is_heap_managed() && vt == ValType::I32;

  cg.emit_expr(val_expr)?;
  let val_tmp = cg.alloc_local(vt);
  cg.emit(Instruction::LocalSet(val_tmp));

  if let Some(flag) = flag_expr {
    cg.emit_expr(flag)?;
    if flag.ownership.is_heap_managed() {
      cg.emit(Instruction::Call(FN_RC_DROP));
    } else {
      cg.emit(Instruction::Drop);
    }
  }

  let sb = cg.alloc_local(ValType::I32);
  cg.emit_raw(Instruction::Call(cg.codecs.fn_sb_new));
  cg.emit(Instruction::LocalSet(sb));

  if wrap_newlines {
    // Leading '\n'
    cg.emit(Instruction::LocalGet(sb));
    cg.emit(Instruction::I32Const(b'\n' as i32));
    cg.emit_raw(Instruction::Call(cg.codecs.fn_sb_push_u8));
  }

  if is_edn_top_level_scalar(norm.as_ref()) {
    let (do_addr, do_len) = cg.registry.lookup_string(b"do ");
    cg.emit(Instruction::LocalGet(sb));
    cg.emit(Instruction::I32Const(do_addr));
    cg.emit(Instruction::I32Const(do_len));
    cg.emit_raw(Instruction::Call(cg.codecs.fn_sb_push_bytes));
  } else if is_nominal_named(norm.as_ref(), "EdnValue") {
    // Dynamic EdnValue: emit `do ` if variant is scalar (:nil, :bool, :number, :string, :symbol, :tag)
    let ev_layout = cg.resolve_enum_layout(None, norm.as_ref(), None)?;
    let list_idx = ev_layout.resolve_variant_index(&EdnTag::new("list"), None).unwrap_or(99) as i32;
    let map_idx = ev_layout.resolve_variant_index(&EdnTag::new("map"), None).unwrap_or(99) as i32;
    let set_idx = ev_layout.resolve_variant_index(&EdnTag::new("set"), None).unwrap_or(99) as i32;
    let tag_tmp = cg.alloc_local(ValType::I32);
    cg.emit(Instruction::LocalGet(val_tmp));
    cg.emit(Instruction::I32Load(mem_i32(8)));
    cg.emit(Instruction::LocalTee(tag_tmp));
    cg.emit(Instruction::I32Const(list_idx));
    cg.emit(Instruction::I32Ne);
    cg.emit(Instruction::LocalGet(tag_tmp));
    cg.emit(Instruction::I32Const(map_idx));
    cg.emit(Instruction::I32Ne);
    cg.emit(Instruction::I32And);
    cg.emit(Instruction::LocalGet(tag_tmp));
    cg.emit(Instruction::I32Const(set_idx));
    cg.emit(Instruction::I32Ne);
    cg.emit(Instruction::I32And);
    cg.emit(Instruction::If(BlockType::Empty));
    cg.block_depth += 1;
    let (do_addr, do_len) = cg.registry.lookup_string(b"do ");
    cg.emit(Instruction::LocalGet(sb));
    cg.emit(Instruction::I32Const(do_addr));
    cg.emit(Instruction::I32Const(do_len));
    cg.emit_raw(Instruction::Call(cg.codecs.fn_sb_push_bytes));
    cg.emit(Instruction::End);
    cg.block_depth -= 1;
  }

  cg.emit(Instruction::LocalGet(sb));
  cg.emit(Instruction::LocalGet(val_tmp));
  cg.emit(Instruction::I32Const(0));
  cg.emit_raw(Instruction::Call(fn_idx));

  if wrap_newlines {
    // Trailing '\n'
    cg.emit(Instruction::LocalGet(sb));
    cg.emit(Instruction::I32Const(b'\n' as i32));
    cg.emit_raw(Instruction::Call(cg.codecs.fn_sb_push_u8));
  }

  if is_heap {
    cg.emit(Instruction::LocalGet(val_tmp));
    cg.emit(Instruction::Call(FN_RC_DROP));
  }

  // Enforce MAX_EDN_OUTPUT_BYTES (64 KiB) matching legacy WASM Cirru EDN formatter limit.
  cg.emit(Instruction::LocalGet(sb));
  cg.emit(Instruction::I32Load(mem_i32(12)));
  cg.emit(Instruction::I32Const(64 * 1024));
  cg.emit(Instruction::I32GtU);
  cg.emit(Instruction::If(BlockType::Empty));
  cg.emit(Instruction::Unreachable);
  cg.emit(Instruction::End);

  cg.emit(Instruction::LocalGet(sb));
  cg.emit_raw(Instruction::Call(cg.codecs.fn_sb_finish));
  Ok(())
}

fn is_numeric_str_format_target(ty: &CalcitTypeAnnotation) -> bool {
  if let Some(expanded) = unwrap_schema_alias(ty) {
    return is_numeric_str_format_target(expanded.as_ref());
  }
  if let CalcitTypeAnnotation::TypeSlot(slot) = ty
    && let Some(resolved) = calcit_core::calcit::resolve_type_slot(slot.as_ref())
  {
    return is_numeric_str_format_target(resolved.as_ref());
  }
  match ty {
    CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_) => true,
    CalcitTypeAnnotation::Nullable(inner, _) => is_numeric_str_format_target(inner.as_ref()),
    _ => false,
  }
}

fn is_compound_str_format_target(ty: &CalcitTypeAnnotation) -> bool {
  if let Some(expanded) = unwrap_schema_alias(ty) {
    return is_compound_str_format_target(expanded.as_ref());
  }
  if let CalcitTypeAnnotation::TypeSlot(slot) = ty
    && let Some(resolved) = calcit_core::calcit::resolve_type_slot(slot.as_ref())
  {
    return is_compound_str_format_target(resolved.as_ref());
  }
  matches!(
    ty,
    CalcitTypeAnnotation::List(_)
      | CalcitTypeAnnotation::Set(_)
      | CalcitTypeAnnotation::Map(_, _)
      | CalcitTypeAnnotation::Tuple(_)
      | CalcitTypeAnnotation::Struct(_, _)
      | CalcitTypeAnnotation::StructValue(_)
      | CalcitTypeAnnotation::Enum(_, _)
      | CalcitTypeAnnotation::EnumValue(_)
      | CalcitTypeAnnotation::AnonymousEnum
      | CalcitTypeAnnotation::TypeRef(_, _)
      | CalcitTypeAnnotation::Nullable(_, _)
      | CalcitTypeAnnotation::Any
  )
}

pub(crate) fn try_emit_local_compound_to_str(
  cg: &mut PerceusWasmCtx<'_>,
  val_local: u32,
  val_ty: &CalcitTypeAnnotation,
) -> Result<Option<u32>, PerceusCodegenError> {
  if !is_compound_str_format_target(val_ty) {
    return Ok(None);
  }
  let norm = unwrap_schema_alias(val_ty).unwrap_or_else(|| Arc::new(val_ty.clone()));
  let Some(base_key) = cg.registry.monomorphized_type_key(norm.as_ref(), 0) else {
    return Ok(None);
  };
  let full_key = format!("edn:{base_key}");
  let Some(spec) = cg.codecs.edn_formatters.get(&full_key) else {
    return Ok(None);
  };
  let fn_idx = spec.fn_idx;
  let vt = wasm_val_type(norm.as_ref());
  let is_heap = classify_ownership(norm.as_ref()).is_heap_managed() && vt == ValType::I32;

  let sb = cg.alloc_local(ValType::I32);
  let out = cg.alloc_local(ValType::I32);
  cg.emit_raw(Instruction::Call(cg.codecs.fn_sb_new));
  cg.emit(Instruction::LocalTee(sb));
  cg.emit(Instruction::LocalGet(val_local));
  cg.emit(Instruction::I32Const(1));
  cg.emit_raw(Instruction::Call(fn_idx));

  if is_heap {
    cg.emit(Instruction::LocalGet(val_local));
    cg.emit(Instruction::Call(FN_RC_DROP));
  }

  cg.emit(Instruction::LocalGet(sb));
  cg.emit_raw(Instruction::Call(cg.codecs.fn_sb_finish));
  cg.emit(Instruction::LocalSet(out));
  Ok(Some(out))
}

// ---------------------------------------------------------------------------
// Growable Perceus `StringBuilder` Builders (`$sb_*`)
// ---------------------------------------------------------------------------

fn emit_store_str_header(f: &mut Function, ptr_local: u32, aligned_local: u32, len_local: u32) {
  f.instruction(&Instruction::LocalGet(ptr_local));
  f.instruction(&Instruction::LocalGet(aligned_local));
  f.instruction(&Instruction::I32Const(LARGE_BLOCK_SIZE_TAG));
  f.instruction(&Instruction::LocalGet(aligned_local));
  f.instruction(&Instruction::I32Const(FREE_LIST_MAX_BYTES));
  f.instruction(&Instruction::I32LtU);
  f.instruction(&Instruction::Select);
  f.instruction(&Instruction::I32Const(16));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::I32Const(DESC_STRING & 0xFFFF));
  f.instruction(&Instruction::I32Or);
  f.instruction(&Instruction::I32Store(mem_i32(4)));

  f.instruction(&Instruction::LocalGet(ptr_local));
  f.instruction(&Instruction::LocalGet(len_local));
  f.instruction(&Instruction::I32Store(mem_i32(8)));
}

const SB_FAILED_OFFSET: u64 = 20;

/// `$sb_new() -> sb_ptr: i32`
/// Layout of 24-byte `sb` block: `[rc=1, size=24<<16, buf_ptr @ +8, len @ +12, cap @ +16, failed @ +20]`
fn build_fn_sb_new(io: u32) -> Function {
  // Local 0: buf_ptr, Local 1: sb_ptr
  let mut f = Function::new([(2, ValType::I32)]);
  f.instruction(&Instruction::I32Const(64));
  f.instruction(&Instruction::Call(io + FN_ALLOC));
  f.instruction(&Instruction::LocalTee(0));
  f.instruction(&Instruction::I32Const((64 << 16) | DESC_STRING));
  f.instruction(&Instruction::I32Store(mem_i32(4)));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32Store(mem_i32(8)));

  f.instruction(&Instruction::I32Const(24));
  f.instruction(&Instruction::Call(io + FN_ALLOC));
  f.instruction(&Instruction::LocalTee(1));
  f.instruction(&Instruction::I32Const(24 << 16));
  f.instruction(&Instruction::I32Store(mem_i32(4)));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Store(mem_i32(8)));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32Store(mem_i32(12)));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Const(52));
  f.instruction(&Instruction::I32Store(mem_i32(16)));

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32Store(mem_i32(SB_FAILED_OFFSET)));

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::End);
  f
}

/// `$sb_ensure(sb: i32, add_len: i32)`
fn build_fn_sb_ensure(io: u32) -> Function {
  // Param 0: sb, Param 1: add_len
  // Locals: 2=len, 3=cap, 4=req, 5=new_cap, 6=aligned, 7=old_buf, 8=new_buf
  let mut f = Function::new([(7, ValType::I32)]);
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(12)));
  f.instruction(&Instruction::LocalTee(2));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalTee(4));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::LocalTee(3));
  f.instruction(&Instruction::I32GtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    // new_cap = max(cap * 2, req)
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::LocalTee(5));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::Select);
    f.instruction(&Instruction::LocalSet(5));

    // aligned = (new_cap + 19) & !7
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(19));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Const(-8));
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::LocalTee(6));
    f.instruction(&Instruction::Call(io + FN_ALLOC));
    f.instruction(&Instruction::LocalSet(8));

    emit_store_str_header(&mut f, 8, 6, 2);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::LocalSet(7));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::I32Const(12));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(12));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::Call(io + FN_FREE));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::I32Store(mem_i32(8)));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(12));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::I32Store(mem_i32(16)));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);
  f
}

/// `$sb_push_u8(sb: i32, byte: i32)`
fn build_fn_sb_push_u8(fn_sb_ensure: u32) -> Function {
  // Param 0: sb, Param 1: byte; Local 2: len
  let mut f = Function::new([(1, ValType::I32)]);
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::Call(fn_sb_ensure));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(12)));
  f.instruction(&Instruction::LocalSet(2));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Store8(mem_u8(12)));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::I32Store(mem_i32(12)));
  f.instruction(&Instruction::End);
  f
}

/// `$sb_push_bytes(sb: i32, src_ptr: i32, src_len: i32)`
fn build_fn_sb_push_bytes(fn_sb_ensure: u32) -> Function {
  // Param 0: sb, Param 1: src_ptr, Param 2: src_len; Local 3: len
  let mut f = Function::new([(1, ValType::I32)]);
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32GtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::Call(fn_sb_ensure));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_i32(12)));
    f.instruction(&Instruction::LocalSet(3));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::I32Const(12));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Store(mem_i32(12)));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);
  f
}

/// `$sb_push_indent(sb: i32, depth: i32)` -> pushes `depth * 2` spaces
fn build_fn_sb_push_indent(fn_sb_push_u8: u32) -> Function {
  // Param 0: sb, Param 1: depth; Local 2: count, Local 3: i
  let mut f = Function::new([(2, ValType::I32)]);
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::LocalSet(2));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(3));

  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32GeS);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(b' ' as i32));
    f.instruction(&Instruction::Call(fn_sb_push_u8));

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(3));
    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);
  f
}

fn emit_hex_nibble_char(f: &mut Function, val_local: u32, shift: i32) {
  // pushes lowercase ASCII hex char for `(val >> shift) & 0xF`
  f.instruction(&Instruction::LocalGet(val_local));
  if shift > 0 {
    f.instruction(&Instruction::I32Const(shift));
    f.instruction(&Instruction::I32ShrU);
  }
  f.instruction(&Instruction::I32Const(0xF));
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::I32Const(b'0' as i32));
  f.instruction(&Instruction::I32Add);
  // if > '9', add 39 ('a' - '9' - 1)
  f.instruction(&Instruction::LocalGet(val_local));
  if shift > 0 {
    f.instruction(&Instruction::I32Const(shift));
    f.instruction(&Instruction::I32ShrU);
  }
  f.instruction(&Instruction::I32Const(0xF));
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::I32Const(10));
  f.instruction(&Instruction::I32GeU);
  f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
  f.instruction(&Instruction::I32Const(39));
  f.instruction(&Instruction::Else);
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::I32Add);
}

/// `$sb_push_json_str(sb: i32, src_ptr: i32, src_len: i32)`
fn build_fn_sb_push_json_str(fn_sb_push_u8: u32) -> Function {
  // Param 0: sb, Param 1: src_ptr, Param 2: src_len; Local 3: i, Local 4: b
  let mut f = Function::new([(2, ValType::I32)]);
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(b'"' as i32));
  f.instruction(&Instruction::Call(fn_sb_push_u8));

  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(3));
  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem_u8(0)));
    f.instruction(&Instruction::LocalSet(4));

    // '"' or '\\'
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(b'"' as i32));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(b'\\' as i32));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b'\\' as i32));
      f.instruction(&Instruction::Call(fn_sb_push_u8));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::Call(fn_sb_push_u8));
    }
    f.instruction(&Instruction::Else);
    {
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Const(0x20));
      f.instruction(&Instruction::I32LtU);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b'\\' as i32));
        f.instruction(&Instruction::Call(fn_sb_push_u8));

        // \b (8), \t (9), \n (10), \f (12), \r (13), else \u00XX
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Const(0x0A));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b'n' as i32));
        f.instruction(&Instruction::Call(fn_sb_push_u8));
        f.instruction(&Instruction::Else);

        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Const(0x0D));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b'r' as i32));
        f.instruction(&Instruction::Call(fn_sb_push_u8));
        f.instruction(&Instruction::Else);

        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Const(0x09));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b't' as i32));
        f.instruction(&Instruction::Call(fn_sb_push_u8));
        f.instruction(&Instruction::Else);

        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Const(0x08));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b'b' as i32));
        f.instruction(&Instruction::Call(fn_sb_push_u8));
        f.instruction(&Instruction::Else);

        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Const(0x0C));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b'f' as i32));
        f.instruction(&Instruction::Call(fn_sb_push_u8));
        f.instruction(&Instruction::Else);

        for c in *b"u00" {
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(c as i32));
          f.instruction(&Instruction::Call(fn_sb_push_u8));
        }
        f.instruction(&Instruction::LocalGet(0));
        emit_hex_nibble_char(&mut f, 4, 4);
        f.instruction(&Instruction::Call(fn_sb_push_u8));
        f.instruction(&Instruction::LocalGet(0));
        emit_hex_nibble_char(&mut f, 4, 0);
        f.instruction(&Instruction::Call(fn_sb_push_u8));

        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);
      }
      f.instruction(&Instruction::Else);
      {
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::Call(fn_sb_push_u8));
      }
      f.instruction(&Instruction::End);
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(3));
    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(b'"' as i32));
  f.instruction(&Instruction::Call(fn_sb_push_u8));
  f.instruction(&Instruction::End);
  f
}

/// `$sb_push_cirru_token(sb: i32, src_ptr: i32, src_len: i32, prefix: i32)`
/// `prefix`: low byte is `b'|'` for String, `b':'` for Tag, `b'\''` for Symbol;
/// bit 8 (`0x100`) opts into leaving non-ASCII UTF-8 bytes (`>= 0x80`) unquoted for `str` display.
fn build_fn_sb_push_cirru_token(fn_sb_push_u8: u32, fn_sb_push_bytes: u32) -> Function {
  // Param 0: sb, 1: src_ptr, 2: src_len, 3: prefix (low byte = prefix char, bit 8 = allow_non_ascii)
  // Locals: 4=i, 5=b, 6=needs_quote, 7=allow_non_ascii
  let mut f = Function::new([(4, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Const(0x100));
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::LocalSet(7));
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Const(0xFF));
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::LocalSet(3));

  // Empty string with `|` is valid bare `|`; empty `:tag` or `'sym` requires quotes.
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Eqz);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(b'|' as i32));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b'|' as i32));
      f.instruction(&Instruction::Call(fn_sb_push_u8));
    }
    f.instruction(&Instruction::Else);
    {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b'"' as i32));
      f.instruction(&Instruction::Call(fn_sb_push_u8));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::Call(fn_sb_push_u8));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b'"' as i32));
      f.instruction(&Instruction::Call(fn_sb_push_u8));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // Check if any byte requires quoting: b <= 0x20 || b == 0x7F || b in ['"', '\\', '(', ')', ';', ',', '$']
  // Non-ASCII UTF-8 bytes (>= 0x80) are valid in bare Cirru `|...` tokens.
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(6));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(4));
  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem_u8(0)));
    f.instruction(&Instruction::LocalTee(5));
    f.instruction(&Instruction::I32Const(0x20));
    f.instruction(&Instruction::I32LeU);
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(0x7F));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(0x80));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::I32Or);
    for special in *b"\"\\();,$" {
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32Const(special as i32));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::I32Or);
    }
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::LocalSet(6));
    f.instruction(&Instruction::Br(2));
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(4));
    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::I32Eqz);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::Call(fn_sb_push_u8));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::Call(fn_sb_push_bytes));
  }
  f.instruction(&Instruction::Else);
  {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(b'"' as i32));
    f.instruction(&Instruction::Call(fn_sb_push_u8));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::Call(fn_sb_push_u8));

    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(4));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load8U(mem_u8(0)));
      f.instruction(&Instruction::LocalSet(5));

      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32Const(b'"' as i32));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32Const(b'\\' as i32));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::I32Or);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b'\\' as i32));
        f.instruction(&Instruction::Call(fn_sb_push_u8));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::Call(fn_sb_push_u8));
      }
      f.instruction(&Instruction::Else);
      {
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Const(b'\n' as i32));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b'\\' as i32));
        f.instruction(&Instruction::Call(fn_sb_push_u8));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b'n' as i32));
        f.instruction(&Instruction::Call(fn_sb_push_u8));
        f.instruction(&Instruction::Else);

        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Const(b'\t' as i32));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b'\\' as i32));
        f.instruction(&Instruction::Call(fn_sb_push_u8));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b't' as i32));
        f.instruction(&Instruction::Call(fn_sb_push_u8));
        f.instruction(&Instruction::Else);

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::Call(fn_sb_push_u8));

        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);
      }
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(4));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(b'"' as i32));
    f.instruction(&Instruction::Call(fn_sb_push_u8));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);
  f
}

/// `$sb_push_json_f64(sb: i32, val: f64)` -> marks NaN and infinity so the caller can clean up before trapping
fn build_fn_sb_push_json_f64(fn_sb_push_bytes: u32, format: u32) -> Function {
  let mut f = Function::new([]);
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::F64Sub);
  f.instruction(&Instruction::F64Const(Ieee64::from(0.0)));
  f.instruction(&Instruction::F64Ne);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Store(mem_i32(SB_FAILED_OFFSET)));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);
  emit_push_finite_f64(&mut f, fn_sb_push_bytes, format, true);
  f.instruction(&Instruction::End);
  f
}

fn build_fn_sb_push_edn_f64(io: u32, fn_sb_push_bytes: u32, format: u32) -> Function {
  let mut f = Function::new([(1, ValType::I32)]);
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::F64Abs);
  f.instruction(&Instruction::F64Const(Ieee64::from(f64::INFINITY)));
  f.instruction(&Instruction::F64Lt);
  f.instruction(&Instruction::If(BlockType::Empty));
  emit_push_finite_f64(&mut f, fn_sb_push_bytes, format, false);
  f.instruction(&Instruction::Else);
  // Preserve the EDN spellings for NaN and infinity.
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::Call(io + FN_F64_TO_STR));
  f.instruction(&Instruction::LocalSet(2));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(12));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::Call(fn_sb_push_bytes));
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::Call(io + FN_RC_DROP));
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);
  f
}

fn emit_push_finite_f64(f: &mut Function, fn_sb_push_bytes: u32, format: u32, normalize_zero: bool) {
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(number_format::NUMBER_SCRATCH));
  f.instruction(&Instruction::LocalGet(1));
  if normalize_zero {
    f.instruction(&Instruction::F64Const(Ieee64::from(0.0)));
    f.instruction(&Instruction::F64Add);
  }
  f.instruction(&Instruction::I32Const(number_format::NUMBER_SCRATCH));
  f.instruction(&Instruction::Call(format));
  f.instruction(&Instruction::Call(fn_sb_push_bytes));
}

/// `$sb_finish(sb: i32) -> str_ptr: i32`
/// Stores final `len` into `buf_ptr + 8`, frees the 24-byte `sb` wrapper, and returns `buf_ptr` (`rc = 1`).
fn build_fn_sb_finish(io: u32) -> Function {
  // Param 0: sb; Local 1: buf_ptr
  let mut f = Function::new([(1, ValType::I32)]);
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalTee(1));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(12)));
  f.instruction(&Instruction::I32Store(mem_i32(8)));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::Call(io + FN_FREE));

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::End);
  f
}

/// `$sb_free(sb: i32)` -> frees both `buf_ptr` and `sb` on abort/error paths.
fn build_fn_sb_free(io: u32) -> Function {
  let mut f = Function::new([]);
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Eqz);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::Call(io + FN_FREE));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::Call(io + FN_FREE));
  f.instruction(&Instruction::End);
  f
}

// ---------------------------------------------------------------------------
// Recursive Borrowed Equality for `JsonValue` & `EdnValue`
// ---------------------------------------------------------------------------

fn build_fn_json_eq(env: &CompileEnv<'_>) -> Result<Function, PerceusCodegenError> {
  let io = env.import_offset;
  let fn_self = env.codecs.fn_json_eq;
  let jv_ty = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/JsonValue"), Arc::new(Vec::new()));
  let layout = env
    .registry
    .lookup_enum_spec(None, &jv_ty, None)
    .ok_or_else(|| PerceusCodegenError::new("$json_eq", "missing JsonValue layout"))?;
  let v_null = layout.resolve_variant_index(&EdnTag::new("null"), None).unwrap_or(0) as i32;
  let v_bool = layout.resolve_variant_index(&EdnTag::new("bool"), None).unwrap_or(1) as i32;
  let v_num = layout.resolve_variant_index(&EdnTag::new("number"), None).unwrap_or(2) as i32;
  let v_str = layout.resolve_variant_index(&EdnTag::new("string"), None).unwrap_or(3) as i32;
  let v_arr = layout.resolve_variant_index(&EdnTag::new("array"), None).unwrap_or(4) as i32;
  let v_obj = layout.resolve_variant_index(&EdnTag::new("object"), None).unwrap_or(5) as i32;

  // Param 0: a, Param 1: b
  // Locals: 2=tag, 3=pa, 4=pb, 5=len, 6=i, 7=j, 8=ka, 9=found
  let mut f = Function::new([(8, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalTee(2));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::I32Ne);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(v_null));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(v_bool));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(v_num));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::F64Load(mem_f64(16)));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::F64Load(mem_f64(16)));
  f.instruction(&Instruction::F64Eq);
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(v_str));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::Call(io + FN_STR_EQ_BORROW));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(v_arr));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_i32(16)));
    f.instruction(&Instruction::LocalTee(3));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::LocalTee(5));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Load(mem_i32(16)));
    f.instruction(&Instruction::LocalTee(4));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::I32Ne);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(6));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(3));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(16)));

      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(3));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(16)));

      f.instruction(&Instruction::Call(fn_self));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(6));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // v_obj: Map<String, JsonValue>
  let _ = v_obj;
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::LocalTee(3));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalTee(5));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::LocalTee(4));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::I32Ne);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(6));
  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load(mem_i32(16)));
    f.instruction(&Instruction::LocalSet(8));

    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(9));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(7));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(4));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(16)));
      f.instruction(&Instruction::Call(io + FN_STR_EQ_BORROW));
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(24)));

        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(24)));

        f.instruction(&Instruction::Call(fn_self));
        f.instruction(&Instruction::LocalSet(9));
        f.instruction(&Instruction::Br(2));
      }
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(7));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(6));
    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::End);
  Ok(f)
}

fn build_fn_edn_eq(env: &CompileEnv<'_>) -> Result<Function, PerceusCodegenError> {
  let io = env.import_offset;
  let fn_self = env.codecs.fn_edn_eq;
  let ev_ty = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/EdnValue"), Arc::new(Vec::new()));
  let layout = env
    .registry
    .lookup_enum_spec(None, &ev_ty, None)
    .ok_or_else(|| PerceusCodegenError::new("$edn_eq", "missing EdnValue layout"))?;
  let v_nil = layout.resolve_variant_index(&EdnTag::new("nil"), None).unwrap_or(0) as i32;
  let v_bool = layout.resolve_variant_index(&EdnTag::new("bool"), None).unwrap_or(1) as i32;
  let v_num = layout.resolve_variant_index(&EdnTag::new("number"), None).unwrap_or(2) as i32;
  let v_str = layout.resolve_variant_index(&EdnTag::new("string"), None).unwrap_or(3) as i32;
  let v_sym = layout.resolve_variant_index(&EdnTag::new("symbol"), None).unwrap_or(4) as i32;
  let v_tag = layout.resolve_variant_index(&EdnTag::new("tag"), None).unwrap_or(5) as i32;
  let v_list = layout.resolve_variant_index(&EdnTag::new("list"), None).unwrap_or(6) as i32;
  let v_set = layout.resolve_variant_index(&EdnTag::new("set"), None).unwrap_or(7) as i32;

  // Param 0: a, Param 1: b; Locals: 2=tag, 3=pa, 4=pb, 5=len, 6=i, 7=j, 8=ka, 9=found
  let mut f = Function::new([(8, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalTee(2));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::I32Ne);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(v_nil));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(v_bool));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(v_num));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::F64Load(mem_f64(16)));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::F64Load(mem_f64(16)));
  f.instruction(&Instruction::F64Eq);
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  for sv in [v_str, v_sym, v_tag] {
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(sv));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_i32(16)));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Load(mem_i32(16)));
    f.instruction(&Instruction::Call(io + FN_STR_EQ_BORROW));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);
  }

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(v_list));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_i32(16)));
    f.instruction(&Instruction::LocalTee(3));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::LocalTee(5));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Load(mem_i32(16)));
    f.instruction(&Instruction::LocalTee(4));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::I32Ne);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(6));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(3));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(16)));

      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(3));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(16)));

      f.instruction(&Instruction::Call(fn_self));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(6));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(v_set));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_i32(16)));
    f.instruction(&Instruction::LocalTee(3));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::LocalTee(5));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Load(mem_i32(16)));
    f.instruction(&Instruction::LocalTee(4));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::I32Ne);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(6));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(3));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(16)));
      f.instruction(&Instruction::LocalSet(8));

      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::LocalSet(9));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::LocalSet(7));
      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));

        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(3));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(16)));
        f.instruction(&Instruction::Call(fn_self));
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::LocalSet(9));
        f.instruction(&Instruction::Br(2));
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(7));
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(9));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(6));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // :map Map<EdnValue, EdnValue>
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::LocalTee(3));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalTee(5));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::LocalTee(4));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::I32Ne);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(6));
  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load(mem_i32(16)));
    f.instruction(&Instruction::LocalSet(8));

    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(9));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(7));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(4));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(16)));
      f.instruction(&Instruction::Call(fn_self));
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(24)));

        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(24)));

        f.instruction(&Instruction::Call(fn_self));
        f.instruction(&Instruction::LocalSet(9));
        f.instruction(&Instruction::Br(2));
      }
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(7));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(6));
    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::End);
  Ok(f)
}

// ---------------------------------------------------------------------------
// JSON Stringify & Pretty Formatters
// ---------------------------------------------------------------------------

fn emit_push_rodata_lit(f: &mut Function, registry: &TypeRegistry, fn_sb_push_bytes: u32, sb_local: u32, lit: &[u8]) {
  let (addr, len) = registry.lookup_string(lit);
  f.instruction(&Instruction::LocalGet(sb_local));
  f.instruction(&Instruction::I32Const(addr));
  f.instruction(&Instruction::I32Const(len));
  f.instruction(&Instruction::Call(fn_sb_push_bytes));
}

/// Compare two Perceus `DESC_STRING` pointers lexicographically by UTF-8 bytes: returns `1` if `a < b`, else `0`.
#[allow(clippy::too_many_arguments)]
fn emit_str_lt_inline(f: &mut Function, a_ptr: u32, b_ptr: u32, len_a: u32, len_b: u32, min_len: u32, idx: u32, res: u32) {
  f.instruction(&Instruction::LocalGet(a_ptr));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalTee(len_a));
  f.instruction(&Instruction::LocalGet(b_ptr));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalTee(len_b));
  f.instruction(&Instruction::LocalGet(len_a));
  f.instruction(&Instruction::LocalGet(len_b));
  f.instruction(&Instruction::I32LtU);
  f.instruction(&Instruction::Select);
  f.instruction(&Instruction::LocalSet(min_len));

  f.instruction(&Instruction::I32Const(-1));
  f.instruction(&Instruction::LocalSet(res));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(idx));

  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(idx));
    f.instruction(&Instruction::LocalGet(min_len));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(a_ptr));
    f.instruction(&Instruction::LocalGet(idx));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem_u8(12)));

    f.instruction(&Instruction::LocalGet(b_ptr));
    f.instruction(&Instruction::LocalGet(idx));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem_u8(12)));
    f.instruction(&Instruction::I32Ne);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(a_ptr));
      f.instruction(&Instruction::LocalGet(idx));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load8U(mem_u8(12)));
      f.instruction(&Instruction::LocalGet(b_ptr));
      f.instruction(&Instruction::LocalGet(idx));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load8U(mem_u8(12)));
      f.instruction(&Instruction::I32LtU);
      f.instruction(&Instruction::LocalSet(res));
      f.instruction(&Instruction::Br(2));
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(idx));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(idx));
    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(res));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32LtS);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(len_a));
    f.instruction(&Instruction::LocalGet(len_b));
    f.instruction(&Instruction::I32LtU);
    f.instruction(&Instruction::LocalSet(res));
  }
  f.instruction(&Instruction::End);
}

/// `$json_fmt_jv(sb: i32, jv_ptr: i32, pretty: i32, depth: i32)`
fn build_fn_json_fmt_jv(plan: &CodecModulePlan, env: &CompileEnv<'_>) -> Result<Function, PerceusCodegenError> {
  let io = env.import_offset;
  let jv_ty = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/JsonValue"), Arc::new(Vec::new()));
  let layout = env
    .registry
    .lookup_enum_spec(None, &jv_ty, None)
    .ok_or_else(|| PerceusCodegenError::new("$json_fmt_jv", "missing JsonValue layout"))?;
  let v_null = layout.resolve_variant_index(&EdnTag::new("null"), None).unwrap_or(0) as i32;
  let v_bool = layout.resolve_variant_index(&EdnTag::new("bool"), None).unwrap_or(1) as i32;
  let v_num = layout.resolve_variant_index(&EdnTag::new("number"), None).unwrap_or(2) as i32;
  let v_str = layout.resolve_variant_index(&EdnTag::new("string"), None).unwrap_or(3) as i32;
  let v_arr = layout.resolve_variant_index(&EdnTag::new("array"), None).unwrap_or(4) as i32;

  // Params: 0=sb, 1=jv, 2=pretty, 3=depth
  // Locals: 4=tag, 5=p, 6=len, 7=i, 8=j, 9=idx_buf, 10=alloc_sz, 11=ka, 12=kb, 13=la, 14=lb, 15=ml, 16=ci, 17=lt, 18=tmp_idx
  let mut f = Function::new([(15, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalSet(4));

  // :null
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(v_null));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"null");
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  // :bool
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(v_bool));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Load(mem_i32(16)));
    f.instruction(&Instruction::If(BlockType::Empty));
    emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"true");
    f.instruction(&Instruction::Else);
    emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"false");
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // :number
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(v_num));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::F64Load(mem_f64(16)));
    f.instruction(&Instruction::Call(plan.fn_sb_push_json_f64));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // :string
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(v_str));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Load(mem_i32(16)));
    f.instruction(&Instruction::LocalSet(5));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(12));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::Call(plan.fn_sb_push_json_str));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // :array
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(v_arr));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Load(mem_i32(16)));
    f.instruction(&Instruction::LocalTee(5));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::LocalSet(6));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(b'[' as i32));
    f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::LocalSet(7));
      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));

        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32GtU);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b',' as i32));
        f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b'\n' as i32));
        f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::Call(plan.fn_sb_push_indent));
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(3));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(16)));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::Call(plan.fn_json_fmt_jv));

        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(7));
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b'\n' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::Call(plan.fn_sb_push_indent));
      f.instruction(&Instruction::End);
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(b']' as i32));
    f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // :object Map<String, JsonValue> — sort indices lexicographically by key for deterministic output!
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::LocalTee(5));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalSet(6));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(b'{' as i32));
  f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32GtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    // Allocate temporary index array: aligned = ((8 + len * 4) + 7) & !7, min 16
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Const(15));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Const(-8));
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::LocalTee(10));
    f.instruction(&Instruction::I32Const(MIN_ALLOC_BYTES));
    f.instruction(&Instruction::LocalGet(10));
    f.instruction(&Instruction::I32Const(MIN_ALLOC_BYTES));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::Select);
    f.instruction(&Instruction::LocalTee(10));
    f.instruction(&Instruction::Call(io + FN_ALLOC));
    f.instruction(&Instruction::LocalSet(9));
    emit_store_str_header(&mut f, 9, 10, 6);

    // Initialize idx_buf[i] = i at offset `8 + i * 4`
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(7));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(9));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Store(mem_i32(8)));

      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(7));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    // Insertion/selection sort indices by key string
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(7));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(8));
      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));

        // ka = map[idx_buf[i]].key, kb = map[idx_buf[j]].key
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(16)));
        f.instruction(&Instruction::LocalSet(11));

        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(16)));
        f.instruction(&Instruction::LocalSet(12));

        // if kb < ka: swap idx_buf[i], idx_buf[j]
        emit_str_lt_inline(&mut f, 12, 11, 13, 14, 15, 16, 17);
        f.instruction(&Instruction::LocalGet(17));
        f.instruction(&Instruction::If(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(2));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::I32Load(mem_i32(8)));
          f.instruction(&Instruction::LocalSet(18));

          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(2));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::LocalGet(8));
          f.instruction(&Instruction::I32Const(2));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::I32Load(mem_i32(8)));
          f.instruction(&Instruction::I32Store(mem_i32(8)));

          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::LocalGet(8));
          f.instruction(&Instruction::I32Const(2));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalGet(18));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
        }
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(8));
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(7));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    // Emit sorted object entries
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(7));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32GtU);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b',' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b'\n' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::Call(plan.fn_sb_push_indent));
      f.instruction(&Instruction::End);

      // entry_idx = idx_buf[i]
      f.instruction(&Instruction::LocalGet(9));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(18));

      // key
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::LocalGet(18));
      f.instruction(&Instruction::I32Const(4));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(16)));
      f.instruction(&Instruction::LocalSet(11));

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Const(12));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::Call(plan.fn_sb_push_json_str));

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b':' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b' ' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      f.instruction(&Instruction::End);

      // val
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::LocalGet(18));
      f.instruction(&Instruction::I32Const(4));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(24)));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::Call(plan.fn_json_fmt_jv));

      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(7));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    // Free temporary index buffer!
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::Call(io + FN_FREE));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(b'\n' as i32));
    f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::Call(plan.fn_sb_push_indent));
    f.instruction(&Instruction::End);
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(b'}' as i32));
  f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
  f.instruction(&Instruction::End);
  Ok(f)
}

/// `$json_fmt_ev(sb: i32, ev_ptr: i32, pretty: i32, depth: i32)`
fn build_fn_json_fmt_ev(plan: &CodecModulePlan, env: &CompileEnv<'_>) -> Result<Function, PerceusCodegenError> {
  let io = env.import_offset;
  let ev_ty = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/EdnValue"), Arc::new(Vec::new()));
  let layout = env
    .registry
    .lookup_enum_spec(None, &ev_ty, None)
    .ok_or_else(|| PerceusCodegenError::new("$json_fmt_ev", "missing EdnValue layout"))?;
  let v_nil = layout.resolve_variant_index(&EdnTag::new("nil"), None).unwrap_or(0) as i32;
  let v_bool = layout.resolve_variant_index(&EdnTag::new("bool"), None).unwrap_or(1) as i32;
  let v_num = layout.resolve_variant_index(&EdnTag::new("number"), None).unwrap_or(2) as i32;
  let v_str = layout.resolve_variant_index(&EdnTag::new("string"), None).unwrap_or(3) as i32;
  let v_sym = layout.resolve_variant_index(&EdnTag::new("symbol"), None).unwrap_or(4) as i32;
  let v_tag = layout.resolve_variant_index(&EdnTag::new("tag"), None).unwrap_or(5) as i32;
  let v_list = layout.resolve_variant_index(&EdnTag::new("list"), None).unwrap_or(6) as i32;
  let v_set = layout.resolve_variant_index(&EdnTag::new("set"), None).unwrap_or(7) as i32;

  // Params: 0=sb, 1=ev, 2=pretty, 3=depth
  // Locals: 4=tag, 5=p, 6=len, 7=i, 8=j, 9=idx_buf, 10=alloc_sz, 11=ka, 12=kb, 13=la, 14=lb, 15=ml, 16=ci, 17=lt, 18=tmp_idx
  let mut f = Function::new([(15, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalSet(4));

  // :nil
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(v_nil));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"null");
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  // :bool
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(v_bool));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Load(mem_i32(16)));
    f.instruction(&Instruction::If(BlockType::Empty));
    emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"true");
    f.instruction(&Instruction::Else);
    emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"false");
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // :number
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(v_num));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::F64Load(mem_f64(16)));
    f.instruction(&Instruction::Call(plan.fn_sb_push_json_f64));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // :string | :symbol | :tag
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(v_str));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(v_sym));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::I32Or);
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(v_tag));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::I32Or);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Load(mem_i32(16)));
    f.instruction(&Instruction::LocalSet(5));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(12));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::Call(plan.fn_sb_push_json_str));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // :list | :set
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(v_list));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(v_set));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::I32Or);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Load(mem_i32(16)));
    f.instruction(&Instruction::LocalTee(5));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::LocalSet(6));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(b'[' as i32));
    f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::LocalSet(7));
      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));

        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32GtU);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b',' as i32));
        f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b'\n' as i32));
        f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::Call(plan.fn_sb_push_indent));
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(3));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(16)));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::Call(plan.fn_json_fmt_ev));

        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(7));
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b'\n' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::Call(plan.fn_sb_push_indent));
      f.instruction(&Instruction::End);
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(b']' as i32));
    f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // :map Map<EdnValue, EdnValue> — sort indices lexicographically by unwrapped key string bytes.
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::LocalTee(5));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalSet(6));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(b'{' as i32));
  f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32GtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Const(15));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Const(-8));
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::LocalTee(10));
    f.instruction(&Instruction::I32Const(MIN_ALLOC_BYTES));
    f.instruction(&Instruction::LocalGet(10));
    f.instruction(&Instruction::I32Const(MIN_ALLOC_BYTES));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::Select);
    f.instruction(&Instruction::LocalTee(10));
    f.instruction(&Instruction::Call(io + FN_ALLOC));
    f.instruction(&Instruction::LocalTee(9));
    f.instruction(&Instruction::LocalGet(10));
    f.instruction(&Instruction::I32Const(LARGE_BLOCK_SIZE_TAG));
    f.instruction(&Instruction::LocalGet(10));
    f.instruction(&Instruction::I32Const(FREE_LIST_MAX_BYTES));
    f.instruction(&Instruction::I32LtU);
    f.instruction(&Instruction::Select);
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Const(DESC_BUFFER));
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::I32Store(mem_i32(4)));

    // Initialize index table 0..len
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(7));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::BrIf(1));
      f.instruction(&Instruction::LocalGet(9));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(7));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    let unwrap_ev_key_str = |f: &mut Function, ev_loc: u32, str_out: u32, tag_scratch: u32| {
      f.instruction(&Instruction::LocalGet(ev_loc));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalTee(tag_scratch));
      f.instruction(&Instruction::I32Const(v_str));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::LocalGet(tag_scratch));
      f.instruction(&Instruction::I32Const(v_tag));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::I32Or);
      f.instruction(&Instruction::LocalGet(tag_scratch));
      f.instruction(&Instruction::I32Const(v_sym));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::I32Or);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(ev_loc));
      f.instruction(&Instruction::I32Load(mem_i32(16)));
      f.instruction(&Instruction::LocalSet(str_out));
      f.instruction(&Instruction::Else);
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::LocalSet(str_out));
      f.instruction(&Instruction::End);
    };

    // Insertion sort indices by key bytes
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::LocalSet(7));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(9));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(18));

      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::LocalSet(8));
      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::BrIf(1));

        // ka = unwrapped key string of tmp_idx (18)
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::LocalGet(18));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(16)));
        f.instruction(&Instruction::LocalSet(11));
        unwrap_ev_key_str(&mut f, 11, 11, 13);

        // kb = unwrapped key string of idx[j - 1]
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Sub);
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(16)));
        f.instruction(&Instruction::LocalSet(12));
        unwrap_ev_key_str(&mut f, 12, 12, 13);

        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Ne);
        f.instruction(&Instruction::LocalGet(12));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Ne);
        f.instruction(&Instruction::I32And);
        f.instruction(&Instruction::If(BlockType::Empty));
        emit_str_lt_inline(&mut f, 11, 12, 13, 14, 15, 16, 17);
        f.instruction(&Instruction::Else);
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(17));
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(17));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::BrIf(1));

        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Sub);
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::I32Store(mem_i32(8)));

        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Sub);
        f.instruction(&Instruction::LocalSet(8));
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(9));
      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(18));
      f.instruction(&Instruction::I32Store(mem_i32(8)));

      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(7));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    // Emit sorted entries
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(7));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32GtU);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b',' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b'\n' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::Call(plan.fn_sb_push_indent));
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(9));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(18));

      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::LocalGet(18));
      f.instruction(&Instruction::I32Const(4));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(16)));
      f.instruction(&Instruction::LocalSet(11));
      unwrap_ev_key_str(&mut f, 11, 11, 13);

      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Const(12));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::Call(plan.fn_sb_push_json_str));
      f.instruction(&Instruction::Else);
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Store(mem_i32(SB_FAILED_OFFSET)));
      f.instruction(&Instruction::LocalGet(9));
      f.instruction(&Instruction::Call(io + FN_FREE));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b':' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b' ' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::LocalGet(18));
      f.instruction(&Instruction::I32Const(4));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(24)));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::Call(plan.fn_json_fmt_ev));

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(SB_FAILED_OFFSET)));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(9));
      f.instruction(&Instruction::Call(io + FN_FREE));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(7));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::Call(io + FN_FREE));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(b'\n' as i32));
    f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::Call(plan.fn_sb_push_indent));
    f.instruction(&Instruction::End);
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(b'}' as i32));
  f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
  f.instruction(&Instruction::End);
  Ok(f)
}

fn lookup_json_ser_fn(
  plan: &CodecModulePlan,
  registry: &TypeRegistry,
  ty: &CalcitTypeAnnotation,
  pretty: bool,
) -> Result<u32, PerceusCodegenError> {
  let norm = unwrap_schema_alias(ty).unwrap_or_else(|| Arc::new(ty.clone()));
  let fk = json_serializer_key(registry, norm.as_ref(), pretty)
    .ok_or_else(|| PerceusCodegenError::new("$json_ser", format!("missing key for `{norm:?}`")))?;
  plan
    .json_serializers
    .get(&fk)
    .map(|s| s.fn_idx)
    .ok_or_else(|| PerceusCodegenError::new("$json_ser", format!("missing serializer `{fk}`")))
}

fn build_fn_json_serializer(
  plan: &CodecModulePlan,
  spec: &JsonSerializeSpec,
  env: &CompileEnv<'_>,
  _type_sec: &mut TypeSection,
  _sig_cache: &mut HashMap<(Vec<ValType>, Vec<ValType>), u32>,
) -> Result<Function, PerceusCodegenError> {
  let ty = spec.ty.as_ref();
  let pretty = spec.pretty;
  // Params: 0=sb(i32), 1=val(vt), 2=depth(i32)
  // Extra locals: 3=i(i32), 4=len(i32), 5=tmp_i32(i32), 6=tmp_f64(f64)
  let mut f = Function::new([(3, ValType::I32), (1, ValType::F64)]);

  if json_empty_map(ty) {
    emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"{}");
    f.instruction(&Instruction::End);
    return Ok(f);
  }

  if is_nominal_named(ty, "JsonValue") {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(i32::from(pretty)));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::Call(plan.fn_json_fmt_jv));
    f.instruction(&Instruction::End);
    return Ok(f);
  }
  if is_nominal_named(ty, "EdnValue") {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(i32::from(pretty)));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::Call(plan.fn_json_fmt_ev));
    f.instruction(&Instruction::End);
    return Ok(f);
  }

  match ty {
    CalcitTypeAnnotation::Nil | CalcitTypeAnnotation::Unit => {
      emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"null");
    }
    CalcitTypeAnnotation::Bool => {
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::If(BlockType::Empty));
      emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"true");
      f.instruction(&Instruction::Else);
      emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"false");
      f.instruction(&Instruction::End);
    }
    CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_) => {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::Call(plan.fn_sb_push_json_f64));
    }
    CalcitTypeAnnotation::String => {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Const(12));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::Call(plan.fn_sb_push_json_str));
    }
    CalcitTypeAnnotation::Tag => {
      let mut open = 0usize;
      for (tname, &tid) in &env.registry.tag_ids {
        let (addr, len) = env.registry.lookup_string(tname.as_bytes());
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(tid));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Empty));
        open += 1;
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(addr));
        f.instruction(&Instruction::I32Const(len));
        f.instruction(&Instruction::Call(plan.fn_sb_push_json_str));
        f.instruction(&Instruction::Else);
      }
      emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"\"\"");
      for _ in 0..open {
        f.instruction(&Instruction::End);
      }
    }
    _ if extract_list_elem_type(ty).is_some() || extract_set_elem_type(ty).is_some() => {
      let elem_ty = extract_list_elem_type(ty).or_else(|| extract_set_elem_type(ty)).unwrap();
      let elem_vt = wasm_val_type(elem_ty.as_ref());
      let elem_fn = lookup_json_ser_fn(plan, env.registry, elem_ty.as_ref(), pretty)?;

      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(4));

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b'[' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32GtU);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(3));
        f.instruction(&Instruction::Block(BlockType::Empty));
        f.instruction(&Instruction::Loop(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(3));
          f.instruction(&Instruction::LocalGet(4));
          f.instruction(&Instruction::I32GeU);
          f.instruction(&Instruction::BrIf(1));

          f.instruction(&Instruction::LocalGet(3));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::I32GtU);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(b',' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          f.instruction(&Instruction::End);

          if pretty {
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Const(b'\n' as i32));
            f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::Call(plan.fn_sb_push_indent));
          }

          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::LocalGet(3));
          f.instruction(&Instruction::I32Const(3));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          match elem_vt {
            ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(16))),
            _ => f.instruction(&Instruction::I32Load(mem_i32(16))),
          };
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::Call(elem_fn));

          f.instruction(&Instruction::LocalGet(3));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalSet(3));
          f.instruction(&Instruction::Br(0));
        }
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);

        if pretty {
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(b'\n' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::Call(plan.fn_sb_push_indent));
        }
      }
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b']' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
    }
    CalcitTypeAnnotation::Tuple(slots) => {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b'[' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      for (i, slot_ty) in slots.iter().enumerate() {
        if i > 0 {
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(b',' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
        }
        if pretty {
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(b'\n' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::Call(plan.fn_sb_push_indent));
        }
        let s_fn = lookup_json_ser_fn(plan, env.registry, slot_ty.as_ref(), pretty)?;
        let s_vt = wasm_val_type(slot_ty.as_ref());
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(1));
        match s_vt {
          ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(16 + (i as u64) * 8))),
          _ => f.instruction(&Instruction::I32Load(mem_i32(16 + (i as u64) * 8))),
        };
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::Call(s_fn));
      }
      if pretty && !slots.is_empty() {
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b'\n' as i32));
        f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::Call(plan.fn_sb_push_indent));
      }
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b']' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
    }
    _ if extract_map_kv_types(ty).is_some() => {
      let (kt, vt) = extract_map_kv_types(ty).unwrap();
      let k_vt = wasm_val_type(kt.as_ref());
      let v_vt = wasm_val_type(vt.as_ref());
      let k_fn = lookup_json_ser_fn(plan, env.registry, kt.as_ref(), false)?;
      let v_fn = lookup_json_ser_fn(plan, env.registry, vt.as_ref(), pretty)?;

      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(4));

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b'{' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32GtU);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(3));
        f.instruction(&Instruction::Block(BlockType::Empty));
        f.instruction(&Instruction::Loop(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(3));
          f.instruction(&Instruction::LocalGet(4));
          f.instruction(&Instruction::I32GeU);
          f.instruction(&Instruction::BrIf(1));

          f.instruction(&Instruction::LocalGet(3));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::I32GtU);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(b',' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          f.instruction(&Instruction::End);

          if pretty {
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Const(b'\n' as i32));
            f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::Call(plan.fn_sb_push_indent));
          }

          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::LocalGet(3));
          f.instruction(&Instruction::I32Const(4));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          match k_vt {
            ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(16))),
            _ => f.instruction(&Instruction::I32Load(mem_i32(16))),
          };
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::Call(k_fn));

          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(b':' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          if pretty {
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Const(b' ' as i32));
            f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          }

          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::LocalGet(3));
          f.instruction(&Instruction::I32Const(4));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          match v_vt {
            ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(24))),
            _ => f.instruction(&Instruction::I32Load(mem_i32(24))),
          };
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::Call(v_fn));

          f.instruction(&Instruction::LocalGet(3));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalSet(3));
          f.instruction(&Instruction::Br(0));
        }
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);

        if pretty {
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(b'\n' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::Call(plan.fn_sb_push_indent));
        }
      }
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b'}' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
    }
    _ => {
      if let Some(tmpl) = env.registry.resolve_struct_template(None, ty) {
        let applied = extract_applied_type_args(ty);
        let mut bindings = HashMap::new();
        for (g, a) in tmpl.generics.iter().zip(applied.iter()) {
          bindings.insert(g.clone(), a.clone());
        }
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b'{' as i32));
        f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
        for (i, field) in tmpl.fields.iter().enumerate() {
          if i > 0 {
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Const(b',' as i32));
            f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          }
          if pretty {
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Const(b'\n' as i32));
            f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::Call(plan.fn_sb_push_indent));
          }
          let (k_addr, k_len) = env.registry.lookup_string(field.tag.ref_str().as_bytes());
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(k_addr));
          f.instruction(&Instruction::I32Const(k_len));
          f.instruction(&Instruction::Call(plan.fn_sb_push_json_str));
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(b':' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          if pretty {
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Const(b' ' as i32));
            f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          }

          let fty = if bindings.is_empty() {
            field.ty.clone()
          } else {
            field.ty.substitute_type_vars(&bindings)
          };
          let f_fn = lookup_json_ser_fn(plan, env.registry, fty.as_ref(), pretty)?;
          let f_vt = wasm_val_type(fty.as_ref());
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::LocalGet(1));
          match f_vt {
            ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(StructLayout::nominal_field_offset(i)))),
            _ => f.instruction(&Instruction::I32Load(mem_i32(StructLayout::nominal_field_offset(i)))),
          };
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::Call(f_fn));
        }
        if pretty && !tmpl.fields.is_empty() {
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(b'\n' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::Call(plan.fn_sb_push_indent));
        }
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b'}' as i32));
        f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      } else if let Some(tmpl) = env.registry.resolve_enum_template(None, ty) {
        let applied = extract_applied_type_args(ty);
        let mut bindings = HashMap::new();
        for (g, a) in tmpl.generics.iter().zip(applied.iter()) {
          bindings.insert(g.clone(), a.clone());
        }
        let is_opt = ty.is_option_type();
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(5));

        let mut open = 0usize;
        for (v_idx, v) in tmpl.variants.iter().enumerate() {
          f.instruction(&Instruction::LocalGet(5));
          f.instruction(&Instruction::I32Const(v_idx as i32));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::If(BlockType::Empty));
          open += 1;

          if is_opt && v.tag.ref_str() == "none" {
            emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"null");
          } else if is_opt && v.tag.ref_str() == "some" && v.payload_types.len() == 1 {
            let sub = if bindings.is_empty() {
              v.payload_types[0].clone()
            } else {
              v.payload_types[0].substitute_type_vars(&bindings)
            };
            let p_fn = lookup_json_ser_fn(plan, env.registry, sub.as_ref(), pretty)?;
            let p_vt = wasm_val_type(sub.as_ref());
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::LocalGet(1));
            match p_vt {
              ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(16))),
              _ => f.instruction(&Instruction::I32Load(mem_i32(16))),
            };
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::Call(p_fn));
          } else if v.payload_types.is_empty() {
            let (va, vl) = env.registry.lookup_string(v.tag.ref_str().as_bytes());
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Const(va));
            f.instruction(&Instruction::I32Const(vl));
            f.instruction(&Instruction::Call(plan.fn_sb_push_json_str));
          } else {
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Const(b'[' as i32));
            f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
            let (va, vl) = env.registry.lookup_string(v.tag.ref_str().as_bytes());
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Const(va));
            f.instruction(&Instruction::I32Const(vl));
            f.instruction(&Instruction::Call(plan.fn_sb_push_json_str));
            for (pi, pt) in v.payload_types.iter().enumerate() {
              f.instruction(&Instruction::LocalGet(0));
              f.instruction(&Instruction::I32Const(b',' as i32));
              f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
              let sub = if bindings.is_empty() {
                pt.clone()
              } else {
                pt.substitute_type_vars(&bindings)
              };
              let p_fn = lookup_json_ser_fn(plan, env.registry, sub.as_ref(), pretty)?;
              let p_vt = wasm_val_type(sub.as_ref());
              f.instruction(&Instruction::LocalGet(0));
              f.instruction(&Instruction::LocalGet(1));
              match p_vt {
                ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(EnumLayout::payload_offset(pi)))),
                _ => f.instruction(&Instruction::I32Load(mem_i32(EnumLayout::payload_offset(pi)))),
              };
              f.instruction(&Instruction::LocalGet(2));
              f.instruction(&Instruction::I32Const(1));
              f.instruction(&Instruction::I32Add);
              f.instruction(&Instruction::Call(p_fn));
            }
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Const(b']' as i32));
            f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          }
          f.instruction(&Instruction::Else);
        }
        f.instruction(&Instruction::Unreachable);
        for _ in 0..open {
          f.instruction(&Instruction::End);
        }
      } else {
        return Err(PerceusCodegenError::new(
          "$json_ser",
          format!("unsupported JSON serialization type `{ty:?}`"),
        ));
      }
    }
  }

  f.instruction(&Instruction::End);
  Ok(f)
}

// ---------------------------------------------------------------------------
// Cirru EDN Formatters
// ---------------------------------------------------------------------------

fn lookup_edn_fmt_fn(plan: &CodecModulePlan, registry: &TypeRegistry, ty: &CalcitTypeAnnotation) -> Result<u32, PerceusCodegenError> {
  let norm = unwrap_schema_alias(ty).unwrap_or_else(|| Arc::new(ty.clone()));
  let bk = registry
    .monomorphized_type_key(norm.as_ref(), 0)
    .ok_or_else(|| PerceusCodegenError::new("$edn_fmt", format!("missing key for `{norm:?}`")))?;
  let fk = format!("edn:{bk}");
  plan
    .edn_formatters
    .get(&fk)
    .map(|s| s.fn_idx)
    .ok_or_else(|| PerceusCodegenError::new("$edn_fmt", format!("missing formatter `{fk}`")))
}

/// `$edn_fmt_ev(sb: i32, ev_ptr: i32, nested: i32)`
fn build_fn_edn_fmt_ev(plan: &CodecModulePlan, env: &CompileEnv<'_>) -> Result<Function, PerceusCodegenError> {
  let ev_ty = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/EdnValue"), Arc::new(Vec::new()));
  let layout = env
    .registry
    .lookup_enum_spec(None, &ev_ty, None)
    .ok_or_else(|| PerceusCodegenError::new("$edn_fmt_ev", "missing EdnValue layout"))?;
  let v_nil = layout.resolve_variant_index(&EdnTag::new("nil"), None).unwrap_or(0) as i32;
  let v_bool = layout.resolve_variant_index(&EdnTag::new("bool"), None).unwrap_or(1) as i32;
  let v_num = layout.resolve_variant_index(&EdnTag::new("number"), None).unwrap_or(2) as i32;
  let v_str = layout.resolve_variant_index(&EdnTag::new("string"), None).unwrap_or(3) as i32;
  let v_sym = layout.resolve_variant_index(&EdnTag::new("symbol"), None).unwrap_or(4) as i32;
  let v_tag = layout.resolve_variant_index(&EdnTag::new("tag"), None).unwrap_or(5) as i32;
  let v_list = layout.resolve_variant_index(&EdnTag::new("list"), None).unwrap_or(6) as i32;
  let v_set = layout.resolve_variant_index(&EdnTag::new("set"), None).unwrap_or(7) as i32;

  // Params: 0=sb, 1=ev, 2=nested; Locals: 3=tag, 4=p, 5=len, 6=i
  let mut f = Function::new([(4, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalSet(3));

  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Const(v_nil));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"nil");
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Const(v_bool));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::If(BlockType::Empty));
  emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"true");
  f.instruction(&Instruction::Else);
  emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"false");
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Const(v_num));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::F64Load(mem_f64(16)));
    f.instruction(&Instruction::Call(plan.fn_sb_push_edn_f64));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  for (vt_idx, prefix) in [(v_str, b'|'), (v_sym, b'\''), (v_tag, b':')] {
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(vt_idx));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Load(mem_i32(16)));
      f.instruction(&Instruction::LocalSet(4));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Const(12));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::I32Const(prefix as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_cirru_token));
      f.instruction(&Instruction::Return);
    }
    f.instruction(&Instruction::End);
  }

  for (vt_idx, head) in [(v_list, b"[]".as_slice()), (v_set, b"#{}".as_slice())] {
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(vt_idx));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b'(' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      f.instruction(&Instruction::End);

      emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, head);

      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Load(mem_i32(16)));
      f.instruction(&Instruction::LocalTee(4));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(5));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::LocalSet(6));
      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b' ' as i32));
        f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Const(3));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(16)));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::Call(plan.fn_edn_fmt_ev));

        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(6));
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b')' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::Return);
    }
    f.instruction(&Instruction::End);
  }

  // :map
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(b'(' as i32));
  f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
  f.instruction(&Instruction::End);

  emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"{}");

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::LocalTee(4));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalSet(5));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(6));
  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(b' ' as i32));
    f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(b'(' as i32));
    f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load(mem_i32(16)));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::Call(plan.fn_edn_fmt_ev));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(b' ' as i32));
    f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load(mem_i32(24)));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::Call(plan.fn_edn_fmt_ev));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(b')' as i32));
    f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(6));
    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(b')' as i32));
  f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::End);
  Ok(f)
}

fn build_fn_edn_formatter(
  plan: &CodecModulePlan,
  spec: &EdnFormatSpec,
  env: &CompileEnv<'_>,
  _type_sec: &mut TypeSection,
  _sig_cache: &mut HashMap<(Vec<ValType>, Vec<ValType>), u32>,
) -> Result<Function, PerceusCodegenError> {
  let ty = spec.ty.as_ref();
  // Params: 0=sb(i32), 1=val(vt), 2=nested(i32)
  // Locals: 3=i, 4=len, 5=tmp/idx_buf, 6=j, 7=cur_idx, 8=prev_idx, 9=cmp_a, 10=cmp_b, 11=cmp_k, 12=cmp_min, 13=cmp_gt
  let extra_i32_locals = if extract_map_kv_types(ty).is_some() { 11 } else { 3 };
  let mut f = Function::new([(extra_i32_locals, ValType::I32)]);

  if is_nominal_named(ty, "EdnValue") {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::Call(plan.fn_edn_fmt_ev));
    f.instruction(&Instruction::End);
    return Ok(f);
  }

  match ty {
    CalcitTypeAnnotation::Never => {
      f.instruction(&Instruction::Unreachable);
    }
    CalcitTypeAnnotation::Nullable(inner, _) => {
      let opt_ty = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![inner.clone()]));
      let layout = env
        .registry
        .lookup_enum_spec(None, &opt_ty, None)
        .ok_or_else(|| PerceusCodegenError::new("$edn_fmt", format!("missing Option layout for Nullable({inner:?})")))?;
      let none_idx = layout.resolve_variant_index(&EdnTag::new("none"), None).unwrap_or(0) as i32;
      let inner_vt = wasm_val_type(inner.as_ref());
      let inner_fn = lookup_edn_fmt_fn(plan, env.registry, inner.as_ref())?;
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::I32Const(none_idx));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::If(BlockType::Empty));
      emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"nil");
      f.instruction(&Instruction::Else);
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(1));
      match inner_vt {
        ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(16))),
        _ => f.instruction(&Instruction::I32Load(mem_i32(16))),
      };
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::Call(inner_fn));
      f.instruction(&Instruction::End);
    }
    CalcitTypeAnnotation::Nil
    | CalcitTypeAnnotation::EnumDef(_)
    | CalcitTypeAnnotation::StructDef(_)
    | CalcitTypeAnnotation::Custom(_) => {
      emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"nil");
    }
    CalcitTypeAnnotation::Unit => {
      emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"&unit");
    }
    CalcitTypeAnnotation::Bool => {
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::If(BlockType::Empty));
      emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"true");
      f.instruction(&Instruction::Else);
      emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"false");
      f.instruction(&Instruction::End);
    }
    CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_) => {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::Call(plan.fn_sb_push_edn_f64));
    }
    CalcitTypeAnnotation::String => {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Const(12));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::I32Const(b'|' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_cirru_token));
    }
    CalcitTypeAnnotation::Tag => {
      let mut open = 0usize;
      for (tname, &tid) in &env.registry.tag_ids {
        let rendered = format!(":{tname}");
        let (addr, len) = env.registry.lookup_string(rendered.as_bytes());
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(tid));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Empty));
        open += 1;
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(addr));
        f.instruction(&Instruction::I32Const(len));
        f.instruction(&Instruction::Call(plan.fn_sb_push_bytes));
        f.instruction(&Instruction::Else);
      }
      emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b":");
      for _ in 0..open {
        f.instruction(&Instruction::End);
      }
    }
    _ if extract_list_elem_type(ty).is_some() || extract_set_elem_type(ty).is_some() => {
      let is_set = extract_set_elem_type(ty).is_some();
      let elem_ty = extract_list_elem_type(ty).or_else(|| extract_set_elem_type(ty)).unwrap();
      let elem_vt = wasm_val_type(elem_ty.as_ref());
      let elem_fn = lookup_edn_fmt_fn(plan, env.registry, elem_ty.as_ref())?;

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b'(' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      f.instruction(&Instruction::End);

      emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, if is_set { b"#{}" } else { b"[]" });

      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(4));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::LocalSet(3));
      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b' ' as i32));
        f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Const(3));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        match elem_vt {
          ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(16))),
          _ => f.instruction(&Instruction::I32Load(mem_i32(16))),
        };
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::Call(elem_fn));

        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(3));
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b')' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      f.instruction(&Instruction::End);
    }
    CalcitTypeAnnotation::Tuple(slots) => {
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b'(' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      f.instruction(&Instruction::End);

      emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"[]");
      for (i, slot_ty) in slots.iter().enumerate() {
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b' ' as i32));
        f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
        let s_fn = lookup_edn_fmt_fn(plan, env.registry, slot_ty.as_ref())?;
        let s_vt = wasm_val_type(slot_ty.as_ref());
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(1));
        match s_vt {
          ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(16 + (i as u64) * 8))),
          _ => f.instruction(&Instruction::I32Load(mem_i32(16 + (i as u64) * 8))),
        };
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::Call(s_fn));
      }

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b')' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      f.instruction(&Instruction::End);
    }
    _ if extract_map_kv_types(ty).is_some() => {
      let (kt, vt) = extract_map_kv_types(ty).unwrap();
      let k_vt = wasm_val_type(kt.as_ref());
      let v_vt = wasm_val_type(vt.as_ref());
      let k_fn = lookup_edn_fmt_fn(plan, env.registry, kt.as_ref())?;
      let v_fn = lookup_edn_fmt_fn(plan, env.registry, vt.as_ref())?;

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b'(' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      f.instruction(&Instruction::End);

      emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"{}");

      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(4));

      // Sort entry indices deterministically by key so Cirru EDN map output matches native ordering.
      let sortable_key = matches!(
        kt.as_ref(),
        CalcitTypeAnnotation::String
          | CalcitTypeAnnotation::Tag
          | CalcitTypeAnnotation::Number
          | CalcitTypeAnnotation::Numeric(_)
          | CalcitTypeAnnotation::Bool
      );
      let io = env.import_offset;
      let emit_map_entry = |f: &mut Function, idx_local: u32| {
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b' ' as i32));
        f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b'(' as i32));
        f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(idx_local));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        match k_vt {
          ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(16))),
          _ => f.instruction(&Instruction::I32Load(mem_i32(16))),
        };
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::Call(k_fn));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b' ' as i32));
        f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(idx_local));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        match v_vt {
          ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(24))),
          _ => f.instruction(&Instruction::I32Load(mem_i32(24))),
        };
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::Call(v_fn));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b')' as i32));
        f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      };

      if sortable_key {
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32GtU);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
          // alloc_size = ((8 + len * 4) + 7) & !7
          f.instruction(&Instruction::LocalGet(4));
          f.instruction(&Instruction::I32Const(2));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Const(15));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::I32Const(-8));
          f.instruction(&Instruction::I32And);
          f.instruction(&Instruction::LocalTee(11)); // alloc_size
          f.instruction(&Instruction::Call(io + FN_ALLOC));
          f.instruction(&Instruction::LocalTee(5)); // idx_buf
          f.instruction(&Instruction::LocalGet(11));
          f.instruction(&Instruction::I32Const(16));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Store(mem_i32(4)));

          // Fill idx_buf[i] = i
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::LocalSet(3));
          f.instruction(&Instruction::Block(BlockType::Empty));
          f.instruction(&Instruction::Loop(BlockType::Empty));
          {
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::LocalGet(4));
            f.instruction(&Instruction::I32GeU);
            f.instruction(&Instruction::BrIf(1));

            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::I32Const(2));
            f.instruction(&Instruction::I32Shl);
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::I32Store(mem_i32(8)));

            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(3));
            f.instruction(&Instruction::Br(0));
          }
          f.instruction(&Instruction::End);
          f.instruction(&Instruction::End);

          // Insertion sort idx_buf[0..len] by key
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::LocalSet(3));
          f.instruction(&Instruction::Block(BlockType::Empty));
          f.instruction(&Instruction::Loop(BlockType::Empty));
          {
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::LocalGet(4));
            f.instruction(&Instruction::I32GeU);
            f.instruction(&Instruction::BrIf(1));

            // cur_idx = idx_buf[i]
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::I32Const(2));
            f.instruction(&Instruction::I32Shl);
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::LocalSet(7));

            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::LocalSet(6)); // j = i

            f.instruction(&Instruction::Block(BlockType::Empty));
            f.instruction(&Instruction::Loop(BlockType::Empty));
            {
              f.instruction(&Instruction::LocalGet(6));
              f.instruction(&Instruction::I32Eqz);
              f.instruction(&Instruction::BrIf(1));

              // prev_idx = idx_buf[j - 1]
              f.instruction(&Instruction::LocalGet(5));
              f.instruction(&Instruction::LocalGet(6));
              f.instruction(&Instruction::I32Const(1));
              f.instruction(&Instruction::I32Sub);
              f.instruction(&Instruction::I32Const(2));
              f.instruction(&Instruction::I32Shl);
              f.instruction(&Instruction::I32Add);
              f.instruction(&Instruction::I32Load(mem_i32(8)));
              f.instruction(&Instruction::LocalSet(8));

              // Compute local 13 (cmp_gt): 1 if key(prev_idx) > key(cur_idx), else 0
              match kt.as_ref() {
                CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_) => {
                  f.instruction(&Instruction::LocalGet(1));
                  f.instruction(&Instruction::LocalGet(8));
                  f.instruction(&Instruction::I32Const(4));
                  f.instruction(&Instruction::I32Shl);
                  f.instruction(&Instruction::I32Add);
                  f.instruction(&Instruction::F64Load(mem_f64(16)));
                  f.instruction(&Instruction::LocalGet(1));
                  f.instruction(&Instruction::LocalGet(7));
                  f.instruction(&Instruction::I32Const(4));
                  f.instruction(&Instruction::I32Shl);
                  f.instruction(&Instruction::I32Add);
                  f.instruction(&Instruction::F64Load(mem_f64(16)));
                  f.instruction(&Instruction::F64Gt);
                  f.instruction(&Instruction::LocalSet(13));
                }
                CalcitTypeAnnotation::Bool => {
                  f.instruction(&Instruction::LocalGet(1));
                  f.instruction(&Instruction::LocalGet(8));
                  f.instruction(&Instruction::I32Const(4));
                  f.instruction(&Instruction::I32Shl);
                  f.instruction(&Instruction::I32Add);
                  f.instruction(&Instruction::I32Load(mem_i32(16)));
                  f.instruction(&Instruction::LocalGet(1));
                  f.instruction(&Instruction::LocalGet(7));
                  f.instruction(&Instruction::I32Const(4));
                  f.instruction(&Instruction::I32Shl);
                  f.instruction(&Instruction::I32Add);
                  f.instruction(&Instruction::I32Load(mem_i32(16)));
                  f.instruction(&Instruction::I32GtU);
                  f.instruction(&Instruction::LocalSet(13));
                }
                CalcitTypeAnnotation::Tag => {
                  f.instruction(&Instruction::LocalGet(1));
                  f.instruction(&Instruction::LocalGet(8));
                  f.instruction(&Instruction::I32Const(4));
                  f.instruction(&Instruction::I32Shl);
                  f.instruction(&Instruction::I32Add);
                  f.instruction(&Instruction::I32Load(mem_i32(16)));
                  f.instruction(&Instruction::LocalSet(9)); // tid_a

                  f.instruction(&Instruction::LocalGet(1));
                  f.instruction(&Instruction::LocalGet(7));
                  f.instruction(&Instruction::I32Const(4));
                  f.instruction(&Instruction::I32Shl);
                  f.instruction(&Instruction::I32Add);
                  f.instruction(&Instruction::I32Load(mem_i32(16)));
                  f.instruction(&Instruction::LocalSet(10)); // tid_b

                  // Map tag_id -> alphabetical rank using BTreeMap iteration order
                  f.instruction(&Instruction::I32Const(i32::MAX));
                  f.instruction(&Instruction::LocalSet(11)); // rank_a
                  f.instruction(&Instruction::I32Const(i32::MAX));
                  f.instruction(&Instruction::LocalSet(12)); // rank_b
                  for (rank, &tid) in env.registry.tag_ids.values().enumerate() {
                    f.instruction(&Instruction::I32Const(rank as i32));
                    f.instruction(&Instruction::LocalGet(11));
                    f.instruction(&Instruction::LocalGet(9));
                    f.instruction(&Instruction::I32Const(tid));
                    f.instruction(&Instruction::I32Eq);
                    f.instruction(&Instruction::Select);
                    f.instruction(&Instruction::LocalSet(11));

                    f.instruction(&Instruction::I32Const(rank as i32));
                    f.instruction(&Instruction::LocalGet(12));
                    f.instruction(&Instruction::LocalGet(10));
                    f.instruction(&Instruction::I32Const(tid));
                    f.instruction(&Instruction::I32Eq);
                    f.instruction(&Instruction::Select);
                    f.instruction(&Instruction::LocalSet(12));
                  }
                  f.instruction(&Instruction::LocalGet(11));
                  f.instruction(&Instruction::LocalGet(12));
                  f.instruction(&Instruction::I32GtS);
                  f.instruction(&Instruction::LocalSet(13));
                }
                CalcitTypeAnnotation::String => {
                  f.instruction(&Instruction::LocalGet(1));
                  f.instruction(&Instruction::LocalGet(8));
                  f.instruction(&Instruction::I32Const(4));
                  f.instruction(&Instruction::I32Shl);
                  f.instruction(&Instruction::I32Add);
                  f.instruction(&Instruction::I32Load(mem_i32(16)));
                  f.instruction(&Instruction::LocalSet(9)); // str_a

                  f.instruction(&Instruction::LocalGet(1));
                  f.instruction(&Instruction::LocalGet(7));
                  f.instruction(&Instruction::I32Const(4));
                  f.instruction(&Instruction::I32Shl);
                  f.instruction(&Instruction::I32Add);
                  f.instruction(&Instruction::I32Load(mem_i32(16)));
                  f.instruction(&Instruction::LocalSet(10)); // str_b

                  // cmp_min = min(len_a, len_b)
                  f.instruction(&Instruction::LocalGet(9));
                  f.instruction(&Instruction::I32Load(mem_i32(8)));
                  f.instruction(&Instruction::LocalGet(10));
                  f.instruction(&Instruction::I32Load(mem_i32(8)));
                  f.instruction(&Instruction::LocalGet(9));
                  f.instruction(&Instruction::I32Load(mem_i32(8)));
                  f.instruction(&Instruction::LocalGet(10));
                  f.instruction(&Instruction::I32Load(mem_i32(8)));
                  f.instruction(&Instruction::I32LtU);
                  f.instruction(&Instruction::Select);
                  f.instruction(&Instruction::LocalSet(12));

                  // Default if prefix equal: len_a > len_b
                  f.instruction(&Instruction::LocalGet(9));
                  f.instruction(&Instruction::I32Load(mem_i32(8)));
                  f.instruction(&Instruction::LocalGet(10));
                  f.instruction(&Instruction::I32Load(mem_i32(8)));
                  f.instruction(&Instruction::I32GtU);
                  f.instruction(&Instruction::LocalSet(13));

                  f.instruction(&Instruction::I32Const(0));
                  f.instruction(&Instruction::LocalSet(11)); // cmp_k = 0
                  f.instruction(&Instruction::Block(BlockType::Empty));
                  f.instruction(&Instruction::Loop(BlockType::Empty));
                  {
                    f.instruction(&Instruction::LocalGet(11));
                    f.instruction(&Instruction::LocalGet(12));
                    f.instruction(&Instruction::I32GeU);
                    f.instruction(&Instruction::BrIf(1));

                    f.instruction(&Instruction::LocalGet(9));
                    f.instruction(&Instruction::LocalGet(11));
                    f.instruction(&Instruction::I32Add);
                    f.instruction(&Instruction::I32Load8U(mem_u8(12)));
                    f.instruction(&Instruction::LocalGet(10));
                    f.instruction(&Instruction::LocalGet(11));
                    f.instruction(&Instruction::I32Add);
                    f.instruction(&Instruction::I32Load8U(mem_u8(12)));
                    f.instruction(&Instruction::I32Ne);
                    f.instruction(&Instruction::If(BlockType::Empty));
                    {
                      f.instruction(&Instruction::LocalGet(9));
                      f.instruction(&Instruction::LocalGet(11));
                      f.instruction(&Instruction::I32Add);
                      f.instruction(&Instruction::I32Load8U(mem_u8(12)));
                      f.instruction(&Instruction::LocalGet(10));
                      f.instruction(&Instruction::LocalGet(11));
                      f.instruction(&Instruction::I32Add);
                      f.instruction(&Instruction::I32Load8U(mem_u8(12)));
                      f.instruction(&Instruction::I32GtU);
                      f.instruction(&Instruction::LocalSet(13));
                      f.instruction(&Instruction::Br(2));
                    }
                    f.instruction(&Instruction::End);

                    f.instruction(&Instruction::LocalGet(11));
                    f.instruction(&Instruction::I32Const(1));
                    f.instruction(&Instruction::I32Add);
                    f.instruction(&Instruction::LocalSet(11));
                    f.instruction(&Instruction::Br(0));
                  }
                  f.instruction(&Instruction::End);
                  f.instruction(&Instruction::End);
                }
                _ => {
                  f.instruction(&Instruction::I32Const(0));
                  f.instruction(&Instruction::LocalSet(13));
                }
              }

              f.instruction(&Instruction::LocalGet(13));
              f.instruction(&Instruction::I32Eqz);
              f.instruction(&Instruction::BrIf(1));

              // idx_buf[j] = prev_idx
              f.instruction(&Instruction::LocalGet(5));
              f.instruction(&Instruction::LocalGet(6));
              f.instruction(&Instruction::I32Const(2));
              f.instruction(&Instruction::I32Shl);
              f.instruction(&Instruction::I32Add);
              f.instruction(&Instruction::LocalGet(8));
              f.instruction(&Instruction::I32Store(mem_i32(8)));

              f.instruction(&Instruction::LocalGet(6));
              f.instruction(&Instruction::I32Const(1));
              f.instruction(&Instruction::I32Sub);
              f.instruction(&Instruction::LocalSet(6));
              f.instruction(&Instruction::Br(0));
            }
            f.instruction(&Instruction::End);
            f.instruction(&Instruction::End);

            // idx_buf[j] = cur_idx
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::I32Const(2));
            f.instruction(&Instruction::I32Shl);
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalGet(7));
            f.instruction(&Instruction::I32Store(mem_i32(8)));

            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(3));
            f.instruction(&Instruction::Br(0));
          }
          f.instruction(&Instruction::End);
          f.instruction(&Instruction::End);

          // Emit entries in sorted order
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::LocalSet(3));
          f.instruction(&Instruction::Block(BlockType::Empty));
          f.instruction(&Instruction::Loop(BlockType::Empty));
          {
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::LocalGet(4));
            f.instruction(&Instruction::I32GeU);
            f.instruction(&Instruction::BrIf(1));

            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::I32Const(2));
            f.instruction(&Instruction::I32Shl);
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::LocalSet(7));
            emit_map_entry(&mut f, 7);

            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(3));
            f.instruction(&Instruction::Br(0));
          }
          f.instruction(&Instruction::End);
          f.instruction(&Instruction::End);

          // Free temporary index array
          f.instruction(&Instruction::LocalGet(5));
          f.instruction(&Instruction::Call(io + FN_FREE));
        }
        f.instruction(&Instruction::Else);
        {
          // len <= 1: emit 0 or 1 entry directly without allocating
          f.instruction(&Instruction::LocalGet(4));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::LocalSet(3));
          emit_map_entry(&mut f, 3);
          f.instruction(&Instruction::End);
        }
        f.instruction(&Instruction::End);
      } else {
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(3));
        f.instruction(&Instruction::Block(BlockType::Empty));
        f.instruction(&Instruction::Loop(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(3));
          f.instruction(&Instruction::LocalGet(4));
          f.instruction(&Instruction::I32GeU);
          f.instruction(&Instruction::BrIf(1));

          emit_map_entry(&mut f, 3);

          f.instruction(&Instruction::LocalGet(3));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalSet(3));
          f.instruction(&Instruction::Br(0));
        }
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);
      }

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b')' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      f.instruction(&Instruction::End);
    }
    _ => {
      if let Some(tmpl) = env.registry.resolve_struct_template(None, ty) {
        let short_name = tmpl.base_key.rsplit_once('/').map(|(_, s)| s).unwrap_or(&tmpl.base_key);
        let applied = extract_applied_type_args(ty);
        let mut bindings = HashMap::new();
        for (g, a) in tmpl.generics.iter().zip(applied.iter()) {
          bindings.insert(g.clone(), a.clone());
        }

        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::If(BlockType::Empty));
        emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"(%{}");
        f.instruction(&Instruction::Else);
        emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"%{}");
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b' ' as i32));
        f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
        emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, format!("'{short_name}").as_bytes());

        for (i, field) in tmpl.fields.iter().enumerate() {
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(b' ' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(b'(' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

          emit_push_rodata_lit(
            &mut f,
            env.registry,
            plan.fn_sb_push_bytes,
            0,
            format!(":{}", field.tag.ref_str()).as_bytes(),
          );
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(b' ' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

          let fty = if bindings.is_empty() {
            field.ty.clone()
          } else {
            field.ty.substitute_type_vars(&bindings)
          };
          let f_fn = lookup_edn_fmt_fn(plan, env.registry, fty.as_ref())?;
          let f_vt = wasm_val_type(fty.as_ref());
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::LocalGet(1));
          match f_vt {
            ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(StructLayout::nominal_field_offset(i)))),
            _ => f.instruction(&Instruction::I32Load(mem_i32(StructLayout::nominal_field_offset(i)))),
          };
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::Call(f_fn));

          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(b')' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
        }

        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b')' as i32));
        f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
        f.instruction(&Instruction::End);
      } else if let Some(tmpl) = env.registry.resolve_enum_template(None, ty) {
        let short_name = tmpl.base_key.rsplit_once('/').map(|(_, s)| s).unwrap_or(&tmpl.base_key);
        let applied = extract_applied_type_args(ty);
        let mut bindings = HashMap::new();
        for (g, a) in tmpl.generics.iter().zip(applied.iter()) {
          bindings.insert(g.clone(), a.clone());
        }

        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::If(BlockType::Empty));
        emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"(%::");
        f.instruction(&Instruction::Else);
        emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"%::");
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b' ' as i32));
        f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
        emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, format!("'{short_name}").as_bytes());

        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(5));

        let mut open = 0usize;
        for (v_idx, v) in tmpl.variants.iter().enumerate() {
          f.instruction(&Instruction::LocalGet(5));
          f.instruction(&Instruction::I32Const(v_idx as i32));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::If(BlockType::Empty));
          open += 1;

          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(b' ' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          emit_push_rodata_lit(
            &mut f,
            env.registry,
            plan.fn_sb_push_bytes,
            0,
            format!("'{}", v.tag.ref_str()).as_bytes(),
          );

          for (pi, pt) in v.payload_types.iter().enumerate() {
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Const(b' ' as i32));
            f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
            let sub = if bindings.is_empty() {
              pt.clone()
            } else {
              pt.substitute_type_vars(&bindings)
            };
            let p_fn = lookup_edn_fmt_fn(plan, env.registry, sub.as_ref())?;
            let p_vt = wasm_val_type(sub.as_ref());
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::LocalGet(1));
            match p_vt {
              ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(EnumLayout::payload_offset(pi)))),
              _ => f.instruction(&Instruction::I32Load(mem_i32(EnumLayout::payload_offset(pi)))),
            };
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::Call(p_fn));
          }
          f.instruction(&Instruction::Else);
        }
        f.instruction(&Instruction::Unreachable);
        for _ in 0..open {
          f.instruction(&Instruction::End);
        }

        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b')' as i32));
        f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
        f.instruction(&Instruction::End);
      } else if matches!(ty, CalcitTypeAnnotation::AnonymousEnum)
        || matches!(ty, CalcitTypeAnnotation::EnumValue(d) if d.definition_ref().map(|r| r.as_ref()) == Some("calcit.core/AnonymousEnum"))
      {
        // Format `DESC_ANON_ENUM` as `(%:: _ <head> <p0> ...)` matching native `str`.
        // Reallocate function with local scratch slots for loop + payload decoding.
        let mut af = Function::new([(6, ValType::I32), (1, ValType::F64)]);
        let head_v = 3u32;
        let arity = 4u32;
        let idx = 5u32;
        let slot = 6u32;
        let tid = 7u32;
        let payload_i32 = 8u32;
        let payload_f64 = 9u32;

        af.instruction(&Instruction::LocalGet(2));
        af.instruction(&Instruction::If(BlockType::Empty));
        emit_push_rodata_lit(&mut af, env.registry, plan.fn_sb_push_bytes, 0, b"(%::");
        af.instruction(&Instruction::Else);
        emit_push_rodata_lit(&mut af, env.registry, plan.fn_sb_push_bytes, 0, b"%::");
        af.instruction(&Instruction::End);
        af.instruction(&Instruction::LocalGet(0));
        af.instruction(&Instruction::I32Const(b' ' as i32));
        af.instruction(&Instruction::Call(plan.fn_sb_push_u8));
        af.instruction(&Instruction::LocalGet(0));
        af.instruction(&Instruction::I32Const(b'_' as i32));
        af.instruction(&Instruction::Call(plan.fn_sb_push_u8));
        af.instruction(&Instruction::LocalGet(0));
        af.instruction(&Instruction::I32Const(b' ' as i32));
        af.instruction(&Instruction::Call(plan.fn_sb_push_u8));

        // Format head (Bool if bit 31 is set, otherwise interned Tag ID).
        af.instruction(&Instruction::LocalGet(1));
        af.instruction(&Instruction::I32Load(mem_i32(8)));
        af.instruction(&Instruction::LocalTee(head_v));
        af.instruction(&Instruction::I32Const(0));
        af.instruction(&Instruction::I32LtS);
        af.instruction(&Instruction::If(BlockType::Empty));
        af.instruction(&Instruction::LocalGet(head_v));
        af.instruction(&Instruction::I32Const(1));
        af.instruction(&Instruction::I32And);
        af.instruction(&Instruction::If(BlockType::Empty));
        emit_push_rodata_lit(&mut af, env.registry, plan.fn_sb_push_bytes, 0, b"true");
        af.instruction(&Instruction::Else);
        emit_push_rodata_lit(&mut af, env.registry, plan.fn_sb_push_bytes, 0, b"false");
        af.instruction(&Instruction::End);
        af.instruction(&Instruction::Else);
        {
          let mut open = 0usize;
          for (tname, &t_id) in &env.registry.tag_ids {
            let rendered = format!(":{tname}");
            let (addr, len) = env.registry.lookup_string(rendered.as_bytes());
            af.instruction(&Instruction::LocalGet(head_v));
            af.instruction(&Instruction::I32Const(t_id));
            af.instruction(&Instruction::I32Eq);
            af.instruction(&Instruction::If(BlockType::Empty));
            open += 1;
            af.instruction(&Instruction::LocalGet(0));
            af.instruction(&Instruction::I32Const(addr));
            af.instruction(&Instruction::I32Const(len));
            af.instruction(&Instruction::Call(plan.fn_sb_push_bytes));
            af.instruction(&Instruction::Else);
          }
          emit_push_rodata_lit(&mut af, env.registry, plan.fn_sb_push_bytes, 0, b":");
          for _ in 0..open {
            af.instruction(&Instruction::End);
          }
        }
        af.instruction(&Instruction::End);

        // Format each payload slot `0..arity`.
        let num_any_id = env.registry.any_type_ids.get("number").copied().unwrap_or(-1);
        let str_any_id = env.registry.any_type_ids.get("string").copied().unwrap_or(-1);
        let tag_any_id = env.registry.any_type_ids.get("tag").copied().unwrap_or(-1);
        let bool_any_id = env.registry.any_type_ids.get("bool").copied().unwrap_or(-1);
        let nil_any_id = env.registry.any_type_ids.get("nil").copied().unwrap_or(-1);
        let unit_any_id = env.registry.any_type_ids.get("unit").copied().unwrap_or(-1);

        af.instruction(&Instruction::LocalGet(1));
        af.instruction(&Instruction::I32Load(mem_i32(12)));
        af.instruction(&Instruction::LocalSet(arity));
        af.instruction(&Instruction::I32Const(0));
        af.instruction(&Instruction::LocalSet(idx));
        af.instruction(&Instruction::Block(BlockType::Empty));
        af.instruction(&Instruction::Loop(BlockType::Empty));
        {
          af.instruction(&Instruction::LocalGet(idx));
          af.instruction(&Instruction::LocalGet(arity));
          af.instruction(&Instruction::I32GeU);
          af.instruction(&Instruction::BrIf(1));

          af.instruction(&Instruction::LocalGet(0));
          af.instruction(&Instruction::I32Const(b' ' as i32));
          af.instruction(&Instruction::Call(plan.fn_sb_push_u8));

          af.instruction(&Instruction::LocalGet(1));
          af.instruction(&Instruction::LocalGet(idx));
          af.instruction(&Instruction::I32Const(4));
          af.instruction(&Instruction::I32Shl);
          af.instruction(&Instruction::I32Add);
          af.instruction(&Instruction::LocalTee(slot));
          af.instruction(&Instruction::I32Load(mem_i32(16)));
          af.instruction(&Instruction::LocalSet(tid));

          // String
          af.instruction(&Instruction::LocalGet(tid));
          af.instruction(&Instruction::I32Const(str_any_id));
          af.instruction(&Instruction::I32Eq);
          af.instruction(&Instruction::If(BlockType::Empty));
          af.instruction(&Instruction::LocalGet(slot));
          af.instruction(&Instruction::I32Load(mem_i32(24)));
          af.instruction(&Instruction::LocalSet(payload_i32));
          af.instruction(&Instruction::LocalGet(0));
          af.instruction(&Instruction::LocalGet(payload_i32));
          af.instruction(&Instruction::I32Const(12));
          af.instruction(&Instruction::I32Add);
          af.instruction(&Instruction::LocalGet(payload_i32));
          af.instruction(&Instruction::I32Load(mem_i32(8)));
          af.instruction(&Instruction::I32Const(0x100 | (b'|' as i32)));
          af.instruction(&Instruction::Call(plan.fn_sb_push_cirru_token));
          af.instruction(&Instruction::Else);
          // Number
          af.instruction(&Instruction::LocalGet(tid));
          af.instruction(&Instruction::I32Const(num_any_id));
          af.instruction(&Instruction::I32Eq);
          af.instruction(&Instruction::If(BlockType::Empty));
          af.instruction(&Instruction::LocalGet(slot));
          af.instruction(&Instruction::F64Load(mem_f64(24)));
          af.instruction(&Instruction::LocalSet(payload_f64));
          af.instruction(&Instruction::LocalGet(0));
          af.instruction(&Instruction::LocalGet(payload_f64));
          af.instruction(&Instruction::Call(plan.fn_sb_push_edn_f64));
          af.instruction(&Instruction::Else);
          // Tag
          af.instruction(&Instruction::LocalGet(tid));
          af.instruction(&Instruction::I32Const(tag_any_id));
          af.instruction(&Instruction::I32Eq);
          af.instruction(&Instruction::If(BlockType::Empty));
          af.instruction(&Instruction::LocalGet(slot));
          af.instruction(&Instruction::I32Load(mem_i32(24)));
          af.instruction(&Instruction::LocalSet(payload_i32));
          {
            let mut open = 0usize;
            for (tname, &t_id) in &env.registry.tag_ids {
              let rendered = format!(":{tname}");
              let (addr, len) = env.registry.lookup_string(rendered.as_bytes());
              af.instruction(&Instruction::LocalGet(payload_i32));
              af.instruction(&Instruction::I32Const(t_id));
              af.instruction(&Instruction::I32Eq);
              af.instruction(&Instruction::If(BlockType::Empty));
              open += 1;
              af.instruction(&Instruction::LocalGet(0));
              af.instruction(&Instruction::I32Const(addr));
              af.instruction(&Instruction::I32Const(len));
              af.instruction(&Instruction::Call(plan.fn_sb_push_bytes));
              af.instruction(&Instruction::Else);
            }
            emit_push_rodata_lit(&mut af, env.registry, plan.fn_sb_push_bytes, 0, b":");
            for _ in 0..open {
              af.instruction(&Instruction::End);
            }
          }
          af.instruction(&Instruction::Else);
          // Bool
          af.instruction(&Instruction::LocalGet(tid));
          af.instruction(&Instruction::I32Const(bool_any_id));
          af.instruction(&Instruction::I32Eq);
          af.instruction(&Instruction::If(BlockType::Empty));
          af.instruction(&Instruction::LocalGet(slot));
          af.instruction(&Instruction::I32Load(mem_i32(24)));
          af.instruction(&Instruction::If(BlockType::Empty));
          emit_push_rodata_lit(&mut af, env.registry, plan.fn_sb_push_bytes, 0, b"true");
          af.instruction(&Instruction::Else);
          emit_push_rodata_lit(&mut af, env.registry, plan.fn_sb_push_bytes, 0, b"false");
          af.instruction(&Instruction::End);
          af.instruction(&Instruction::Else);
          // Nil
          af.instruction(&Instruction::LocalGet(tid));
          af.instruction(&Instruction::I32Const(nil_any_id));
          af.instruction(&Instruction::I32Eq);
          af.instruction(&Instruction::If(BlockType::Empty));
          emit_push_rodata_lit(&mut af, env.registry, plan.fn_sb_push_bytes, 0, b"nil");
          af.instruction(&Instruction::Else);
          // Unit
          af.instruction(&Instruction::LocalGet(tid));
          af.instruction(&Instruction::I32Const(unit_any_id));
          af.instruction(&Instruction::I32Eq);
          af.instruction(&Instruction::If(BlockType::Empty));
          emit_push_rodata_lit(&mut af, env.registry, plan.fn_sb_push_bytes, 0, b"&unit");
          af.instruction(&Instruction::Else);
          af.instruction(&Instruction::LocalGet(0));
          af.instruction(&Instruction::I32Const(b'|' as i32));
          af.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          af.instruction(&Instruction::End);
          af.instruction(&Instruction::End);
          af.instruction(&Instruction::End);
          af.instruction(&Instruction::End);
          af.instruction(&Instruction::End);
          af.instruction(&Instruction::End);

          af.instruction(&Instruction::LocalGet(idx));
          af.instruction(&Instruction::I32Const(1));
          af.instruction(&Instruction::I32Add);
          af.instruction(&Instruction::LocalSet(idx));
          af.instruction(&Instruction::Br(0));
        }
        af.instruction(&Instruction::End);
        af.instruction(&Instruction::End);

        af.instruction(&Instruction::LocalGet(2));
        af.instruction(&Instruction::If(BlockType::Empty));
        af.instruction(&Instruction::LocalGet(0));
        af.instruction(&Instruction::I32Const(b')' as i32));
        af.instruction(&Instruction::Call(plan.fn_sb_push_u8));
        af.instruction(&Instruction::End);
        af.instruction(&Instruction::End);
        return Ok(af);
      } else if matches!(
        ty,
        CalcitTypeAnnotation::Buffer
          | CalcitTypeAnnotation::Any
          | CalcitTypeAnnotation::EnumDef(_)
          | CalcitTypeAnnotation::StructDef(_)
      ) || is_nominal_named(ty, "CirruNode")
      {
        // Opaque / runtime-tagged values in EDN formatting fallback.
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b'|' as i32));
        f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      } else {
        return Err(PerceusCodegenError::new(
          "$edn_fmt",
          format!("unsupported Cirru EDN formatting type `{ty:?}`"),
        ));
      }
    }
  }

  f.instruction(&Instruction::End);
  Ok(f)
}

// ---------------------------------------------------------------------------
// Number & RFC 8259 JSON Parsers
// ---------------------------------------------------------------------------

/// Scan the JSON number prefix, then convert the complete validated slice
/// using the same correctly rounded parser as the primary WASM backend.
fn build_fn_parse_num_slice(parse: u32) -> Function {
  let mut f = Function::new([(3, ValType::I32), (1, ValType::F64)]);
  let pos = 3;
  let byte = 4;
  let start = 5;
  let value = 6;

  let fail = |f: &mut Function| {
    f.instruction(&Instruction::I32Const(-1));
    f.instruction(&Instruction::Return);
  };
  // An out-of-input byte is not a number character.
  let peek = |f: &mut Function| {
    f.instruction(&Instruction::LocalGet(pos));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32LtU);
    f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(pos));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem_u8(0)));
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::LocalSet(byte));
  };
  let bump = |f: &mut Function| {
    f.instruction(&Instruction::LocalGet(pos));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(pos));
    peek(f);
  };
  let digit = |f: &mut Function| {
    f.instruction(&Instruction::LocalGet(byte));
    f.instruction(&Instruction::I32Const(b'0' as i32));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::I32Const(9));
    f.instruction(&Instruction::I32LeU);
  };
  let accept_any = |f: &mut Function, first: u8, second: u8| {
    f.instruction(&Instruction::LocalGet(byte));
    f.instruction(&Instruction::I32Const(i32::from(first)));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::LocalGet(byte));
    f.instruction(&Instruction::I32Const(i32::from(second)));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32Or);
  };
  let digits = |f: &mut Function| {
    f.instruction(&Instruction::LocalGet(pos));
    f.instruction(&Instruction::LocalSet(start));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    digit(f);
    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::BrIf(1));
    bump(f);
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::LocalGet(pos));
    f.instruction(&Instruction::LocalGet(start));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    fail(f);
    f.instruction(&Instruction::End);
  };

  peek(&mut f);
  f.instruction(&Instruction::LocalGet(byte));
  f.instruction(&Instruction::I32Const(b'-' as i32));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  bump(&mut f);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(byte));
  f.instruction(&Instruction::I32Const(b'0' as i32));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  bump(&mut f);
  digit(&mut f);
  f.instruction(&Instruction::If(BlockType::Empty));
  fail(&mut f);
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::Else);
  digits(&mut f);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(byte));
  f.instruction(&Instruction::I32Const(b'.' as i32));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  bump(&mut f);
  digits(&mut f);
  f.instruction(&Instruction::End);

  accept_any(&mut f, b'e', b'E');
  f.instruction(&Instruction::If(BlockType::Empty));
  bump(&mut f);
  accept_any(&mut f, b'+', b'-');
  f.instruction(&Instruction::If(BlockType::Empty));
  bump(&mut f);
  f.instruction(&Instruction::End);
  digits(&mut f);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::LocalGet(pos));
  f.instruction(&Instruction::Call(parse));
  f.instruction(&Instruction::LocalTee(value));
  f.instruction(&Instruction::LocalGet(value));
  f.instruction(&Instruction::F64Sub);
  f.instruction(&Instruction::F64Const(Ieee64::from(0.0)));
  f.instruction(&Instruction::F64Ne);
  f.instruction(&Instruction::If(BlockType::Empty));
  fail(&mut f);
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::LocalGet(value));
  f.instruction(&Instruction::F64Store(mem_f64(0)));
  f.instruction(&Instruction::LocalGet(pos));
  f.instruction(&Instruction::End);
  f
}

/// Validate the complete EDN leaf with the native float grammar.
fn build_fn_parse_edn_number(validate: u32, parse: u32) -> Function {
  let mut f = Function::new([]);
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::Call(validate));
  f.instruction(&Instruction::F64Const(Ieee64::from(0.0)));
  f.instruction(&Instruction::F64Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::Call(parse));
  f.instruction(&Instruction::F64Store(mem_f64(0)));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::End);
  f
}

/// `$json_skip_ws(base: i32, s_len: i32, pos: i32) -> new_pos: i32`
fn build_fn_json_skip_ws() -> Function {
  // Params: 0=base, 1=s_len, 2=pos; Local 3=b
  let mut f = Function::new([(1, ValType::I32)]);
  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem_u8(0)));
    f.instruction(&Instruction::LocalTee(3));
    f.instruction(&Instruction::I32Const(b' ' as i32));
    f.instruction(&Instruction::I32Eq);
    for ws in *b"\n\r\t" {
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Const(ws as i32));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::I32Or);
    }
    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(2));
    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::End);
  f
}

#[allow(clippy::too_many_arguments)]
fn emit_parse_hex_digits(f: &mut Function, base: u32, s_len: u32, pos: u32, d_tmp: u32, acc: u32, cnt: u32, ok: u32, digits: i32) {
  // Parses a fixed number of hex digits starting at `base + pos` and advances `pos`. Sets `ok = 1` or `0`.
  f.instruction(&Instruction::LocalGet(pos));
  f.instruction(&Instruction::I32Const(digits));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalGet(s_len));
  f.instruction(&Instruction::I32GtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(ok));
  }
  f.instruction(&Instruction::Else);
  {
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::LocalSet(ok));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(acc));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(cnt));

    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(cnt));
      f.instruction(&Instruction::I32Const(digits));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(base));
      f.instruction(&Instruction::LocalGet(pos));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load8U(mem_u8(0)));
      f.instruction(&Instruction::LocalSet(d_tmp));

      // '0'..'9'
      f.instruction(&Instruction::LocalGet(d_tmp));
      f.instruction(&Instruction::I32Const(b'0' as i32));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::LocalGet(d_tmp));
      f.instruction(&Instruction::I32Const(b'9' as i32));
      f.instruction(&Instruction::I32LeU);
      f.instruction(&Instruction::I32And);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(d_tmp));
        f.instruction(&Instruction::I32Const(b'0' as i32));
        f.instruction(&Instruction::I32Sub);
        f.instruction(&Instruction::LocalSet(d_tmp));
      }
      f.instruction(&Instruction::Else);
      {
        // 'a'..'f'
        f.instruction(&Instruction::LocalGet(d_tmp));
        f.instruction(&Instruction::I32Const(b'a' as i32));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::LocalGet(d_tmp));
        f.instruction(&Instruction::I32Const(b'f' as i32));
        f.instruction(&Instruction::I32LeU);
        f.instruction(&Instruction::I32And);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(d_tmp));
          f.instruction(&Instruction::I32Const((b'a' - 10) as i32));
          f.instruction(&Instruction::I32Sub);
          f.instruction(&Instruction::LocalSet(d_tmp));
        }
        f.instruction(&Instruction::Else);
        {
          // 'A'..'F'
          f.instruction(&Instruction::LocalGet(d_tmp));
          f.instruction(&Instruction::I32Const(b'A' as i32));
          f.instruction(&Instruction::I32GeU);
          f.instruction(&Instruction::LocalGet(d_tmp));
          f.instruction(&Instruction::I32Const(b'F' as i32));
          f.instruction(&Instruction::I32LeU);
          f.instruction(&Instruction::I32And);
          f.instruction(&Instruction::If(BlockType::Empty));
          {
            f.instruction(&Instruction::LocalGet(d_tmp));
            f.instruction(&Instruction::I32Const((b'A' - 10) as i32));
            f.instruction(&Instruction::I32Sub);
            f.instruction(&Instruction::LocalSet(d_tmp));
          }
          f.instruction(&Instruction::Else);
          {
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::LocalSet(ok));
            f.instruction(&Instruction::Br(4));
          }
          f.instruction(&Instruction::End);
        }
        f.instruction(&Instruction::End);
      }
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(acc));
      f.instruction(&Instruction::I32Const(4));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::LocalGet(d_tmp));
      f.instruction(&Instruction::I32Or);
      f.instruction(&Instruction::LocalSet(acc));

      f.instruction(&Instruction::LocalGet(pos));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(pos));
      f.instruction(&Instruction::LocalGet(cnt));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(cnt));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);
  }
  f.instruction(&Instruction::End);
}

/// `$json_parse_str(base: i32, s_len: i32, state_box: i32, out_str_offset: i32) -> ok: i32`
/// Reads `pos` from `state_box + 8` (must point at `'"'`), writes updated `pos` to `state_box + 8`
/// and newly allocated `DESC_STRING` (`rc = 1`) to `state_box + out_str_offset`.
fn build_fn_json_parse_str(plan: &CodecModulePlan) -> Function {
  // Params: 0=base, 1=s_len, 2=state_box, 3=out_off
  // Locals: 4=pos, 5=sb, 6=b, 7=u1, 8=u2, 9=d_tmp, 10=cnt, 11=ok, 12=cp
  let mut f = Function::new([(9, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalTee(4));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32GeU);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::I32Load8U(mem_u8(0)));
  f.instruction(&Instruction::I32Const(b'"' as i32));
  f.instruction(&Instruction::I32Ne);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalSet(4));

  f.instruction(&Instruction::Call(plan.fn_sb_new));
  f.instruction(&Instruction::LocalSet(5));

  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::Call(plan.fn_sb_free));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem_u8(0)));
    f.instruction(&Instruction::LocalSet(6));

    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(4));

    // Closing quote
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(b'"' as i32));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Store(mem_i32(8)));

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::Call(plan.fn_sb_finish));
      f.instruction(&Instruction::I32Store(mem_i32(0)));

      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::Return);
    }
    f.instruction(&Instruction::End);

    // Reject unescaped control chars < 0x20
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(0x20));
    f.instruction(&Instruction::I32LtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::Call(plan.fn_sb_free));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(b'\\' as i32));
    f.instruction(&Instruction::I32Ne);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
    }
    f.instruction(&Instruction::Else);
    {
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::Call(plan.fn_sb_free));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load8U(mem_u8(0)));
      f.instruction(&Instruction::LocalSet(6));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(4));

      let mut esc_open = 0usize;
      for (ch, out_b) in [
        (b'"', b'"'),
        (b'\\', b'\\'),
        (b'/', b'/'),
        (b'b', 0x08),
        (b'f', 0x0C),
        (b'n', b'\n'),
        (b'r', b'\r'),
        (b't', b'\t'),
      ] {
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Const(ch as i32));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Empty));
        esc_open += 1;
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Const(out_b as i32));
        f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
        f.instruction(&Instruction::Else);
      }

      // '\uXXXX'
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(b'u' as i32));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        emit_parse_hex_digits(&mut f, 0, 1, 4, 9, 7, 10, 11, 4);
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::Call(plan.fn_sb_free));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        // Surrogate check
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(0xD800));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(0xDBFF));
        f.instruction(&Instruction::I32LeU);
        f.instruction(&Instruction::I32And);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
          // High surrogate: require `\uDC00..DFFF`
          f.instruction(&Instruction::LocalGet(4));
          f.instruction(&Instruction::I32Const(2));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::I32GtU);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(5));
          f.instruction(&Instruction::Call(plan.fn_sb_free));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::LocalGet(4));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::I32Load8U(mem_u8(0)));
          f.instruction(&Instruction::I32Const(b'\\' as i32));
          f.instruction(&Instruction::I32Ne);
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::LocalGet(4));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::I32Load8U(mem_u8(1)));
          f.instruction(&Instruction::I32Const(b'u' as i32));
          f.instruction(&Instruction::I32Ne);
          f.instruction(&Instruction::I32Or);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(5));
          f.instruction(&Instruction::Call(plan.fn_sb_free));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::LocalGet(4));
          f.instruction(&Instruction::I32Const(2));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalSet(4));
          emit_parse_hex_digits(&mut f, 0, 1, 4, 9, 8, 10, 11, 4);
          f.instruction(&Instruction::LocalGet(11));
          f.instruction(&Instruction::I32Eqz);
          f.instruction(&Instruction::LocalGet(8));
          f.instruction(&Instruction::I32Const(0xDC00));
          f.instruction(&Instruction::I32LtU);
          f.instruction(&Instruction::I32Or);
          f.instruction(&Instruction::LocalGet(8));
          f.instruction(&Instruction::I32Const(0xDFFF));
          f.instruction(&Instruction::I32GtU);
          f.instruction(&Instruction::I32Or);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(5));
          f.instruction(&Instruction::Call(plan.fn_sb_free));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);

          // cp = 0x10000 + (((u1 - 0xD800) << 10) | (u2 - 0xDC00))
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(0xD800));
          f.instruction(&Instruction::I32Sub);
          f.instruction(&Instruction::I32Const(10));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::LocalGet(8));
          f.instruction(&Instruction::I32Const(0xDC00));
          f.instruction(&Instruction::I32Sub);
          f.instruction(&Instruction::I32Or);
          f.instruction(&Instruction::I32Const(0x10000));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalSet(12));
        }
        f.instruction(&Instruction::Else);
        {
          // Reject lone low surrogate
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(0xDC00));
          f.instruction(&Instruction::I32GeU);
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(0xDFFF));
          f.instruction(&Instruction::I32LeU);
          f.instruction(&Instruction::I32And);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(5));
          f.instruction(&Instruction::Call(plan.fn_sb_free));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::LocalSet(12));
        }
        f.instruction(&Instruction::End);

        // Push UTF-8 encoded `cp` (1..4 bytes)
        f.instruction(&Instruction::LocalGet(12));
        f.instruction(&Instruction::I32Const(0x7F));
        f.instruction(&Instruction::I32LeU);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(5));
          f.instruction(&Instruction::LocalGet(12));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
        }
        f.instruction(&Instruction::Else);
        {
          f.instruction(&Instruction::LocalGet(12));
          f.instruction(&Instruction::I32Const(0x7FF));
          f.instruction(&Instruction::I32LeU);
          f.instruction(&Instruction::If(BlockType::Empty));
          {
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::LocalGet(12));
            f.instruction(&Instruction::I32Const(6));
            f.instruction(&Instruction::I32ShrU);
            f.instruction(&Instruction::I32Const(0xC0));
            f.instruction(&Instruction::I32Or);
            f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::LocalGet(12));
            f.instruction(&Instruction::I32Const(0x3F));
            f.instruction(&Instruction::I32And);
            f.instruction(&Instruction::I32Const(0x80));
            f.instruction(&Instruction::I32Or);
            f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          }
          f.instruction(&Instruction::Else);
          {
            f.instruction(&Instruction::LocalGet(12));
            f.instruction(&Instruction::I32Const(0xFFFF));
            f.instruction(&Instruction::I32LeU);
            f.instruction(&Instruction::If(BlockType::Empty));
            {
              f.instruction(&Instruction::LocalGet(5));
              f.instruction(&Instruction::LocalGet(12));
              f.instruction(&Instruction::I32Const(12));
              f.instruction(&Instruction::I32ShrU);
              f.instruction(&Instruction::I32Const(0xE0));
              f.instruction(&Instruction::I32Or);
              f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

              f.instruction(&Instruction::LocalGet(5));
              f.instruction(&Instruction::LocalGet(12));
              f.instruction(&Instruction::I32Const(6));
              f.instruction(&Instruction::I32ShrU);
              f.instruction(&Instruction::I32Const(0x3F));
              f.instruction(&Instruction::I32And);
              f.instruction(&Instruction::I32Const(0x80));
              f.instruction(&Instruction::I32Or);
              f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

              f.instruction(&Instruction::LocalGet(5));
              f.instruction(&Instruction::LocalGet(12));
              f.instruction(&Instruction::I32Const(0x3F));
              f.instruction(&Instruction::I32And);
              f.instruction(&Instruction::I32Const(0x80));
              f.instruction(&Instruction::I32Or);
              f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
            }
            f.instruction(&Instruction::Else);
            {
              f.instruction(&Instruction::LocalGet(5));
              f.instruction(&Instruction::LocalGet(12));
              f.instruction(&Instruction::I32Const(18));
              f.instruction(&Instruction::I32ShrU);
              f.instruction(&Instruction::I32Const(0xF0));
              f.instruction(&Instruction::I32Or);
              f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

              f.instruction(&Instruction::LocalGet(5));
              f.instruction(&Instruction::LocalGet(12));
              f.instruction(&Instruction::I32Const(12));
              f.instruction(&Instruction::I32ShrU);
              f.instruction(&Instruction::I32Const(0x3F));
              f.instruction(&Instruction::I32And);
              f.instruction(&Instruction::I32Const(0x80));
              f.instruction(&Instruction::I32Or);
              f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

              f.instruction(&Instruction::LocalGet(5));
              f.instruction(&Instruction::LocalGet(12));
              f.instruction(&Instruction::I32Const(6));
              f.instruction(&Instruction::I32ShrU);
              f.instruction(&Instruction::I32Const(0x3F));
              f.instruction(&Instruction::I32And);
              f.instruction(&Instruction::I32Const(0x80));
              f.instruction(&Instruction::I32Or);
              f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

              f.instruction(&Instruction::LocalGet(5));
              f.instruction(&Instruction::LocalGet(12));
              f.instruction(&Instruction::I32Const(0x3F));
              f.instruction(&Instruction::I32And);
              f.instruction(&Instruction::I32Const(0x80));
              f.instruction(&Instruction::I32Or);
              f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
            }
            f.instruction(&Instruction::End);
          }
          f.instruction(&Instruction::End);
        }
        f.instruction(&Instruction::End);
      }
      f.instruction(&Instruction::Else);
      {
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::Call(plan.fn_sb_free));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
      }
      f.instruction(&Instruction::End);

      for _ in 0..esc_open {
        f.instruction(&Instruction::End);
      }
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::End);
  f
}

/// `$json_parse_val(base: i32, s_len: i32, state_box: i32, depth: i32) -> ok: i32`
/// `state_box`: 24-byte block `[rc, size, pos @ +8, out_jv @ +12, f64_scratch @ +16]`.
fn build_fn_json_parse_val(plan: &CodecModulePlan, env: &CompileEnv<'_>) -> Result<Function, PerceusCodegenError> {
  let io = env.import_offset;
  let jv_ty = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/JsonValue"), Arc::new(Vec::new()));
  let layout = env
    .registry
    .lookup_enum_spec(None, &jv_ty, None)
    .ok_or_else(|| PerceusCodegenError::new("$json_parse_val", "missing JsonValue layout"))?;
  let v_null = layout.resolve_variant_index(&EdnTag::new("null"), None).unwrap_or(0) as i32;
  let v_bool = layout.resolve_variant_index(&EdnTag::new("bool"), None).unwrap_or(1) as i32;
  let v_num = layout.resolve_variant_index(&EdnTag::new("number"), None).unwrap_or(2) as i32;
  let v_str = layout.resolve_variant_index(&EdnTag::new("string"), None).unwrap_or(3) as i32;
  let v_arr = layout.resolve_variant_index(&EdnTag::new("array"), None).unwrap_or(4) as i32;
  let v_obj = layout.resolve_variant_index(&EdnTag::new("object"), None).unwrap_or(5) as i32;

  // Params: 0=base, 1=s_len, 2=state_box, 3=depth
  // Locals: 4=pos, 5=b, 6=jv, 7=coll, 8=elem_or_val, 9=key_str, 10=i, 11=len, 12=found_idx, 13=consumed
  let mut f = Function::new([(10, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Const(64));
  f.instruction(&Instruction::I32GtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::Call(plan.fn_json_skip_ws));
  f.instruction(&Instruction::LocalTee(4));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32GeU);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Store(mem_i32(8)));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::I32Load8U(mem_u8(0)));
  f.instruction(&Instruction::LocalSet(5));

  // 'n' -> null
  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::I32Const(b'n' as i32));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    for (off, ch) in [(1, b'u'), (2, b'l'), (3, b'l')] {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load8U(mem_u8(off)));
      f.instruction(&Instruction::I32Const(ch as i32));
      f.instruction(&Instruction::I32Ne);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);
    }

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Store(mem_i32(8)));

    f.instruction(&Instruction::I32Const(layout.total_bytes));
    f.instruction(&Instruction::Call(io + FN_ALLOC));
    f.instruction(&Instruction::LocalTee(6));
    f.instruction(&Instruction::I32Const(layout.kind_and_size));
    f.instruction(&Instruction::I32Store(mem_i32(4)));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(v_null));
    f.instruction(&Instruction::I32Store(mem_i32(8)));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Store(mem_i32(12)));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // 't' -> true
  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::I32Const(b't' as i32));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    for (off, ch) in [(1, b'r'), (2, b'u'), (3, b'e')] {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load8U(mem_u8(off)));
      f.instruction(&Instruction::I32Const(ch as i32));
      f.instruction(&Instruction::I32Ne);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);
    }

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Store(mem_i32(8)));

    f.instruction(&Instruction::I32Const(layout.total_bytes));
    f.instruction(&Instruction::Call(io + FN_ALLOC));
    f.instruction(&Instruction::LocalTee(6));
    f.instruction(&Instruction::I32Const(layout.kind_and_size));
    f.instruction(&Instruction::I32Store(mem_i32(4)));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(v_bool));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Store(mem_i32(16)));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Store(mem_i32(12)));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // 'f' -> false
  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::I32Const(b'f' as i32));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(5));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    for (off, ch) in [(1, b'a'), (2, b'l'), (3, b's'), (4, b'e')] {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load8U(mem_u8(off)));
      f.instruction(&Instruction::I32Const(ch as i32));
      f.instruction(&Instruction::I32Ne);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);
    }

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(5));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Store(mem_i32(8)));

    f.instruction(&Instruction::I32Const(layout.total_bytes));
    f.instruction(&Instruction::Call(io + FN_ALLOC));
    f.instruction(&Instruction::LocalTee(6));
    f.instruction(&Instruction::I32Const(layout.kind_and_size));
    f.instruction(&Instruction::I32Store(mem_i32(4)));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(v_bool));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32Store(mem_i32(16)));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Store(mem_i32(12)));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // '"' -> string
  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::I32Const(b'"' as i32));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(12));
    f.instruction(&Instruction::Call(plan.fn_json_parse_str));
    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Load(mem_i32(12)));
    f.instruction(&Instruction::LocalSet(9));

    f.instruction(&Instruction::I32Const(layout.total_bytes));
    f.instruction(&Instruction::Call(io + FN_ALLOC));
    f.instruction(&Instruction::LocalTee(6));
    f.instruction(&Instruction::I32Const(layout.kind_and_size));
    f.instruction(&Instruction::I32Store(mem_i32(4)));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(v_str));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Store(mem_i32(16)));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Store(mem_i32(12)));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // '[' -> array
  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::I32Const(b'[' as i32));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    // Allocate empty List<JsonValue> (16 bytes, DESC_LIST_HEAP)
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::Call(io + FN_ALLOC));
    f.instruction(&Instruction::LocalTee(7));
    f.instruction(&Instruction::I32Const((16 << 16) | DESC_LIST_HEAP));
    f.instruction(&Instruction::I32Store(mem_i32(4)));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32Store(mem_i32(12)));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::Call(plan.fn_json_skip_ws));
    f.instruction(&Instruction::LocalTee(4));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::Call(io + FN_RC_DROP));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    // Empty array `[]`
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem_u8(0)));
    f.instruction(&Instruction::I32Const(b']' as i32));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Store(mem_i32(8)));
    }
    f.instruction(&Instruction::Else);
    {
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Store(mem_i32(8)));

      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::Call(plan.fn_json_parse_val));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::Call(io + FN_RC_DROP));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Load(mem_i32(12)));
        f.instruction(&Instruction::LocalSet(8));

        // Append elem `8` to list `7`
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(11));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(DESC_LIST_HEAP));
        f.instruction(&Instruction::Call(io + FN_LIST_PREPARE_APPEND));
        f.instruction(&Instruction::LocalTee(7));
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::I32Const(3));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32Store(mem_i32(16)));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::Call(plan.fn_json_skip_ws));
        f.instruction(&Instruction::LocalTee(4));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::Call(io + FN_RC_DROP));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load8U(mem_u8(0)));
        f.instruction(&Instruction::LocalTee(5));
        f.instruction(&Instruction::I32Const(b',' as i32));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Store(mem_i32(8)));
        f.instruction(&Instruction::Br(1));
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Const(b']' as i32));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Store(mem_i32(8)));
        f.instruction(&Instruction::Br(2));
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::Call(io + FN_RC_DROP));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::I32Const(layout.total_bytes));
    f.instruction(&Instruction::Call(io + FN_ALLOC));
    f.instruction(&Instruction::LocalTee(6));
    f.instruction(&Instruction::I32Const(layout.kind_and_size));
    f.instruction(&Instruction::I32Store(mem_i32(4)));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(v_arr));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Store(mem_i32(16)));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Store(mem_i32(12)));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // '{' -> object Map<String, JsonValue>
  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::I32Const(b'{' as i32));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    let m_desc = map_desc_id(true, true);
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::Call(io + FN_ALLOC));
    f.instruction(&Instruction::LocalTee(7));
    f.instruction(&Instruction::I32Const((16 << 16) | (m_desc & 0xFFFF)));
    f.instruction(&Instruction::I32Store(mem_i32(4)));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32Store(mem_i32(12)));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::Call(plan.fn_json_skip_ws));
    f.instruction(&Instruction::LocalTee(4));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::Call(io + FN_RC_DROP));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem_u8(0)));
    f.instruction(&Instruction::I32Const(b'}' as i32));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Store(mem_i32(8)));
    }
    f.instruction(&Instruction::Else);
    {
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Store(mem_i32(8)));

      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::Call(plan.fn_json_skip_ws));
        f.instruction(&Instruction::LocalSet(4));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Store(mem_i32(8)));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Const(12));
        f.instruction(&Instruction::Call(plan.fn_json_parse_str));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::Call(io + FN_RC_DROP));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Load(mem_i32(12)));
        f.instruction(&Instruction::LocalSet(9));

        // Expect ':'
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::Call(plan.fn_json_skip_ws));
        f.instruction(&Instruction::LocalTee(4));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::Call(io + FN_RC_DROP));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::Call(io + FN_RC_DROP));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load8U(mem_u8(0)));
        f.instruction(&Instruction::I32Const(b':' as i32));
        f.instruction(&Instruction::I32Ne);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::Call(io + FN_RC_DROP));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::Call(io + FN_RC_DROP));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Store(mem_i32(8)));

        // Parse value
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::Call(plan.fn_json_parse_val));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::Call(io + FN_RC_DROP));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::Call(io + FN_RC_DROP));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Load(mem_i32(12)));
        f.instruction(&Instruction::LocalSet(8));

        // Insert or overwrite `(key_str=9, val=8)` in `map=7`
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(11));
        f.instruction(&Instruction::I32Const(-1));
        f.instruction(&Instruction::LocalSet(12));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(10));
        f.instruction(&Instruction::Block(BlockType::Empty));
        f.instruction(&Instruction::Loop(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(10));
          f.instruction(&Instruction::LocalGet(11));
          f.instruction(&Instruction::I32GeU);
          f.instruction(&Instruction::BrIf(1));

          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::LocalGet(10));
          f.instruction(&Instruction::I32Const(4));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::I32Load(mem_i32(16)));
          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::Call(io + FN_STR_EQ_BORROW));
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(10));
          f.instruction(&Instruction::LocalSet(12));
          f.instruction(&Instruction::Br(2));
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::LocalGet(10));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalSet(10));
          f.instruction(&Instruction::Br(0));
        }
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(12));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32GeS);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::LocalGet(12));
          f.instruction(&Instruction::I32Const(m_desc));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::Call(io + FN_MAP_PREPARE_OVERWRITE));
          f.instruction(&Instruction::LocalTee(7));
          f.instruction(&Instruction::LocalGet(12));
          f.instruction(&Instruction::I32Const(4));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalTee(10));
          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::I32Store(mem_i32(16)));
          f.instruction(&Instruction::LocalGet(10));
          f.instruction(&Instruction::LocalGet(8));
          f.instruction(&Instruction::I32Store(mem_i32(24)));
        }
        f.instruction(&Instruction::Else);
        {
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(m_desc));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::Call(io + FN_MAP_PREPARE_INSERT));
          f.instruction(&Instruction::LocalTee(7));
          f.instruction(&Instruction::LocalGet(11));
          f.instruction(&Instruction::I32Const(4));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalTee(10));
          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::I32Store(mem_i32(16)));
          f.instruction(&Instruction::LocalGet(10));
          f.instruction(&Instruction::LocalGet(8));
          f.instruction(&Instruction::I32Store(mem_i32(24)));
        }
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::Call(plan.fn_json_skip_ws));
        f.instruction(&Instruction::LocalTee(4));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::Call(io + FN_RC_DROP));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load8U(mem_u8(0)));
        f.instruction(&Instruction::LocalTee(5));
        f.instruction(&Instruction::I32Const(b',' as i32));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Store(mem_i32(8)));
        f.instruction(&Instruction::Br(1));
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Const(b'}' as i32));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Store(mem_i32(8)));
        f.instruction(&Instruction::Br(2));
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::Call(io + FN_RC_DROP));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::I32Const(layout.total_bytes));
    f.instruction(&Instruction::Call(io + FN_ALLOC));
    f.instruction(&Instruction::LocalTee(6));
    f.instruction(&Instruction::I32Const(layout.kind_and_size));
    f.instruction(&Instruction::I32Store(mem_i32(4)));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(v_obj));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Store(mem_i32(16)));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Store(mem_i32(12)));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // Number: '-' or '0'..'9'
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Sub);
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(16));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::Call(plan.fn_parse_num_slice));
  f.instruction(&Instruction::LocalTee(13));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32LeS);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::LocalGet(13));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::I32Store(mem_i32(8)));

  f.instruction(&Instruction::I32Const(layout.total_bytes));
  f.instruction(&Instruction::Call(io + FN_ALLOC));
  f.instruction(&Instruction::LocalTee(6));
  f.instruction(&Instruction::I32Const(layout.kind_and_size));
  f.instruction(&Instruction::I32Store(mem_i32(4)));
  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::I32Const(v_num));
  f.instruction(&Instruction::I32Store(mem_i32(8)));
  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::F64Load(mem_f64(16)));
  f.instruction(&Instruction::F64Store(mem_f64(16)));

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::I32Store(mem_i32(12)));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::End);
  Ok(f)
}

/// `$json_parse_entry(str_ptr: i32) -> Result<JsonValue, String>: i32`
/// Consumes `str_ptr` (`FN_RC_DROP`) before returning!
fn build_fn_json_parse_entry(plan: &CodecModulePlan, env: &CompileEnv<'_>) -> Result<Function, PerceusCodegenError> {
  let io = env.import_offset;
  let jv_ty = Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("calcit.core/JsonValue"),
    Arc::new(Vec::new()),
  ));
  let res_ty = result_str_err_type(jv_ty);
  let r_layout = env
    .registry
    .lookup_enum_spec(None, res_ty.as_ref(), None)
    .ok_or_else(|| PerceusCodegenError::new("$json_parse_entry", "missing Result<JsonValue, String> layout"))?;
  let ok_idx = r_layout.resolve_variant_index(&EdnTag::new("ok"), None).unwrap_or(0) as i32;
  let err_idx = r_layout.resolve_variant_index(&EdnTag::new("err"), None).unwrap_or(1) as i32;
  let (err_addr, err_len) = env.registry.lookup_string(b"invalid JSON syntax");

  // Param 0: str_ptr; Locals: 1=state_box, 2=base, 3=s_len, 4=ok, 5=jv, 6=res_ptr, 7=end_pos
  let mut f = Function::new([(7, ValType::I32)]);

  f.instruction(&Instruction::I32Const(24));
  f.instruction(&Instruction::Call(io + FN_ALLOC));
  f.instruction(&Instruction::LocalTee(1));
  f.instruction(&Instruction::I32Const(24 << 16));
  f.instruction(&Instruction::I32Store(mem_i32(4)));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32Store(mem_i32(8)));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(12));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalSet(2));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalSet(3));

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::Call(plan.fn_json_parse_val));
  f.instruction(&Instruction::LocalTee(4));
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Load(mem_i32(12)));
    f.instruction(&Instruction::LocalSet(5));

    // Reject trailing non-whitespace tokens!
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::Call(plan.fn_json_skip_ws));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Ne);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::Call(io + FN_RC_DROP));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::LocalSet(4));
    }
    f.instruction(&Instruction::End);
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::Call(io + FN_FREE));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::Call(io + FN_RC_DROP));

  f.instruction(&Instruction::I32Const(r_layout.total_bytes));
  f.instruction(&Instruction::Call(io + FN_ALLOC));
  f.instruction(&Instruction::LocalTee(6));
  f.instruction(&Instruction::I32Const(r_layout.kind_and_size));
  f.instruction(&Instruction::I32Store(mem_i32(4)));

  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(ok_idx));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Store(mem_i32(16)));
  }
  f.instruction(&Instruction::Else);
  {
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(err_idx));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(err_addr));
    f.instruction(&Instruction::I32Const(err_len));
    f.instruction(&Instruction::Call(io + FN_STR_FROM_RODATA));
    f.instruction(&Instruction::I32Store(mem_i32(16)));
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::End);
  Ok(f)
}

// ---------------------------------------------------------------------------
// Cirru EDN AST Arena Parser & Monomorphized `DataShape` Decoders
// ---------------------------------------------------------------------------
//
// Arena header (48 bytes via `FN_ALLOC(48)`):
//   +8:  nodes_ptr     (array of 16-byte nodes `[kind, a, b, aux]`, starting at `nodes_ptr + 8`)
//        kind = 0: bare leaf at `(str_base + a, b)`
//        kind = 1: list with children `children[a .. a + b]`
//        kind = 2: unescaped quoted leaf at `(text_sb.buf + 12 + a, b)`
//   +12: nodes_len     (node count)
//   +16: nodes_cap     (node capacity)
//   +20: children_ptr  (array of `i32` child node indices, starting at `children_ptr + 8`)
//   +24: children_len  (reserved child slots, including obsolete slices)
//   +28: children_cap  (child index capacity)
//   +32: text_sb       (`$sb_new()` holding unescaped quoted token bytes)
//   +36: root_idx      (root node index)
//   +40: str_base      (`str_ptr + 12`)
//   +44: pos_scratch   (mutable byte cursor while parsing a line)

/// `$cirru_alloc_node(arena: i32, kind: i32, a: i32, b: i32) -> node_idx: i32`
fn build_fn_cirru_alloc_node(io: u32) -> Function {
  // Params: 0=arena, 1=kind, 2=a, 3=b
  // Locals: 4=len, 5=cap, 6=old_buf, 7=new_cap, 8=aligned, 9=new_buf, 10=slot
  let mut f = Function::new([(7, ValType::I32)]);
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(12)));
  f.instruction(&Instruction::LocalTee(4));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::LocalTee(5));
  f.instruction(&Instruction::I32GeU);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::LocalTee(7));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Const(8));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalTee(8));
    f.instruction(&Instruction::Call(io + FN_ALLOC));
    f.instruction(&Instruction::LocalSet(9));
    emit_store_str_header(&mut f, 9, 8, 4);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::LocalSet(6));

    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Const(8));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(8));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::Call(io + FN_FREE));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Store(mem_i32(16)));
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(4));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalTee(10));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Store(mem_i32(8)));

  f.instruction(&Instruction::LocalGet(10));
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Store(mem_i32(12)));

  f.instruction(&Instruction::LocalGet(10));
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Store(mem_i32(16)));

  f.instruction(&Instruction::LocalGet(10));
  f.instruction(&Instruction::I32Const(-1));
  f.instruction(&Instruction::I32Store(mem_i32(20)));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::I32Store(mem_i32(12)));

  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::End);
  f
}

/// Reserve the next child slot in a list's contiguous arena slice.
/// Each list with children owns a slice of `count.next_power_of_two()` slots.
/// At capacity the slice is copied into space twice its size, so appending
/// interleaved children allocates and copies a linear number of slots.
fn build_fn_cirru_push_child(io: u32) -> Function {
  // Params: 0=arena, 1=parent_idx
  // Locals: 2=p_slot, 3=start, 4=count, 5=c_len, 6=c_cap, 7=req, 8=new_cap, 9=aligned, 10=old_buf, 11=new_buf
  let mut f = Function::new([(10, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Const(4));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalTee(2));
  f.instruction(&Instruction::I32Load(mem_i32(12)));
  f.instruction(&Instruction::LocalSet(3));

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::LocalSet(4));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(24)));
  f.instruction(&Instruction::LocalSet(5));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(28)));
  f.instruction(&Instruction::LocalSet(6));

  // A count of zero or a power of two needs a new slice.
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Sub);
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::I32Eqz);
  f.instruction(&Instruction::If(BlockType::Empty));

  // Reserve max(1, 2 * count) slots at the end of the shared arena.
  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Eqz);
  f.instruction(&Instruction::Select);
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalTee(7));
  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::I32GtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::LocalTee(8));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::Select);
    f.instruction(&Instruction::LocalTee(8));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Const(15));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Const(-8));
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::LocalTee(9));
    f.instruction(&Instruction::Call(io + FN_ALLOC));
    f.instruction(&Instruction::LocalSet(11));
    emit_store_str_header(&mut f, 11, 9, 5);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_i32(20)));
    f.instruction(&Instruction::LocalSet(10));

    f.instruction(&Instruction::LocalGet(11));
    f.instruction(&Instruction::I32Const(8));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(10));
    f.instruction(&Instruction::I32Const(8));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

    f.instruction(&Instruction::LocalGet(10));
    f.instruction(&Instruction::Call(io + FN_FREE));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(11));
    f.instruction(&Instruction::I32Store(mem_i32(20)));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::I32Store(mem_i32(28)));
  }
  f.instruction(&Instruction::End);

  // Copy the old slice, then give the list the newly reserved range.
  {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_i32(20)));
    f.instruction(&Instruction::I32Const(8));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_i32(20)));
    f.instruction(&Instruction::I32Const(8));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);

    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::LocalSet(3));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Store(mem_i32(24)));
  }
  f.instruction(&Instruction::End);

  // Publish the active slice and actual child count.
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Store(mem_i32(12)));

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::I32Store(mem_i32(16)));

  // Return address of `children[start + count]`
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(20)));
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::I32Const(2));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::I32Const(8));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::End);
  f
}

/// `$cirru_parse_items(arena: i32, base: i32, line_end: i32, stop_char: i32, depth: i32) -> list_node_idx_or_neg1: i32`
/// Reads/updates cursor at `arena + 44`.
fn build_fn_cirru_parse_items(plan: &CodecModulePlan) -> Function {
  // Params: 0=arena, 1=base, 2=line_end, 3=stop_char, 4=depth
  // Locals: 5=list_idx, 6=pos, 7=b, 8=child_idx, 9=tok_start, 10=sb, 11=sb_start, 12=slot_addr
  let mut f = Function::new([(8, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(64));
  f.instruction(&Instruction::I32GtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(-1));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::Call(plan.fn_cirru_alloc_node));
  f.instruction(&Instruction::LocalSet(5));

  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    // Skip spaces
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_i32(44)));
    f.instruction(&Instruction::LocalSet(6));

    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load8U(mem_u8(0)));
      f.instruction(&Instruction::I32Const(b' ' as i32));
      f.instruction(&Instruction::I32Ne);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(6));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Store(mem_i32(44)));

    // End of line
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Const(b')' as i32));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(-1));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::Br(2));
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem_u8(0)));
    f.instruction(&Instruction::LocalSet(7));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(i32::from(b',')));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    // The root slot is available as a flag until parsing completes.
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Store(mem_i32(36)));
    f.instruction(&Instruction::End);

    // ')'
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(b')' as i32));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Const(b')' as i32));
      f.instruction(&Instruction::I32Ne);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(-1));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Store(mem_i32(44)));
      f.instruction(&Instruction::Br(2));
    }
    f.instruction(&Instruction::End);

    // '('
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(b'(' as i32));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Store(mem_i32(44)));

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(b')' as i32));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::Call(plan.fn_cirru_parse_items));
      f.instruction(&Instruction::LocalTee(8));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32LtS);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(-1));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::Call(plan.fn_cirru_push_child));
      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::I32Store(mem_i32(0)));
      f.instruction(&Instruction::Br(1));
    }
    f.instruction(&Instruction::End);

    // '$' followed by space or EOL -> tail list!
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(b'$' as i32));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::Else);
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load8U(mem_u8(1)));
      f.instruction(&Instruction::I32Const(b' ' as i32));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Store(mem_i32(44)));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::Call(plan.fn_cirru_parse_items));
        f.instruction(&Instruction::LocalTee(8));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32LtS);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::I32Const(-1));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::Call(plan.fn_cirru_push_child));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32Store(mem_i32(0)));

        // Record tail_idx in `aux` (`node + 20`) so indented blocks attach to `$` tail!
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32Store(mem_i32(20)));

        f.instruction(&Instruction::Br(3));
      }
      f.instruction(&Instruction::End);
    }
    f.instruction(&Instruction::End);

    // '"' -> quoted Cirru string token
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(b'"' as i32));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(32)));
      f.instruction(&Instruction::LocalTee(10));
      f.instruction(&Instruction::I32Load(mem_i32(12)));
      f.instruction(&Instruction::LocalSet(11));

      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(6));

      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::I32Const(-1));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load8U(mem_u8(0)));
        f.instruction(&Instruction::LocalSet(7));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(6));

        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(b'"' as i32));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::BrIf(1));

        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(b'\\' as i32));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32GeU);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::I32Const(-1));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::I32Load8U(mem_u8(0)));
          f.instruction(&Instruction::LocalSet(7));
          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalSet(6));

          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(b'n' as i32));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(10));
          f.instruction(&Instruction::I32Const(b'\n' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          f.instruction(&Instruction::Else);

          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(b't' as i32));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(10));
          f.instruction(&Instruction::I32Const(b'\t' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          f.instruction(&Instruction::Else);

          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(b'r' as i32));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(10));
          f.instruction(&Instruction::I32Const(b'\r' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          f.instruction(&Instruction::Else);

          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(b'"' as i32));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(b'\'' as i32));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::I32Or);
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(b'\\' as i32));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::I32Or);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(10));
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          f.instruction(&Instruction::Else);
          f.instruction(&Instruction::I32Const(-1));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::End);
          f.instruction(&Instruction::End);
          f.instruction(&Instruction::End);
        }
        f.instruction(&Instruction::Else);
        {
          f.instruction(&Instruction::LocalGet(10));
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
        }
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Store(mem_i32(44)));

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::LocalGet(10));
      f.instruction(&Instruction::I32Load(mem_i32(12)));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Sub);
      f.instruction(&Instruction::Call(plan.fn_cirru_alloc_node));
      f.instruction(&Instruction::LocalSet(8));

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::Call(plan.fn_cirru_push_child));
      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::I32Store(mem_i32(0)));
      f.instruction(&Instruction::Br(1));
    }
    f.instruction(&Instruction::End);

    // Bare token
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::LocalSet(9));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load8U(mem_u8(0)));
      f.instruction(&Instruction::LocalTee(7));
      f.instruction(&Instruction::I32Const(b' ' as i32));
      f.instruction(&Instruction::I32Eq);
      for delim in *b"()\"" {
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(delim as i32));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::I32Or);
      }
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(6));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Store(mem_i32(44)));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::Call(plan.fn_cirru_alloc_node));
    f.instruction(&Instruction::LocalSet(8));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::Call(plan.fn_cirru_push_child));
    f.instruction(&Instruction::LocalSet(12));
    f.instruction(&Instruction::LocalGet(12));
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::I32Store(mem_i32(0)));

    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::End);
  f
}

/// Append a fully parsed form, splicing comma lists into their enclosing list.
fn build_fn_cirru_append_form(plan: &CodecModulePlan) -> Function {
  // Params: 0=arena, 1=destination, 2=form
  let mut f = Function::new([(11, ValType::I32)]);
  let slot = 3;
  let leaf = 4;
  let ptr = 5;
  let len = 6;
  let start = 7;
  let count = 8;
  let index = 9;
  let splice = 10;
  let child = 11;
  let child_slot = 12;
  let destination = 13;
  emit_cirru_load_leaf_ptr_len(&mut f, 0, 2, slot, leaf, ptr, len);
  f.instruction(&Instruction::LocalGet(leaf));
  f.instruction(&Instruction::If(BlockType::Empty));
  emit_bytes_eq_const(&mut f, ptr, len, b",");
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::LocalGet(leaf));
  f.instruction(&Instruction::I32Eqz);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(slot));
  f.instruction(&Instruction::I32Load(mem_i32(12)));
  f.instruction(&Instruction::LocalSet(start));
  f.instruction(&Instruction::LocalGet(slot));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::LocalTee(count));
  f.instruction(&Instruction::If(BlockType::Empty));
  emit_cirru_child_address(&mut f, 0, start, index, false);
  f.instruction(&Instruction::I32Load(mem_i32(0)));
  f.instruction(&Instruction::LocalSet(child));
  emit_cirru_load_leaf_ptr_len(&mut f, 0, child, child_slot, leaf, ptr, len);
  f.instruction(&Instruction::LocalGet(leaf));
  f.instruction(&Instruction::If(BlockType::Empty));
  emit_bytes_eq_const(&mut f, ptr, len, b",");
  f.instruction(&Instruction::LocalSet(splice));
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(splice));
  f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::LocalSet(index));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::Else);
  // Reset the count. The first append reserves a fresh slice, leaving the
  // previous one intact while its children are traversed.
  f.instruction(&Instruction::LocalGet(slot));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32Store(mem_i32(16)));
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::LocalSet(destination));

  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(index));
  f.instruction(&Instruction::LocalGet(count));
  f.instruction(&Instruction::I32GeU);
  f.instruction(&Instruction::BrIf(1));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::LocalGet(destination));
  emit_cirru_child_address(&mut f, 0, start, index, false);
  f.instruction(&Instruction::I32Load(mem_i32(0)));
  f.instruction(&Instruction::Call(plan.fn_cirru_append_form));
  f.instruction(&Instruction::LocalGet(index));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalSet(index));
  f.instruction(&Instruction::Br(0));
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::LocalGet(splice));
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::Call(plan.fn_cirru_push_child));
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Store(mem_i32(0)));
  f.instruction(&Instruction::End);
  f
}

/// `$cirru_free_arena(arena: i32)`
fn build_fn_cirru_free_arena(plan: &CodecModulePlan, io: u32) -> Function {
  let mut f = Function::new([]);
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Eqz);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::Call(io + FN_FREE));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(20)));
  f.instruction(&Instruction::Call(io + FN_FREE));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(32)));
  f.instruction(&Instruction::Call(plan.fn_sb_free));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::Call(io + FN_FREE));
  f.instruction(&Instruction::End);
  f
}

/// `$cirru_parse(str_ptr: i32) -> arena_ptr_or_0: i32` (borrows `str_ptr`; caller drops `str_ptr`).
fn build_fn_cirru_parse(plan: &CodecModulePlan, io: u32) -> Function {
  // Param 0: str_ptr
  // Locals:
  // 1=arena, 2=base, 3=s_len, 4=pos, 5=line_start, 6=line_end, 7=indent,
  // 8=stack_buf, 9=sp, 10=top_stmt, 11=line_node, 12=attach_node, 13=tmp, 14=c0, 15=is_leaf, 16=token_ptr, 17=token_len
  let mut f = Function::new([(17, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(12));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalSet(2));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalSet(3));

  // Allocate arena (48 bytes), initial nodes (32 * 16 + 8 = 520 bytes), initial children (64 * 4 + 8 = 264 bytes), text_sb, and indent stack (520 bytes)
  f.instruction(&Instruction::I32Const(48));
  f.instruction(&Instruction::Call(io + FN_ALLOC));
  f.instruction(&Instruction::LocalTee(1));
  f.instruction(&Instruction::I32Const(48 << 16));
  f.instruction(&Instruction::I32Store(mem_i32(4)));

  f.instruction(&Instruction::I32Const(520));
  f.instruction(&Instruction::Call(io + FN_ALLOC));
  f.instruction(&Instruction::LocalTee(13));
  f.instruction(&Instruction::I32Const((520 << 16) | DESC_STRING));
  f.instruction(&Instruction::I32Store(mem_i32(4)));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::LocalGet(13));
  f.instruction(&Instruction::I32Store(mem_i32(8)));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32Store(mem_i32(12)));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Const(32));
  f.instruction(&Instruction::I32Store(mem_i32(16)));

  f.instruction(&Instruction::I32Const(264));
  f.instruction(&Instruction::Call(io + FN_ALLOC));
  f.instruction(&Instruction::LocalTee(13));
  f.instruction(&Instruction::I32Const((264 << 16) | DESC_STRING));
  f.instruction(&Instruction::I32Store(mem_i32(4)));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::LocalGet(13));
  f.instruction(&Instruction::I32Store(mem_i32(20)));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32Store(mem_i32(24)));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Const(64));
  f.instruction(&Instruction::I32Store(mem_i32(28)));

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::Call(plan.fn_sb_new));
  f.instruction(&Instruction::I32Store(mem_i32(32)));

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Store(mem_i32(40)));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32Store(mem_i32(36)));

  f.instruction(&Instruction::I32Const(520));
  f.instruction(&Instruction::Call(io + FN_ALLOC));
  f.instruction(&Instruction::LocalTee(8));
  f.instruction(&Instruction::I32Const(520 << 16));
  f.instruction(&Instruction::I32Store(mem_i32(4)));

  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(9));
  f.instruction(&Instruction::I32Const(-1));
  f.instruction(&Instruction::LocalSet(10));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(4));

  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    // Find line_start..line_end (stripping trailing \r)
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalSet(5));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load8U(mem_u8(0)));
      f.instruction(&Instruction::I32Const(b'\n' as i32));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(4));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalSet(6));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32LtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(4));
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::I32Load8U(mem_u8(0)));
    f.instruction(&Instruction::I32Const(b'\r' as i32));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::LocalSet(6));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    // Count leading spaces -> `indent`
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(7));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load8U(mem_u8(0)));
      f.instruction(&Instruction::I32Const(b' ' as i32));
      f.instruction(&Instruction::I32Ne);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(7));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    // Skip blank lines and `;` comment lines
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32LtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load8U(mem_u8(0)));
      f.instruction(&Instruction::I32Const(b';' as i32));
      f.instruction(&Instruction::I32Ne);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        // Odd indentation or tab indentation is a Cirru syntax error
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32And);
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load8U(mem_u8(0)));
        f.instruction(&Instruction::I32Const(b'\t' as i32));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::I32Or);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::Call(io + FN_FREE));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::Call(plan.fn_cirru_free_arena));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Store(mem_i32(44)));

        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Call(plan.fn_cirru_parse_items));
        f.instruction(&Instruction::LocalTee(11));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32LtS);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::Call(io + FN_FREE));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::Call(plan.fn_cirru_free_arena));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        // Pop stack while `sp > 0 && stack[sp - 1].indent >= indent`
        f.instruction(&Instruction::Block(BlockType::Empty));
        f.instruction(&Instruction::Loop(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::I32Eqz);
          f.instruction(&Instruction::BrIf(1));

          f.instruction(&Instruction::LocalGet(8));
          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Sub);
          f.instruction(&Instruction::I32Const(3));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::I32Load(mem_i32(8)));
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32LtS);
          f.instruction(&Instruction::BrIf(1));

          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Sub);
          f.instruction(&Instruction::LocalSet(9));
          f.instruction(&Instruction::Br(0));
        }
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
          // Must be indent == 0 and first top-level statement
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::I32Ne);
          f.instruction(&Instruction::LocalGet(10));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::I32GeS);
          f.instruction(&Instruction::I32Or);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(8));
          f.instruction(&Instruction::Call(io + FN_FREE));
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::Call(plan.fn_cirru_free_arena));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::LocalGet(11));
          f.instruction(&Instruction::LocalSet(10));
        }
        f.instruction(&Instruction::Else);
        {
          // Attach `line_node` to `stack[sp - 1].attach_node`
          f.instruction(&Instruction::LocalGet(8));
          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Sub);
          f.instruction(&Instruction::I32Const(3));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::I32Load(mem_i32(12)));
          f.instruction(&Instruction::LocalSet(12));

          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::LocalGet(12));
          f.instruction(&Instruction::Call(plan.fn_cirru_push_child));
          f.instruction(&Instruction::LocalGet(11));
          f.instruction(&Instruction::I32Store(mem_i32(0)));
        }
        f.instruction(&Instruction::End);

        // Push `(indent, tail_or_line_node)` onto indent stack if `sp < 64`
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Const(64));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::Call(io + FN_FREE));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::Call(plan.fn_cirru_free_arena));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(20)));
        f.instruction(&Instruction::LocalTee(12));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32LtS);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::LocalSet(12));
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Const(3));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalTee(13));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Store(mem_i32(8)));
        f.instruction(&Instruction::LocalGet(13));
        f.instruction(&Instruction::LocalGet(12));
        f.instruction(&Instruction::I32Store(mem_i32(12)));

        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(9));
      }
      f.instruction(&Instruction::End);
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(8));
  f.instruction(&Instruction::Call(io + FN_FREE));

  // Empty document -> error!
  f.instruction(&Instruction::LocalGet(10));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32LtS);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::Call(plan.fn_cirru_free_arena));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(36)));
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::Call(plan.fn_cirru_alloc_node));
  f.instruction(&Instruction::LocalSet(11));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::LocalGet(11));
  f.instruction(&Instruction::LocalGet(10));
  f.instruction(&Instruction::Call(plan.fn_cirru_append_form));

  emit_cirru_load_leaf_ptr_len(&mut f, 1, 11, 13, 15, 16, 17);
  f.instruction(&Instruction::LocalGet(13));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Ne);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::Call(plan.fn_cirru_free_arena));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::LocalGet(13));
  f.instruction(&Instruction::I32Load(mem_i32(12)));
  f.instruction(&Instruction::LocalSet(12));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(14));
  emit_cirru_child_address(&mut f, 1, 12, 14, false);
  f.instruction(&Instruction::I32Load(mem_i32(0)));
  f.instruction(&Instruction::LocalSet(10));
  f.instruction(&Instruction::End);

  // Normalize `top_stmt` (`local 10`):
  // 1) Unwrap a parenthesized expression or a bare scalar, preserving empty EDN collections and buffers.
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalGet(10));
  f.instruction(&Instruction::I32Const(4));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalTee(13));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Load(mem_i32(20)));
    f.instruction(&Instruction::LocalGet(13));
    f.instruction(&Instruction::I32Load(mem_i32(12)));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::LocalSet(14));
    emit_cirru_load_leaf_ptr_len(&mut f, 1, 14, 13, 15, 16, 17);
    f.instruction(&Instruction::LocalGet(15));
    f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
    emit_bytes_eq_const(&mut f, 16, 17, b"[]");
    for marker in [b"#{}".as_slice(), b"{}".as_slice(), b"buf".as_slice()] {
      emit_bytes_eq_const(&mut f, 16, 17, marker);
      f.instruction(&Instruction::I32Or);
    }
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(14));
    f.instruction(&Instruction::LocalSet(10));
    f.instruction(&Instruction::End);
  }
  f.instruction(&Instruction::End);

  // 2) If `top_stmt` is a 2-element list `(do <expr>)`, unwrap `<expr>`.
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalGet(10));
  f.instruction(&Instruction::I32Const(4));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalTee(13));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::LocalGet(13));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::I32Const(2));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Load(mem_i32(20)));
    f.instruction(&Instruction::LocalGet(13));
    f.instruction(&Instruction::I32Load(mem_i32(12)));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::LocalSet(14));

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(14));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalTee(14));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Ne);
    f.instruction(&Instruction::LocalGet(14));
    f.instruction(&Instruction::I32Load(mem_i32(16)));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      // Load leaf ptr for `c0`
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Load(mem_i32(40)));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Load(mem_i32(32)));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::I32Const(12));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(14));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::Select);
      f.instruction(&Instruction::LocalGet(14));
      f.instruction(&Instruction::I32Load(mem_i32(12)));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalTee(14));
      f.instruction(&Instruction::I32Load8U(mem_u8(0)));
      f.instruction(&Instruction::I32Const(b'd' as i32));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::LocalGet(14));
      f.instruction(&Instruction::I32Load8U(mem_u8(1)));
      f.instruction(&Instruction::I32Const(b'o' as i32));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::I32And);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Load(mem_i32(20)));
        f.instruction(&Instruction::LocalGet(13));
        f.instruction(&Instruction::I32Load(mem_i32(12)));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(10));
      }
      f.instruction(&Instruction::End);
    }
    f.instruction(&Instruction::End);
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::LocalGet(10));
  f.instruction(&Instruction::I32Store(mem_i32(36)));

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::End);
  f
}

// Helpers for inspecting Cirru AST arena nodes inside WASM functions:
fn emit_cirru_load_leaf_ptr_len(f: &mut Function, arena: u32, node_idx: u32, slot: u32, is_leaf: u32, ptr: u32, len: u32) {
  f.instruction(&Instruction::LocalGet(arena));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalGet(node_idx));
  f.instruction(&Instruction::I32Const(4));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalTee(slot));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Ne);
  f.instruction(&Instruction::LocalTee(is_leaf));
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(arena));
    f.instruction(&Instruction::I32Load(mem_i32(40)));
    f.instruction(&Instruction::LocalGet(arena));
    f.instruction(&Instruction::I32Load(mem_i32(32)));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::I32Const(12));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(slot));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::Select);
    f.instruction(&Instruction::LocalGet(slot));
    f.instruction(&Instruction::I32Load(mem_i32(12)));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(ptr));

    f.instruction(&Instruction::LocalGet(slot));
    f.instruction(&Instruction::I32Load(mem_i32(16)));
    f.instruction(&Instruction::LocalSet(len));
  }
  f.instruction(&Instruction::End);
}

fn emit_cirru_child_address(f: &mut Function, arena: u32, start: u32, index: u32, skip_head: bool) {
  f.instruction(&Instruction::LocalGet(arena));
  f.instruction(&Instruction::I32Load(mem_i32(20)));
  f.instruction(&Instruction::LocalGet(start));
  f.instruction(&Instruction::LocalGet(index));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::I32Const(2));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::I32Const(if skip_head { 12 } else { 8 }));
  f.instruction(&Instruction::I32Add);
}

fn build_fn_cirru_same_form(recurse: u32, parse_number: u32) -> Function {
  // The ordered syntax distinguishes source records whose field order was
  // erased by decoding into a nominal layout.
  // Param 3 points to the decoder's scratch box. Its payload is already
  // released when this comparison is used.
  let mut f = Function::new([(9, ValType::I32)]);
  let left_slot = 4;
  let left_leaf = 5;
  let left = 6;
  let left_len = 7;
  let right_slot = 8;
  let right_leaf = 9;
  let right = 10;
  let right_len = 11;
  let index = 12;
  emit_cirru_load_leaf_ptr_len(&mut f, 0, 1, left_slot, left_leaf, left, left_len);
  emit_cirru_load_leaf_ptr_len(&mut f, 0, 2, right_slot, right_leaf, right, right_len);

  let fail_if = |f: &mut Function| {
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);
  };
  f.instruction(&Instruction::LocalGet(left_leaf));
  f.instruction(&Instruction::LocalGet(right_leaf));
  f.instruction(&Instruction::I32Ne);
  fail_if(&mut f);

  f.instruction(&Instruction::LocalGet(left_leaf));
  f.instruction(&Instruction::If(BlockType::Empty));
  for (ptr, len, offset) in [(left, left_len, 8), (right, right_len, 16)] {
    f.instruction(&Instruction::LocalGet(ptr));
    f.instruction(&Instruction::LocalGet(len));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(offset));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::Call(parse_number));
  }
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::If(BlockType::Empty));
  for offset in [8, 16] {
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::F64Load(mem_f64(offset)));
  }
  f.instruction(&Instruction::F64Eq);
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(left_leaf));
  f.instruction(&Instruction::I32Eqz);
  f.instruction(&Instruction::If(BlockType::Empty));
  for (slot, start, count) in [(left_slot, left, left_len), (right_slot, right, right_len)] {
    f.instruction(&Instruction::LocalGet(slot));
    f.instruction(&Instruction::I32Load(mem_i32(12)));
    f.instruction(&Instruction::LocalSet(start));
    f.instruction(&Instruction::LocalGet(slot));
    f.instruction(&Instruction::I32Load(mem_i32(16)));
    f.instruction(&Instruction::LocalSet(count));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::LocalGet(left_len));
  f.instruction(&Instruction::LocalGet(right_len));
  f.instruction(&Instruction::I32Ne);
  fail_if(&mut f);

  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(index));
  f.instruction(&Instruction::LocalGet(left_len));
  f.instruction(&Instruction::I32GeU);
  f.instruction(&Instruction::BrIf(1));
  f.instruction(&Instruction::LocalGet(left_leaf));
  f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
  for ptr in [left, right] {
    f.instruction(&Instruction::LocalGet(ptr));
    f.instruction(&Instruction::LocalGet(index));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem_u8(0)));
  }
  f.instruction(&Instruction::I32Ne);
  f.instruction(&Instruction::Else);
  f.instruction(&Instruction::LocalGet(0));
  for start in [left, right] {
    emit_cirru_child_address(&mut f, 0, start, index, false);
    f.instruction(&Instruction::I32Load(mem_i32(0)));
  }
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::Call(recurse));
  f.instruction(&Instruction::I32Eqz);
  f.instruction(&Instruction::End);
  fail_if(&mut f);
  f.instruction(&Instruction::LocalGet(index));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalSet(index));
  f.instruction(&Instruction::Br(0));
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::End);
  f
}

/// Select the last occurrence of a repeated source key before decoding its value.
fn build_fn_cirru_has_later_key(same_form: u32) -> Function {
  // Params: 0=arena, 1=pair list start, 2=pair list count, 3=pair index, 4=scratch box
  let mut f = Function::new([(4, ValType::I32)]);
  let current_key = 5;
  let pair = 6;
  let slot = 7;
  let pair_start = 8;
  let emit_pair_slot = |f: &mut Function| {
    emit_cirru_child_address(f, 0, 1, 3, false);
    f.instruction(&Instruction::I32Load(mem_i32(0)));
    f.instruction(&Instruction::LocalSet(pair));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(pair));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
  };
  let emit_pair_key = |f: &mut Function| {
    f.instruction(&Instruction::LocalGet(slot));
    f.instruction(&Instruction::I32Load(mem_i32(12)));
    f.instruction(&Instruction::LocalSet(pair_start));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_i32(20)));
    f.instruction(&Instruction::LocalGet(pair_start));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load(mem_i32(8)));
  };
  emit_pair_slot(&mut f);
  f.instruction(&Instruction::LocalSet(slot));
  emit_pair_key(&mut f);
  f.instruction(&Instruction::LocalSet(current_key));

  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalTee(3));
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32GeU);
  f.instruction(&Instruction::BrIf(1));
  emit_pair_slot(&mut f);
  f.instruction(&Instruction::LocalTee(slot));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::LocalGet(slot));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::I32Const(2));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::LocalGet(current_key));
  emit_pair_key(&mut f);
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::Call(same_form));
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::Br(0));
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::End);
  f
}

fn emit_bytes_eq_const(f: &mut Function, ptr: u32, len: u32, expected: &[u8]) {
  f.instruction(&Instruction::LocalGet(len));
  f.instruction(&Instruction::I32Const(expected.len() as i32));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
  f.instruction(&Instruction::I32Const(1));
  for (i, &b) in expected.iter().enumerate() {
    f.instruction(&Instruction::LocalGet(ptr));
    f.instruction(&Instruction::I32Load8U(mem_u8(i as u64)));
    f.instruction(&Instruction::I32Const(b as i32));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32And);
  }
  f.instruction(&Instruction::Else);
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::End);
}

/// `$edn_parse_ev_node(arena: i32, node_idx: i32, out_box: i32) -> ok: i32`
fn build_fn_edn_parse_ev_node(plan: &CodecModulePlan, env: &CompileEnv<'_>) -> Result<Function, PerceusCodegenError> {
  let io = env.import_offset;
  let ev_ty = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/EdnValue"), Arc::new(Vec::new()));
  let layout = env
    .registry
    .lookup_enum_spec(None, &ev_ty, None)
    .ok_or_else(|| PerceusCodegenError::new("$edn_parse_ev_node", "missing EdnValue layout"))?;
  let v_nil = layout.resolve_variant_index(&EdnTag::new("nil"), None).unwrap_or(0) as i32;
  let v_bool = layout.resolve_variant_index(&EdnTag::new("bool"), None).unwrap_or(1) as i32;
  let v_num = layout.resolve_variant_index(&EdnTag::new("number"), None).unwrap_or(2) as i32;
  let v_str = layout.resolve_variant_index(&EdnTag::new("string"), None).unwrap_or(3) as i32;
  let v_sym = layout.resolve_variant_index(&EdnTag::new("symbol"), None).unwrap_or(4) as i32;
  let v_tag = layout.resolve_variant_index(&EdnTag::new("tag"), None).unwrap_or(5) as i32;
  let v_list = layout.resolve_variant_index(&EdnTag::new("list"), None).unwrap_or(6) as i32;
  let v_set = layout.resolve_variant_index(&EdnTag::new("set"), None).unwrap_or(7) as i32;
  let v_map = layout.resolve_variant_index(&EdnTag::new("map"), None).unwrap_or(8) as i32;

  // Params: 0=arena, 1=node_idx, 2=out_box
  // Locals: 3=slot, 4=is_leaf, 5=ptr, 6=len, 7=ev, 8=s_ptr, 9=coll, 10=c_start, 11=c_count, 12=i, 13=child_idx, 14=kv_k, 15=kv_v, 16=pair_slot, 17=j, 18=found
  let mut f = Function::new([(16, ValType::I32)]);

  emit_cirru_load_leaf_ptr_len(&mut f, 0, 1, 3, 4, 5, 6);

  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    // nil
    emit_bytes_eq_const(&mut f, 5, 6, b"nil");
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(layout.total_bytes));
    f.instruction(&Instruction::Call(io + FN_ALLOC));
    f.instruction(&Instruction::LocalTee(7));
    f.instruction(&Instruction::I32Const(layout.kind_and_size));
    f.instruction(&Instruction::I32Store(mem_i32(4)));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(v_nil));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    // true / false
    for (lit, bval) in [(b"true".as_slice(), 1), (b"false".as_slice(), 0)] {
      emit_bytes_eq_const(&mut f, 5, 6, lit);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(layout.total_bytes));
      f.instruction(&Instruction::Call(io + FN_ALLOC));
      f.instruction(&Instruction::LocalTee(7));
      f.instruction(&Instruction::I32Const(layout.kind_and_size));
      f.instruction(&Instruction::I32Store(mem_i32(4)));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(v_bool));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(bval));
      f.instruction(&Instruction::I32Store(mem_i32(16)));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);
    }

    // |string, :tag, 'symbol
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      for (prefix, v_idx, min_len) in [(b'|', v_str, 1), (b':', v_tag, 2), (b'\'', v_sym, 2)] {
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Load8U(mem_u8(0)));
        f.instruction(&Instruction::I32Const(prefix as i32));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Const(min_len));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::I32And);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
          // Copy `(ptr + 1, len - 1)` into fresh `DESC_STRING`
          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Sub);
          f.instruction(&Instruction::LocalTee(12));
          f.instruction(&Instruction::I32Const(19));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::I32Const(-8));
          f.instruction(&Instruction::I32And);
          f.instruction(&Instruction::LocalTee(13));
          f.instruction(&Instruction::Call(io + FN_ALLOC));
          f.instruction(&Instruction::LocalSet(8));
          emit_store_str_header(&mut f, 8, 13, 12);

          f.instruction(&Instruction::LocalGet(12));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::I32GtU);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(8));
          f.instruction(&Instruction::I32Const(12));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalGet(5));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalGet(12));
          f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::I32Const(layout.total_bytes));
          f.instruction(&Instruction::Call(io + FN_ALLOC));
          f.instruction(&Instruction::LocalTee(7));
          f.instruction(&Instruction::I32Const(layout.kind_and_size));
          f.instruction(&Instruction::I32Store(mem_i32(4)));
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(v_idx));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::LocalGet(8));
          f.instruction(&Instruction::I32Store(mem_i32(16)));

          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::Return);
        }
        f.instruction(&Instruction::End);
      }
    }
    f.instruction(&Instruction::End);

    // EdnValue admits finite numbers only. Typed Number may also hold IEEE specials.
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::Call(plan.fn_parse_edn_number));
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::F64Load(mem_f64(16)));
      f.instruction(&Instruction::F64Abs);
      f.instruction(&Instruction::F64Const(Ieee64::from(f64::INFINITY)));
      f.instruction(&Instruction::F64Lt);
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::I32Const(layout.total_bytes));
      f.instruction(&Instruction::Call(io + FN_ALLOC));
      f.instruction(&Instruction::LocalTee(7));
      f.instruction(&Instruction::I32Const(layout.kind_and_size));
      f.instruction(&Instruction::I32Store(mem_i32(4)));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(v_num));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::F64Load(mem_f64(16)));
      f.instruction(&Instruction::F64Store(mem_f64(16)));

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::Return);
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // List node: inspect head leaf `children[c_start]`
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Load(mem_i32(12)));
  f.instruction(&Instruction::LocalSet(10));
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::LocalTee(11));
  f.instruction(&Instruction::I32Eqz);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(20)));
  f.instruction(&Instruction::LocalGet(10));
  f.instruction(&Instruction::I32Const(2));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalSet(13));

  emit_cirru_load_leaf_ptr_len(&mut f, 0, 13, 16, 4, 5, 6);
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Eqz);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  // `[]` -> :list
  emit_bytes_eq_const(&mut f, 5, 6, b"[]");
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::Call(io + FN_ALLOC));
    f.instruction(&Instruction::LocalTee(9));
    f.instruction(&Instruction::I32Const((16 << 16) | DESC_LIST_HEAP));
    f.instruction(&Instruction::I32Store(mem_i32(4)));
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32Store(mem_i32(12)));

    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::LocalSet(12));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(12));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(20)));
      f.instruction(&Instruction::LocalGet(10));
      f.instruction(&Instruction::LocalGet(12));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(13));

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(13));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::Call(plan.fn_edn_parse_ev_node));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(9));
      f.instruction(&Instruction::Call(io + FN_RC_DROP));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(14));

      f.instruction(&Instruction::LocalGet(9));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(17));
      f.instruction(&Instruction::LocalGet(9));
      f.instruction(&Instruction::I32Const(DESC_LIST_HEAP));
      f.instruction(&Instruction::Call(io + FN_LIST_PREPARE_APPEND));
      f.instruction(&Instruction::LocalTee(9));
      f.instruction(&Instruction::LocalGet(17));
      f.instruction(&Instruction::I32Const(3));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(14));
      f.instruction(&Instruction::I32Store(mem_i32(16)));

      f.instruction(&Instruction::LocalGet(12));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(12));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::I32Const(layout.total_bytes));
    f.instruction(&Instruction::Call(io + FN_ALLOC));
    f.instruction(&Instruction::LocalTee(7));
    f.instruction(&Instruction::I32Const(layout.kind_and_size));
    f.instruction(&Instruction::I32Store(mem_i32(4)));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(v_list));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Store(mem_i32(16)));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // `#{}` -> :set
  emit_bytes_eq_const(&mut f, 5, 6, b"#{}");
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::Call(io + FN_ALLOC));
    f.instruction(&Instruction::LocalTee(9));
    f.instruction(&Instruction::I32Const((16 << 16) | DESC_SET_HEAP));
    f.instruction(&Instruction::I32Store(mem_i32(4)));
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32Store(mem_i32(12)));

    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::LocalSet(12));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(12));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(20)));
      f.instruction(&Instruction::LocalGet(10));
      f.instruction(&Instruction::LocalGet(12));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(13));

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(13));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::Call(plan.fn_edn_parse_ev_node));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(9));
      f.instruction(&Instruction::Call(io + FN_RC_DROP));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(14));

      // Deduplicate in set `9`
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::LocalSet(18));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::LocalSet(17));
      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(17));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));

        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::LocalGet(17));
        f.instruction(&Instruction::I32Const(3));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(16)));
        f.instruction(&Instruction::LocalGet(14));
        f.instruction(&Instruction::Call(plan.fn_edn_eq));
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::LocalSet(18));
        f.instruction(&Instruction::Br(2));
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(17));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(17));
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(18));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(14));
      f.instruction(&Instruction::Call(io + FN_RC_DROP));
      f.instruction(&Instruction::Else);
      f.instruction(&Instruction::LocalGet(9));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(17));
      f.instruction(&Instruction::LocalGet(9));
      f.instruction(&Instruction::I32Const(DESC_SET_HEAP));
      f.instruction(&Instruction::Call(io + FN_LIST_PREPARE_APPEND));
      f.instruction(&Instruction::LocalTee(9));
      f.instruction(&Instruction::LocalGet(17));
      f.instruction(&Instruction::I32Const(3));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(14));
      f.instruction(&Instruction::I32Store(mem_i32(16)));
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(12));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(12));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::I32Const(layout.total_bytes));
    f.instruction(&Instruction::Call(io + FN_ALLOC));
    f.instruction(&Instruction::LocalTee(7));
    f.instruction(&Instruction::I32Const(layout.kind_and_size));
    f.instruction(&Instruction::I32Store(mem_i32(4)));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(v_set));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Store(mem_i32(16)));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // `{}` -> :map
  emit_bytes_eq_const(&mut f, 5, 6, b"{}");
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    let m_desc = map_desc_id(true, true);
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::Call(io + FN_ALLOC));
    f.instruction(&Instruction::LocalTee(9));
    f.instruction(&Instruction::I32Const((16 << 16) | (m_desc & 0xFFFF)));
    f.instruction(&Instruction::I32Store(mem_i32(4)));
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32Store(mem_i32(12)));

    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::LocalSet(12));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(12));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(20)));
      f.instruction(&Instruction::LocalGet(10));
      f.instruction(&Instruction::LocalGet(12));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(13));

      // Pair must be a 2-element list `(k v)`
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(13));
      f.instruction(&Instruction::I32Const(4));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalTee(16));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Ne);
      f.instruction(&Instruction::LocalGet(16));
      f.instruction(&Instruction::I32Load(mem_i32(16)));
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Ne);
      f.instruction(&Instruction::I32Or);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(9));
      f.instruction(&Instruction::Call(io + FN_RC_DROP));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      // Decode k
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(20)));
      f.instruction(&Instruction::LocalGet(16));
      f.instruction(&Instruction::I32Load(mem_i32(12)));
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::Call(plan.fn_edn_parse_ev_node));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(9));
      f.instruction(&Instruction::Call(io + FN_RC_DROP));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(14));

      // Decode v
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(20)));
      f.instruction(&Instruction::LocalGet(16));
      f.instruction(&Instruction::I32Load(mem_i32(12)));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::Call(plan.fn_edn_parse_ev_node));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(14));
      f.instruction(&Instruction::Call(io + FN_RC_DROP));
      f.instruction(&Instruction::LocalGet(9));
      f.instruction(&Instruction::Call(io + FN_RC_DROP));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(15));

      // Find/insert in map `9`
      f.instruction(&Instruction::I32Const(-1));
      f.instruction(&Instruction::LocalSet(18));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::LocalSet(17));
      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(17));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));

        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::LocalGet(17));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(16)));
        f.instruction(&Instruction::LocalGet(14));
        f.instruction(&Instruction::Call(plan.fn_edn_eq));
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(17));
        f.instruction(&Instruction::LocalSet(18));
        f.instruction(&Instruction::Br(2));
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(17));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(17));
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(18));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32GeS);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::LocalGet(18));
        f.instruction(&Instruction::I32Const(m_desc));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Call(io + FN_MAP_PREPARE_OVERWRITE));
        f.instruction(&Instruction::LocalTee(9));
        f.instruction(&Instruction::LocalGet(18));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalTee(17));
        f.instruction(&Instruction::LocalGet(14));
        f.instruction(&Instruction::I32Store(mem_i32(16)));
        f.instruction(&Instruction::LocalGet(17));
        f.instruction(&Instruction::LocalGet(15));
        f.instruction(&Instruction::I32Store(mem_i32(24)));
      }
      f.instruction(&Instruction::Else);
      {
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(17));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Const(m_desc));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Call(io + FN_MAP_PREPARE_INSERT));
        f.instruction(&Instruction::LocalTee(9));
        f.instruction(&Instruction::LocalGet(17));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalTee(17));
        f.instruction(&Instruction::LocalGet(14));
        f.instruction(&Instruction::I32Store(mem_i32(16)));
        f.instruction(&Instruction::LocalGet(17));
        f.instruction(&Instruction::LocalGet(15));
        f.instruction(&Instruction::I32Store(mem_i32(24)));
      }
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(12));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(12));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::I32Const(layout.total_bytes));
    f.instruction(&Instruction::Call(io + FN_ALLOC));
    f.instruction(&Instruction::LocalTee(7));
    f.instruction(&Instruction::I32Const(layout.kind_and_size));
    f.instruction(&Instruction::I32Store(mem_i32(4)));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(v_map));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Store(mem_i32(16)));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::End);
  Ok(f)
}

fn build_fn_edn_parse_ev_entry(plan: &CodecModulePlan, env: &CompileEnv<'_>) -> Result<Function, PerceusCodegenError> {
  let ev_ty = Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("calcit.core/EdnValue"),
    Arc::new(Vec::new()),
  ));
  build_cirru_try_entry_wrapper(
    plan,
    env,
    &ev_ty,
    plan.fn_edn_parse_ev_node,
    b"invalid Cirru EDN syntax",
    b"invalid Cirru EDN syntax",
  )
}

fn build_cirru_try_entry_wrapper(
  plan: &CodecModulePlan,
  env: &CompileEnv<'_>,
  ok_ty: &Arc<CalcitTypeAnnotation>,
  root_decode_fn: u32,
  syntax_err_lit: &[u8],
  shape_err_lit: &[u8],
) -> Result<Function, PerceusCodegenError> {
  let io = env.import_offset;
  let res_ty = result_str_err_type(ok_ty.clone());
  let r_layout = env
    .registry
    .lookup_enum_spec(None, res_ty.as_ref(), None)
    .ok_or_else(|| PerceusCodegenError::new("$edn_entry", format!("missing Result layout for `{ok_ty:?}`")))?;
  let ok_idx = r_layout.resolve_variant_index(&EdnTag::new("ok"), None).unwrap_or(0) as i32;
  let err_idx = r_layout.resolve_variant_index(&EdnTag::new("err"), None).unwrap_or(1) as i32;
  let ok_vt = wasm_val_type(ok_ty.as_ref());
  let (syn_addr, syn_len) = env.registry.lookup_string(syntax_err_lit);
  let (shp_addr, shp_len) = env.registry.lookup_string(shape_err_lit);

  // Param 0: str_ptr; Locals: 1=arena, 2=out_box, 3=ok, 4=res_ptr, 5=val_i32, 6=sb, 7=plen, 8=idx_v, 9=div, 10=started, 11=val_f64
  let mut f = Function::new([(10, ValType::I32), (1, ValType::F64)]);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::Call(plan.fn_cirru_parse));
  f.instruction(&Instruction::LocalTee(1));
  f.instruction(&Instruction::I32Eqz);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::Call(io + FN_RC_DROP));

    f.instruction(&Instruction::I32Const(r_layout.total_bytes));
    f.instruction(&Instruction::Call(io + FN_ALLOC));
    f.instruction(&Instruction::LocalTee(4));
    f.instruction(&Instruction::I32Const(r_layout.kind_and_size));
    f.instruction(&Instruction::I32Store(mem_i32(4)));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(err_idx));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(syn_addr));
    f.instruction(&Instruction::I32Const(syn_len));
    f.instruction(&Instruction::Call(io + FN_STR_FROM_RODATA));
    f.instruction(&Instruction::I32Store(mem_i32(16)));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // Allocate 96-byte out_box: +8..+16 = decoded value, +16..+24 = number/f64 scratch slot,
  // +24 = err_path_len, +28..+88 = up to 15 reversed list indices.
  f.instruction(&Instruction::I32Const(96));
  f.instruction(&Instruction::Call(io + FN_ALLOC));
  f.instruction(&Instruction::LocalTee(2));
  f.instruction(&Instruction::I32Const(96 << 16));
  f.instruction(&Instruction::I32Store(mem_i32(4)));
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32Store(mem_i32(24)));

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(36)));
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::Call(root_decode_fn));
  f.instruction(&Instruction::LocalSet(3));

  match ok_vt {
    ValType::F64 => {
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::F64Load(mem_f64(8)));
      f.instruction(&Instruction::LocalSet(11));
    }
    _ => {
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(5));
    }
  }

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::Call(plan.fn_cirru_free_arena));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::Call(io + FN_RC_DROP));

  f.instruction(&Instruction::I32Const(r_layout.total_bytes));
  f.instruction(&Instruction::Call(io + FN_ALLOC));
  f.instruction(&Instruction::LocalTee(4));
  f.instruction(&Instruction::I32Const(r_layout.kind_and_size));
  f.instruction(&Instruction::I32Store(mem_i32(4)));

  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::Call(io + FN_FREE));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(ok_idx));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(4));
    match ok_vt {
      ValType::F64 => {
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::F64Store(mem_f64(16)));
      }
      _ => {
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Store(mem_i32(16)));
      }
    }
  }
  f.instruction(&Instruction::Else);
  {
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(err_idx));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    if plan.uses_sb {
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Load(mem_i32(24)));
      f.instruction(&Instruction::LocalTee(7));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32GtS);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::Call(plan.fn_sb_new));
        f.instruction(&Instruction::LocalSet(6));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Const(shp_addr));
        f.instruction(&Instruction::I32Const(shp_len));
        f.instruction(&Instruction::Call(plan.fn_sb_push_bytes));
        emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 6, b" at ");
        // Iterate reversed path indices from `plen - 1` down to `0` and push `[<n>]`.
        f.instruction(&Instruction::Block(BlockType::Empty));
        f.instruction(&Instruction::Loop(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Eqz);
          f.instruction(&Instruction::BrIf(1));
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Sub);
          f.instruction(&Instruction::LocalSet(7));

          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::I32Const(b'[' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(2));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::I32Load(mem_i32(28)));
          f.instruction(&Instruction::LocalSet(8));

          // Decimal u32 formatting into `sb` (`local 6`).
          f.instruction(&Instruction::LocalGet(8));
          f.instruction(&Instruction::I32Eqz);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::I32Const(b'0' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          f.instruction(&Instruction::Else);
          f.instruction(&Instruction::I32Const(1_000_000_000));
          f.instruction(&Instruction::LocalSet(9));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::LocalSet(10));
          f.instruction(&Instruction::Block(BlockType::Empty));
          f.instruction(&Instruction::Loop(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::I32Eqz);
          f.instruction(&Instruction::BrIf(1));
          f.instruction(&Instruction::LocalGet(8));
          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::I32DivU);
          f.instruction(&Instruction::LocalGet(10));
          f.instruction(&Instruction::I32Or);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::LocalSet(10));
          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::LocalGet(8));
          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::I32DivU);
          f.instruction(&Instruction::I32Const(b'0' as i32));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          f.instruction(&Instruction::LocalGet(8));
          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::I32RemU);
          f.instruction(&Instruction::LocalSet(8));
          f.instruction(&Instruction::End);
          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::I32Const(10));
          f.instruction(&Instruction::I32DivU);
          f.instruction(&Instruction::LocalSet(9));
          f.instruction(&Instruction::Br(0));
          f.instruction(&Instruction::End);
          f.instruction(&Instruction::End);
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::I32Const(b']' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          f.instruction(&Instruction::Br(0));
        }
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::Call(plan.fn_sb_finish));
        f.instruction(&Instruction::I32Store(mem_i32(16)));
      }
      f.instruction(&Instruction::Else);
      {
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Const(shp_addr));
        f.instruction(&Instruction::I32Const(shp_len));
        f.instruction(&Instruction::Call(io + FN_STR_FROM_RODATA));
        f.instruction(&Instruction::I32Store(mem_i32(16)));
      }
      f.instruction(&Instruction::End);
    } else {
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Const(shp_addr));
      f.instruction(&Instruction::I32Const(shp_len));
      f.instruction(&Instruction::Call(io + FN_STR_FROM_RODATA));
      f.instruction(&Instruction::I32Store(mem_i32(16)));
    }
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::Call(io + FN_FREE));
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::End);
  Ok(f)
}

fn emit_validate_numeric_refinement(f: &mut Function, kind: CalcitNumericRefinement, value: u32) {
  use CalcitNumericRefinement::*;
  let (min, max) = match kind {
    Int8 => (-128.0, 127.0),
    UInt8 => (0.0, 255.0),
    Int16 => (-32_768.0, 32_767.0),
    UInt16 => (0.0, 65_535.0),
    Int32 => (-2_147_483_648.0, 2_147_483_647.0),
    UInt32 => (0.0, 4_294_967_295.0),
    Int64 => (-9_007_199_254_740_991.0, 9_007_199_254_740_991.0),
    UInt64 => (0.0, 9_007_199_254_740_991.0),
    Char => (0.0, 1_114_111.0),
    Float64 => return,
    Float32 => {
      f.instruction(&Instruction::LocalGet(value));
      f.instruction(&Instruction::LocalGet(value));
      f.instruction(&Instruction::F32DemoteF64);
      f.instruction(&Instruction::F64PromoteF32);
      f.instruction(&Instruction::F64Ne);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);
      return;
    }
  };
  f.instruction(&Instruction::LocalGet(value));
  f.instruction(&Instruction::LocalGet(value));
  f.instruction(&Instruction::F64Trunc);
  f.instruction(&Instruction::F64Ne);
  f.instruction(&Instruction::LocalGet(value));
  f.instruction(&Instruction::F64Const(Ieee64::from(min)));
  f.instruction(&Instruction::F64Lt);
  f.instruction(&Instruction::I32Or);
  f.instruction(&Instruction::LocalGet(value));
  f.instruction(&Instruction::F64Const(Ieee64::from(max)));
  f.instruction(&Instruction::F64Gt);
  f.instruction(&Instruction::I32Or);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);
  if kind == Char {
    f.instruction(&Instruction::LocalGet(value));
    f.instruction(&Instruction::I32TruncF64U);
    f.instruction(&Instruction::I32Const(-0x800));
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::I32Const(0xD800));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);
  }
}

fn build_fn_edn_decode_entry(
  plan: &CodecModulePlan,
  spec: &EdnShapeDecoderSpec,
  env: &CompileEnv<'_>,
) -> Result<Function, PerceusCodegenError> {
  let _ = &spec.shape_json;
  let root_ty = &spec.node_types[spec.graph.root];
  let root_fn = spec.node_fn_indices[spec.graph.root];
  let validation_err: &[u8] = match &spec.graph.nodes[spec.graph.root] {
    ShapeNode::Enum { .. } => b"E_WASM_EDN_ENUM: Cirru EDN enum type, variant, or payload does not match the requested type",
    ShapeNode::Struct { .. } => b"E_WASM_EDN_STRUCT: Cirru EDN struct type or fields do not match the requested type",
    _ => b"Cirru EDN failed DataShape validation",
  };
  build_cirru_try_entry_wrapper(plan, env, root_ty, root_fn, b"invalid Cirru EDN syntax", validation_err)
}

#[allow(clippy::too_many_arguments)]
fn emit_reject_decoded_key_collision(
  f: &mut Function,
  import_offset: u32,
  map: u32,
  index: u32,
  key: u32,
  val_type: ValType,
  key_owned: bool,
) {
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(index));
  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(index));
  f.instruction(&Instruction::LocalGet(map));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::I32GeU);
  f.instruction(&Instruction::BrIf(1));
  f.instruction(&Instruction::LocalGet(map));
  f.instruction(&Instruction::LocalGet(index));
  f.instruction(&Instruction::I32Const(4));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::I32Add);
  if val_type == ValType::F64 {
    f.instruction(&Instruction::F64Load(mem_f64(16)));
    f.instruction(&Instruction::LocalGet(key));
    f.instruction(&Instruction::F64Eq);
  } else {
    f.instruction(&Instruction::I32Load(mem_i32(16)));
    f.instruction(&Instruction::LocalGet(key));
    f.instruction(&if key_owned {
      Instruction::Call(import_offset + FN_DISPATCH_EQ_BORROW)
    } else {
      Instruction::I32Eq
    });
  }
  f.instruction(&Instruction::If(BlockType::Empty));
  if key_owned {
    f.instruction(&Instruction::LocalGet(key));
    f.instruction(&Instruction::Call(import_offset + FN_RC_DROP));
  }
  f.instruction(&Instruction::LocalGet(map));
  f.instruction(&Instruction::Call(import_offset + FN_RC_DROP));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::LocalGet(index));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalSet(index));
  f.instruction(&Instruction::Br(0));
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);
}

fn build_fn_edn_decode_node(
  plan: &CodecModulePlan,
  spec: &EdnShapeDecoderSpec,
  node_idx: usize,
  env: &CompileEnv<'_>,
  _type_sec: &mut TypeSection,
  _sig_cache: &mut HashMap<(Vec<ValType>, Vec<ValType>), u32>,
) -> Result<Function, PerceusCodegenError> {
  let io = env.import_offset;
  let node = &spec.graph.nodes[node_idx];
  let node_ty = &spec.node_types[node_idx];

  // Params: 0=arena, 1=ast_idx, 2=out_box
  // Fixed scratch locals:
  // 3=slot, 4=is_leaf, 5=ptr, 6=len, 7=c_start, 8=c_count, 9=i, 10=child_ast,
  // 11=coll_or_obj, 12=tmp1, 13=tmp2, 14=pair_slot, 15=matched
  // Additional dynamic i32 locals for struct fields / tuple slots / enum payloads start at 16 (`3 + 13`)!
  let mut extra_i32 = 13u32;
  let mut extra_f64 = 1u32;
  let dyn_base = 16u32;
  let field_slot_count = match node {
    ShapeNode::Struct { fields, .. } => fields.len(),
    ShapeNode::Tuple(slots) => slots.len(),
    ShapeNode::Enum { variants, .. } => variants.iter().map(|(_, ps)| ps.len()).max().unwrap_or(0),
    ShapeNode::Map { .. } => 2,
    _ => 0,
  };
  // Allocate `(seen_i32, val_i32, val_f64)` per field/slot:
  extra_i32 += (field_slot_count as u32) * 2;
  extra_f64 += field_slot_count as u32;
  let num_f64 = 3 + extra_i32;
  let seen_local = |k: usize| -> u32 { dyn_base + (k as u32) * 2 };
  let val_i32_local = |k: usize| -> u32 { dyn_base + (k as u32) * 2 + 1 };
  let val_f64_local = |k: usize| -> u32 { 3 + extra_i32 + 1 + (k as u32) };

  let mut f = Function::new([(extra_i32, ValType::I32), (extra_f64, ValType::F64)]);

  if is_nominal_named(node_ty.as_ref(), "EdnValue") && plan.uses_edn_value_parse {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::Call(plan.fn_edn_parse_ev_node));
    f.instruction(&Instruction::End);
    return Ok(f);
  }

  emit_cirru_load_leaf_ptr_len(&mut f, 0, 1, 3, 4, 5, 6);

  match node {
    ShapeNode::Ref(inner) => {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::Call(spec.node_fn_indices[*inner]));
      f.instruction(&Instruction::End);
      return Ok(f);
    }
    ShapeNode::Nil | ShapeNode::Unit => {
      let lit = if matches!(node, ShapeNode::Nil) {
        b"nil".as_slice()
      } else {
        b"&unit".as_slice()
      };
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::If(BlockType::Empty));
      emit_bytes_eq_const(&mut f, 5, 6, lit);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::I32Const(0));
    }
    ShapeNode::Bool => {
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::If(BlockType::Empty));
      emit_bytes_eq_const(&mut f, 5, 6, b"true");
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      emit_bytes_eq_const(&mut f, 5, 6, b"false");
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::I32Const(0));
    }
    ShapeNode::Number | ShapeNode::Numeric(_) => {
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::Call(plan.fn_parse_edn_number));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::F64Load(mem_f64(16)));
      f.instruction(&Instruction::LocalSet(num_f64));

      if let ShapeNode::Numeric(kind) = node {
        // Reject non-zero decimal fractions (without exponent) before f64 rounding can erase them
        // on large integers such as `9007199254740990.5`.
        if !matches!(kind, CalcitNumericRefinement::Float32 | CalcitNumericRefinement::Float64) {
          // local 9 = idx, local 10 = seen_dot (0/1), local 11 = byte
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::LocalSet(9));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::LocalSet(10));
          f.instruction(&Instruction::Block(BlockType::Empty));
          f.instruction(&Instruction::Loop(BlockType::Empty));
          {
            f.instruction(&Instruction::LocalGet(9));
            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::I32GeU);
            f.instruction(&Instruction::BrIf(1));

            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::LocalGet(9));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::I32Load8U(mem_u8(0)));
            f.instruction(&Instruction::LocalTee(11));
            // Stop check on exponent ('e' or 'E')
            f.instruction(&Instruction::I32Const(b'e' as i32));
            f.instruction(&Instruction::I32Eq);
            f.instruction(&Instruction::LocalGet(11));
            f.instruction(&Instruction::I32Const(b'E' as i32));
            f.instruction(&Instruction::I32Eq);
            f.instruction(&Instruction::I32Or);
            f.instruction(&Instruction::BrIf(1));

            f.instruction(&Instruction::LocalGet(10));
            f.instruction(&Instruction::If(BlockType::Empty));
            {
              // Inside fractional part: any digit '1'..='9' means non-integer value -> return 0
              f.instruction(&Instruction::LocalGet(11));
              f.instruction(&Instruction::I32Const(b'1' as i32));
              f.instruction(&Instruction::I32GeU);
              f.instruction(&Instruction::LocalGet(11));
              f.instruction(&Instruction::I32Const(b'9' as i32));
              f.instruction(&Instruction::I32LeU);
              f.instruction(&Instruction::I32And);
              f.instruction(&Instruction::If(BlockType::Empty));
              f.instruction(&Instruction::I32Const(0));
              f.instruction(&Instruction::Return);
              f.instruction(&Instruction::End);
            }
            f.instruction(&Instruction::Else);
            {
              f.instruction(&Instruction::LocalGet(11));
              f.instruction(&Instruction::I32Const(b'.' as i32));
              f.instruction(&Instruction::I32Eq);
              f.instruction(&Instruction::If(BlockType::Empty));
              f.instruction(&Instruction::I32Const(1));
              f.instruction(&Instruction::LocalSet(10));
              f.instruction(&Instruction::End);
            }
            f.instruction(&Instruction::End);

            f.instruction(&Instruction::LocalGet(9));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(9));
            f.instruction(&Instruction::Br(0));
          }
          f.instruction(&Instruction::End);
          f.instruction(&Instruction::End);
        }
        emit_validate_numeric_refinement(&mut f, *kind, num_f64);
      }

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(num_f64));
      f.instruction(&Instruction::F64Store(mem_f64(8)));
      f.instruction(&Instruction::I32Const(1));
    }
    ShapeNode::String | ShapeNode::Symbol => {
      let prefix = if matches!(node, ShapeNode::String) { b'|' } else { b'\'' };
      let min_len = if matches!(node, ShapeNode::String) { 1 } else { 2 };
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(min_len));
      f.instruction(&Instruction::I32LtU);
      f.instruction(&Instruction::I32Or);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32Load8U(mem_u8(0)));
      f.instruction(&Instruction::I32Const(prefix as i32));
      f.instruction(&Instruction::I32Ne);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Sub);
      f.instruction(&Instruction::LocalTee(12));
      f.instruction(&Instruction::I32Const(19));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Const(-8));
      f.instruction(&Instruction::I32And);
      f.instruction(&Instruction::LocalTee(13));
      f.instruction(&Instruction::Call(io + FN_ALLOC));
      f.instruction(&Instruction::LocalSet(11));
      emit_store_str_header(&mut f, 11, 13, 12);

      f.instruction(&Instruction::LocalGet(12));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32GtU);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Const(12));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(12));
      f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::I32Const(1));
    }
    ShapeNode::Tag => {
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32LtU);
      f.instruction(&Instruction::I32Or);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32Load8U(mem_u8(0)));
      f.instruction(&Instruction::I32Const(b':' as i32));
      f.instruction(&Instruction::I32Ne);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      for (tname, &tid) in &env.registry.tag_ids {
        let full = format!(":{tname}");
        emit_bytes_eq_const(&mut f, 5, 6, full.as_bytes());
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Const(tid));
        f.instruction(&Instruction::I32Store(mem_i32(8)));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);
      }
      // A runtime spelling without a module ID cannot preserve Tag equality.
      f.instruction(&Instruction::I32Const(0));
    }
    ShapeNode::Buffer => {
      // EDN buffers are written as `buf` followed by two-digit hexadecimal bytes.
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Load(mem_i32(12)));
      f.instruction(&Instruction::LocalSet(7));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Load(mem_i32(16)));
      f.instruction(&Instruction::LocalTee(8));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(20)));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(10));
      emit_cirru_load_leaf_ptr_len(&mut f, 0, 10, 14, 4, 5, 6);
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
      emit_bytes_eq_const(&mut f, 5, 6, b"buf");
      f.instruction(&Instruction::Else);
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Sub);
      f.instruction(&Instruction::LocalTee(12));
      f.instruction(&Instruction::I32Const(19));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Const(-8));
      f.instruction(&Instruction::I32And);
      f.instruction(&Instruction::LocalTee(13));
      f.instruction(&Instruction::Call(io + FN_ALLOC));
      f.instruction(&Instruction::LocalSet(11));

      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::LocalGet(13));
      f.instruction(&Instruction::I32Const(LARGE_BLOCK_SIZE_TAG));
      f.instruction(&Instruction::LocalGet(13));
      f.instruction(&Instruction::I32Const(FREE_LIST_MAX_BYTES));
      f.instruction(&Instruction::I32LtU);
      f.instruction(&Instruction::Select);
      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Const(DESC_BUFFER & 0xFFFF));
      f.instruction(&Instruction::I32Or);
      f.instruction(&Instruction::I32Store(mem_i32(4)));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::LocalGet(12));
      f.instruction(&Instruction::I32Store(mem_i32(8)));

      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::LocalSet(9));
      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(20)));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(10));

        emit_cirru_load_leaf_ptr_len(&mut f, 0, 10, 14, 4, 5, 6);
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Ne);
        f.instruction(&Instruction::I32Or);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::Call(io + FN_FREE));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(10));
        emit_parse_hex_digits(&mut f, 5, 6, 10, 12, 13, 14, 15, 2);
        f.instruction(&Instruction::LocalGet(15));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::Call(io + FN_FREE));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(13));
        f.instruction(&Instruction::I32Store8(mem_u8(11)));

        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(9));
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::I32Const(1));
    }
    ShapeNode::MapOption { inner, .. } => {
      let opt_layout = env
        .registry
        .lookup_enum_spec(None, node_ty.as_ref(), None)
        .ok_or_else(|| PerceusCodegenError::new("$edn_dec", "missing Option layout"))?;
      let some_idx = opt_layout.resolve_variant_index(&EdnTag::new("some"), None).unwrap_or(0) as i32;
      let none_idx = opt_layout.resolve_variant_index(&EdnTag::new("none"), None).unwrap_or(1) as i32;
      let inner_vt = wasm_val_type(spec.node_types[*inner].as_ref());

      // `nil` leaf -> Option::None
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        emit_bytes_eq_const(&mut f, 5, 6, b"nil");
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::I32Const(opt_layout.total_bytes));
        f.instruction(&Instruction::Call(io + FN_ALLOC));
        f.instruction(&Instruction::LocalTee(11));
        f.instruction(&Instruction::I32Const(opt_layout.kind_and_size));
        f.instruction(&Instruction::I32Store(mem_i32(4)));
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::I32Const(none_idx));
        f.instruction(&Instruction::I32Store(mem_i32(8)));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::I32Store(mem_i32(8)));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);
      }
      f.instruction(&Instruction::End);

      // Else decode as `inner` and wrap in `Option::Some`!
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::Call(spec.node_fn_indices[*inner]));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      match inner_vt {
        ValType::F64 => {
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::F64Load(mem_f64(8)));
          f.instruction(&Instruction::LocalSet(num_f64));
        }
        _ => {
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Load(mem_i32(8)));
          f.instruction(&Instruction::LocalSet(12));
        }
      }

      f.instruction(&Instruction::I32Const(opt_layout.total_bytes));
      f.instruction(&Instruction::Call(io + FN_ALLOC));
      f.instruction(&Instruction::LocalTee(11));
      f.instruction(&Instruction::I32Const(opt_layout.kind_and_size));
      f.instruction(&Instruction::I32Store(mem_i32(4)));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Const(some_idx));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(11));
      match inner_vt {
        ValType::F64 => {
          f.instruction(&Instruction::LocalGet(num_f64));
          f.instruction(&Instruction::F64Store(mem_f64(16)));
        }
        _ => {
          f.instruction(&Instruction::LocalGet(12));
          f.instruction(&Instruction::I32Store(mem_i32(16)));
        }
      }
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::I32Const(1));
    }
    ShapeNode::List(inner) | ShapeNode::Set(inner) => {
      let is_set = matches!(node, ShapeNode::Set(_));
      let nominal_set = is_set && spec.graph.contains_record(*inner);
      let head_lit = if is_set { b"#{}".as_slice() } else { b"[]".as_slice() };
      let inner_ty = &spec.node_types[*inner];
      let inner_vt = wasm_val_type(inner_ty.as_ref());
      let inner_heap = classify_ownership(inner_ty.as_ref()).is_heap_managed() && inner_vt == ValType::I32;
      let desc_id = match (is_set, inner_heap) {
        (false, false) => DESC_LIST_SCALAR,
        (false, true) => DESC_LIST_HEAP,
        (true, false) => DESC_SET_SCALAR,
        (true, true) => DESC_SET_HEAP,
      };

      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Load(mem_i32(12)));
      f.instruction(&Instruction::LocalSet(7));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Load(mem_i32(16)));
      f.instruction(&Instruction::LocalTee(8));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::I32Const(4097));
      f.instruction(&Instruction::I32GtU);
      f.instruction(&Instruction::I32Or);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(20)));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(10));
      emit_cirru_load_leaf_ptr_len(&mut f, 0, 10, 14, 4, 5, 6);
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);
      emit_bytes_eq_const(&mut f, 5, 6, head_lit);
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::Call(io + FN_ALLOC));
      f.instruction(&Instruction::LocalTee(11));
      f.instruction(&Instruction::I32Const((16 << 16) | (desc_id & 0xFFFF)));
      f.instruction(&Instruction::I32Store(mem_i32(4)));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Store(mem_i32(12)));

      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::LocalSet(9));
      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(20)));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(10));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(10));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::Call(spec.node_fn_indices[*inner]));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        if !is_set {
          // Record failing element index (`local 9 - 1`) in out_box error path stack (`local 2`, offset 24/28).
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Load(mem_i32(24)));
          f.instruction(&Instruction::LocalTee(12));
          f.instruction(&Instruction::I32Const(15));
          f.instruction(&Instruction::I32LtS);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::LocalGet(12));
          f.instruction(&Instruction::I32Const(2));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Sub);
          f.instruction(&Instruction::I32Store(mem_i32(28)));
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::LocalGet(12));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::I32Store(mem_i32(24)));
          f.instruction(&Instruction::End);
        }
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::Call(io + FN_RC_DROP));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(13));
        if is_set {
          // Plain repeated members are removed by the source EDN set.
          // Distinct record forms that collide after decoding are shape errors.
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::LocalSet(12));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::LocalSet(15));
          f.instruction(&Instruction::Block(BlockType::Empty));
          f.instruction(&Instruction::Loop(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(12));
          f.instruction(&Instruction::LocalGet(13));
          f.instruction(&Instruction::I32GeU);
          f.instruction(&Instruction::BrIf(1));
          f.instruction(&Instruction::LocalGet(11));
          f.instruction(&Instruction::LocalGet(12));
          f.instruction(&Instruction::I32Const(3));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          match inner_vt {
            ValType::F64 => {
              f.instruction(&Instruction::F64Load(mem_f64(16)));
              f.instruction(&Instruction::LocalGet(2));
              f.instruction(&Instruction::F64Load(mem_f64(8)));
              f.instruction(&Instruction::F64Eq);
            }
            _ => {
              f.instruction(&Instruction::I32Load(mem_i32(16)));
              f.instruction(&Instruction::LocalGet(2));
              f.instruction(&Instruction::I32Load(mem_i32(8)));
              if inner_heap {
                f.instruction(&Instruction::Call(io + FN_DISPATCH_EQ_BORROW));
              } else {
                f.instruction(&Instruction::I32Eq);
              }
            }
          }
          f.instruction(&Instruction::LocalTee(15));
          f.instruction(&Instruction::BrIf(1));
          f.instruction(&Instruction::LocalGet(12));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalSet(12));
          f.instruction(&Instruction::Br(0));
          f.instruction(&Instruction::End);
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::LocalGet(15));
          f.instruction(&Instruction::If(BlockType::Empty));
          if inner_heap {
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::Call(io + FN_RC_DROP));
          }
          if nominal_set {
            f.instruction(&Instruction::LocalGet(0));
            emit_cirru_child_address(&mut f, 0, 7, 12, true);
            f.instruction(&Instruction::I32Load(mem_i32(0)));
            f.instruction(&Instruction::LocalGet(10));
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::Call(plan.fn_cirru_same_form));
            f.instruction(&Instruction::I32Eqz);
            f.instruction(&Instruction::If(BlockType::Empty));
            f.instruction(&Instruction::LocalGet(11));
            f.instruction(&Instruction::Call(io + FN_RC_DROP));
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::Return);
            f.instruction(&Instruction::End);
          }
          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalSet(9));
          f.instruction(&Instruction::Br(1));
          f.instruction(&Instruction::End);
        }
        if nominal_set {
          // Compact already processed source members in place so their AST
          // indices stay aligned with the decoded set entries.
          emit_cirru_child_address(&mut f, 0, 7, 13, true);
          f.instruction(&Instruction::LocalGet(10));
          f.instruction(&Instruction::I32Store(mem_i32(0)));
        }
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::I32Const(desc_id));
        f.instruction(&Instruction::Call(io + FN_LIST_PREPARE_APPEND));
        f.instruction(&Instruction::LocalTee(11));
        f.instruction(&Instruction::LocalGet(13));
        f.instruction(&Instruction::I32Const(3));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        match inner_vt {
          ValType::F64 => {
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::F64Load(mem_f64(8)));
            f.instruction(&Instruction::F64Store(mem_f64(16)));
          }
          _ => {
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::I32Store(mem_i32(16)));
          }
        }

        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(9));
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::I32Const(1));
    }
    ShapeNode::Tuple(slots) => {
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Load(mem_i32(12)));
      f.instruction(&Instruction::LocalSet(7));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Load(mem_i32(16)));
      f.instruction(&Instruction::I32Const((1 + slots.len()) as i32));
      f.instruction(&Instruction::I32Ne);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(20)));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(10));
      emit_cirru_load_leaf_ptr_len(&mut f, 0, 10, 14, 4, 5, 6);
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);
      emit_bytes_eq_const(&mut f, 5, 6, b"[]");
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      for (si, &snode) in slots.iter().enumerate() {
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(20)));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const((1 + si) as i32));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(10));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(10));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::Call(spec.node_fn_indices[snode]));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        for prev in 0..si {
          let pty = &spec.node_types[slots[prev]];
          if classify_ownership(pty.as_ref()).is_heap_managed() && wasm_val_type(pty.as_ref()) == ValType::I32 {
            f.instruction(&Instruction::LocalGet(val_i32_local(prev)));
            f.instruction(&Instruction::Call(io + FN_RC_DROP));
          }
        }
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        match wasm_val_type(spec.node_types[snode].as_ref()) {
          ValType::F64 => {
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::F64Load(mem_f64(8)));
            f.instruction(&Instruction::LocalSet(val_f64_local(si)));
          }
          _ => {
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::LocalSet(val_i32_local(si)));
          }
        }
      }

      let (total_bytes, kind_and_size) = if let Some(s_layout) = env.registry.lookup_struct_spec(None, node_ty.as_ref(), None) {
        (s_layout.total_bytes, s_layout.kind_and_size)
      } else {
        let any_heap = slots
          .iter()
          .any(|&sn| classify_ownership(spec.node_types[sn].as_ref()).is_heap_managed());
        let desc = if any_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };
        let tb = (16 + (slots.len() as i32) * 8).max(MIN_ALLOC_BYTES);
        let ks = (compute_header_size_tag(tb) << 16) | (desc & 0xFFFF);
        (tb, ks)
      };

      f.instruction(&Instruction::I32Const(total_bytes));
      f.instruction(&Instruction::Call(io + FN_ALLOC));
      f.instruction(&Instruction::LocalTee(11));
      f.instruction(&Instruction::I32Const(kind_and_size));
      f.instruction(&Instruction::I32Store(mem_i32(4)));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Const(slots.len() as i32));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Const(slots.len() as i32));
      f.instruction(&Instruction::I32Store(mem_i32(12)));

      for (si, &snode) in slots.iter().enumerate() {
        f.instruction(&Instruction::LocalGet(11));
        match wasm_val_type(spec.node_types[snode].as_ref()) {
          ValType::F64 => {
            f.instruction(&Instruction::LocalGet(val_f64_local(si)));
            f.instruction(&Instruction::F64Store(mem_f64(16 + (si as u64) * 8)));
          }
          _ => {
            f.instruction(&Instruction::LocalGet(val_i32_local(si)));
            f.instruction(&Instruction::I32Store(mem_i32(16 + (si as u64) * 8)));
          }
        }
      }
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::I32Const(1));
    }
    ShapeNode::Map { key, value } => {
      let kt = &spec.node_types[*key];
      let vt = &spec.node_types[*value];
      let k_vt = wasm_val_type(kt.as_ref());
      let v_vt = wasm_val_type(vt.as_ref());
      let k_heap = classify_ownership(kt.as_ref()).is_heap_managed() && k_vt == ValType::I32;
      let v_heap = classify_ownership(vt.as_ref()).is_heap_managed() && v_vt == ValType::I32;
      let m_desc = map_desc_id(k_heap, v_heap);

      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Load(mem_i32(12)));
      f.instruction(&Instruction::LocalSet(7));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Load(mem_i32(16)));
      f.instruction(&Instruction::LocalTee(8));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::I32Const(2049));
      f.instruction(&Instruction::I32GtU);
      f.instruction(&Instruction::I32Or);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(20)));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(10));
      emit_cirru_load_leaf_ptr_len(&mut f, 0, 10, 14, 4, 5, 6);
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);
      emit_bytes_eq_const(&mut f, 5, 6, b"{}");
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::Call(io + FN_ALLOC));
      f.instruction(&Instruction::LocalTee(11));
      f.instruction(&Instruction::I32Const((16 << 16) | (m_desc & 0xFFFF)));
      f.instruction(&Instruction::I32Store(mem_i32(4)));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Store(mem_i32(12)));

      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::LocalSet(9));
      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(20)));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(10));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalGet(10));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalTee(14));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Ne);
        f.instruction(&Instruction::LocalGet(14));
        f.instruction(&Instruction::I32Load(mem_i32(16)));
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Ne);
        f.instruction(&Instruction::I32Or);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::Call(io + FN_RC_DROP));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        for local in [0, 7, 8, 9, 2] {
          f.instruction(&Instruction::LocalGet(local));
        }
        f.instruction(&Instruction::Call(plan.fn_cirru_has_later_key));
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(9));
        f.instruction(&Instruction::Br(1));
        f.instruction(&Instruction::End);

        // Decode key
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(20)));
        f.instruction(&Instruction::LocalGet(14));
        f.instruction(&Instruction::I32Load(mem_i32(12)));
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::Call(spec.node_fn_indices[*key]));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::Call(io + FN_RC_DROP));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);
        match k_vt {
          ValType::F64 => {
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::F64Load(mem_f64(8)));
            f.instruction(&Instruction::LocalSet(num_f64));
          }
          _ => {
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::LocalSet(12));
          }
        }

        let key_local = if k_vt == ValType::F64 { num_f64 } else { 12 };
        emit_reject_decoded_key_collision(&mut f, io, 11, 13, key_local, k_vt, k_heap);

        // Decode val
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(20)));
        f.instruction(&Instruction::LocalGet(14));
        f.instruction(&Instruction::I32Load(mem_i32(12)));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::Call(spec.node_fn_indices[*value]));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        if k_heap {
          f.instruction(&Instruction::LocalGet(12));
          f.instruction(&Instruction::Call(io + FN_RC_DROP));
        }
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::Call(io + FN_RC_DROP));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(13));
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::I32Const(m_desc));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Call(io + FN_MAP_PREPARE_INSERT));
        f.instruction(&Instruction::LocalTee(11));
        f.instruction(&Instruction::LocalGet(13));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalTee(13));
        match k_vt {
          ValType::F64 => {
            f.instruction(&Instruction::LocalGet(num_f64));
            f.instruction(&Instruction::F64Store(mem_f64(16)));
          }
          _ => {
            f.instruction(&Instruction::LocalGet(12));
            f.instruction(&Instruction::I32Store(mem_i32(16)));
          }
        }
        f.instruction(&Instruction::LocalGet(13));
        match v_vt {
          ValType::F64 => {
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::F64Load(mem_f64(8)));
            f.instruction(&Instruction::F64Store(mem_f64(24)));
          }
          _ => {
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::I32Store(mem_i32(24)));
          }
        }

        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(9));
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::I32Const(1));
    }
    ShapeNode::Struct { id, name, fields } => {
      let s_layout = env
        .registry
        .lookup_struct_spec(None, node_ty.as_ref(), None)
        .ok_or_else(|| PerceusCodegenError::new("$edn_dec", format!("missing struct layout for `{name}`")))?;

      let emit_cleanup_seen_fields = |f: &mut Function| {
        for (fi, (_, fnode)) in fields.iter().enumerate() {
          let fty = &spec.node_types[*fnode];
          if classify_ownership(fty.as_ref()).is_heap_managed() && wasm_val_type(fty.as_ref()) == ValType::I32 {
            f.instruction(&Instruction::LocalGet(seen_local(fi)));
            f.instruction(&Instruction::If(BlockType::Empty));
            f.instruction(&Instruction::LocalGet(val_i32_local(fi)));
            f.instruction(&Instruction::Call(io + FN_RC_DROP));
            f.instruction(&Instruction::End);
          }
        }
      };

      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Load(mem_i32(12)));
      f.instruction(&Instruction::LocalSet(7));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Load(mem_i32(16)));
      f.instruction(&Instruction::LocalTee(8));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      // Head leaf: `%{}` (pairs start at child 2, child 1 must match `'Name` / `:Name`) OR `{}` (pairs start at child 1)
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(20)));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(10));
      emit_cirru_load_leaf_ptr_len(&mut f, 0, 10, 14, 4, 5, 6);
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      emit_bytes_eq_const(&mut f, 5, 6, b"%{}");
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32LtU);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        // Validate struct name tag at child 1 (`'Name`, `:Name`, `'ns/Name`, `:ns/Name`)
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(20)));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(10));
        emit_cirru_load_leaf_ptr_len(&mut f, 0, 10, 14, 4, 5, 6);
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        let mut allowed_names = vec![format!("'{name}"), format!(":{name}")];
        if !id.is_empty() && id != name {
          allowed_names.push(format!("'{id}"));
          allowed_names.push(format!(":{id}"));
        }
        f.instruction(&Instruction::I32Const(0));
        for an in &allowed_names {
          emit_bytes_eq_const(&mut f, 5, 6, an.as_bytes());
          f.instruction(&Instruction::I32Or);
        }
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::LocalSet(9));
      }
      f.instruction(&Instruction::Else);
      {
        emit_bytes_eq_const(&mut f, 5, 6, b"{}");
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::LocalSet(9));
      }
      f.instruction(&Instruction::End);

      for fi in 0..fields.len() {
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(seen_local(fi)));
      }

      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(20)));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(10));

        // Each entry must be a 2-element list `(:field val)`
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalGet(10));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalTee(14));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Ne);
        f.instruction(&Instruction::LocalGet(14));
        f.instruction(&Instruction::I32Load(mem_i32(16)));
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Ne);
        f.instruction(&Instruction::I32Or);
        f.instruction(&Instruction::If(BlockType::Empty));
        emit_cleanup_seen_fields(&mut f);
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        // Load field key leaf (`children[pair.start]`)
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(20)));
        f.instruction(&Instruction::LocalGet(14));
        f.instruction(&Instruction::I32Load(mem_i32(12)));
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(12));
        emit_cirru_load_leaf_ptr_len(&mut f, 0, 12, 13, 4, 5, 6);
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        emit_cleanup_seen_fields(&mut f);
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        // Load field value AST idx (`children[pair.start + 1]`)
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(20)));
        f.instruction(&Instruction::LocalGet(14));
        f.instruction(&Instruction::I32Load(mem_i32(12)));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(13));

        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(15));
        for (fi, (fname, fnode)) in fields.iter().enumerate() {
          let k_colon = format!(":{fname}");
          let k_pipe = format!("|{fname}");
          emit_bytes_eq_const(&mut f, 5, 6, k_colon.as_bytes());
          emit_bytes_eq_const(&mut f, 5, 6, k_pipe.as_bytes());
          f.instruction(&Instruction::I32Or);
          f.instruction(&Instruction::If(BlockType::Empty));
          {
            let fty = &spec.node_types[*fnode];
            let fvt = wasm_val_type(fty.as_ref());
            let fheap = classify_ownership(fty.as_ref()).is_heap_managed() && fvt == ValType::I32;
            if fheap {
              f.instruction(&Instruction::LocalGet(seen_local(fi)));
              f.instruction(&Instruction::If(BlockType::Empty));
              f.instruction(&Instruction::LocalGet(val_i32_local(fi)));
              f.instruction(&Instruction::Call(io + FN_RC_DROP));
              f.instruction(&Instruction::I32Const(0));
              f.instruction(&Instruction::LocalSet(seen_local(fi)));
              f.instruction(&Instruction::End);
            }

            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::LocalGet(13));
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::Call(spec.node_fn_indices[*fnode]));
            f.instruction(&Instruction::I32Eqz);
            f.instruction(&Instruction::If(BlockType::Empty));
            emit_cleanup_seen_fields(&mut f);
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::Return);
            f.instruction(&Instruction::End);

            match fvt {
              ValType::F64 => {
                f.instruction(&Instruction::LocalGet(2));
                f.instruction(&Instruction::F64Load(mem_f64(8)));
                f.instruction(&Instruction::LocalSet(val_f64_local(fi)));
              }
              _ => {
                f.instruction(&Instruction::LocalGet(2));
                f.instruction(&Instruction::I32Load(mem_i32(8)));
                f.instruction(&Instruction::LocalSet(val_i32_local(fi)));
              }
            }
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::LocalSet(seen_local(fi)));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::LocalSet(15));
          }
          f.instruction(&Instruction::End);
        }

        // Closed struct validation: reject unknown fields!
        f.instruction(&Instruction::LocalGet(15));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        emit_cleanup_seen_fields(&mut f);
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(9));
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);

      // Verify all required fields are present (or default `MapOption` / `Option` fields to `None`)
      for (fi, (_, fnode)) in fields.iter().enumerate() {
        let fty = &spec.node_types[*fnode];
        f.instruction(&Instruction::LocalGet(seen_local(fi)));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        if matches!(spec.graph.nodes[*fnode], ShapeNode::MapOption { .. }) || fty.is_option_type() {
          let opt_layout = env
            .registry
            .lookup_enum_spec(None, fty.as_ref(), None)
            .ok_or_else(|| PerceusCodegenError::new("$edn_dec", "missing Option field layout"))?;
          let none_idx = opt_layout.resolve_variant_index(&EdnTag::new("none"), None).unwrap_or(1) as i32;
          f.instruction(&Instruction::I32Const(opt_layout.total_bytes));
          f.instruction(&Instruction::Call(io + FN_ALLOC));
          f.instruction(&Instruction::LocalTee(12));
          f.instruction(&Instruction::I32Const(opt_layout.kind_and_size));
          f.instruction(&Instruction::I32Store(mem_i32(4)));
          f.instruction(&Instruction::LocalGet(12));
          f.instruction(&Instruction::I32Const(none_idx));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
          f.instruction(&Instruction::LocalGet(12));
          f.instruction(&Instruction::LocalSet(val_i32_local(fi)));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::LocalSet(seen_local(fi)));
        } else {
          emit_cleanup_seen_fields(&mut f);
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::Return);
        }
        f.instruction(&Instruction::End);
      }

      // Allocate Perceus struct and store all fields
      f.instruction(&Instruction::I32Const(s_layout.total_bytes));
      f.instruction(&Instruction::Call(io + FN_ALLOC));
      f.instruction(&Instruction::LocalTee(11));
      f.instruction(&Instruction::I32Const(s_layout.kind_and_size));
      f.instruction(&Instruction::I32Store(mem_i32(4)));

      for (fi, (fname, fnode)) in fields.iter().enumerate() {
        let layout_idx = s_layout
          .resolve_field_index(&EdnTag::new(fname.as_str()), None)
          .ok_or_else(|| PerceusCodegenError::new("$edn_dec", format!("unknown struct field `{fname}`")))?;
        let offset = s_layout.field_offset(layout_idx);
        f.instruction(&Instruction::LocalGet(11));
        match wasm_val_type(spec.node_types[*fnode].as_ref()) {
          ValType::F64 => {
            f.instruction(&Instruction::LocalGet(val_f64_local(fi)));
            f.instruction(&Instruction::F64Store(mem_f64(offset)));
          }
          _ => {
            f.instruction(&Instruction::LocalGet(val_i32_local(fi)));
            f.instruction(&Instruction::I32Store(mem_i32(offset)));
          }
        }
      }

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::I32Const(1));
    }
    ShapeNode::Enum { id, name, variants } => {
      let e_layout = env
        .registry
        .lookup_enum_spec(None, node_ty.as_ref(), None)
        .ok_or_else(|| PerceusCodegenError::new("$edn_dec", format!("missing enum layout for `{name}`")))?;

      // Also accept `nil` for `Option`
      if node_ty.is_option_type()
        && let Some(none_idx) = e_layout.resolve_variant_index(&EdnTag::new("none"), None)
      {
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::If(BlockType::Empty));
        emit_bytes_eq_const(&mut f, 5, 6, b"nil");
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::I32Const(e_layout.total_bytes));
        f.instruction(&Instruction::Call(io + FN_ALLOC));
        f.instruction(&Instruction::LocalTee(11));
        f.instruction(&Instruction::I32Const(e_layout.kind_and_size));
        f.instruction(&Instruction::I32Store(mem_i32(4)));
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::I32Const(none_idx as i32));
        f.instruction(&Instruction::I32Store(mem_i32(8)));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::I32Store(mem_i32(8)));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);
      }

      // Expect `(%:: 'EnumName 'variant p0 ...)`
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Load(mem_i32(12)));
      f.instruction(&Instruction::LocalSet(7));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Load(mem_i32(16)));
      f.instruction(&Instruction::LocalTee(8));
      f.instruction(&Instruction::I32Const(3));
      f.instruction(&Instruction::I32LtU);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      // Child 0 == `%::`
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(20)));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(10));
      emit_cirru_load_leaf_ptr_len(&mut f, 0, 10, 14, 4, 5, 6);
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);
      emit_bytes_eq_const(&mut f, 5, 6, b"%::");
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      // Child 1 == `'EnumName` or `:EnumName`
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(20)));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(10));
      emit_cirru_load_leaf_ptr_len(&mut f, 0, 10, 14, 4, 5, 6);
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      let mut allowed_names = vec![format!("'{name}"), format!(":{name}")];
      if !id.is_empty() && id != name {
        allowed_names.push(format!("'{id}"));
        allowed_names.push(format!(":{id}"));
      }
      f.instruction(&Instruction::I32Const(0));
      for an in &allowed_names {
        emit_bytes_eq_const(&mut f, 5, 6, an.as_bytes());
        f.instruction(&Instruction::I32Or);
      }
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      // Child 2 == `'variant` or `:variant`
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(20)));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(10));
      emit_cirru_load_leaf_ptr_len(&mut f, 0, 10, 14, 4, 5, 6);
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      for (vname, payloads) in variants {
        let v_idx = e_layout
          .resolve_variant_index(&EdnTag::new(vname.as_str()), None)
          .ok_or_else(|| PerceusCodegenError::new("$edn_dec", format!("unknown enum variant `{vname}`")))?;
        let q_var = format!("'{vname}");
        let c_var = format!(":{vname}");
        emit_bytes_eq_const(&mut f, 5, 6, q_var.as_bytes());
        emit_bytes_eq_const(&mut f, 5, 6, c_var.as_bytes());
        f.instruction(&Instruction::I32Or);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(8));
          f.instruction(&Instruction::I32Const((3 + payloads.len()) as i32));
          f.instruction(&Instruction::I32Ne);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);

          for (pi, &pnode) in payloads.iter().enumerate() {
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Load(mem_i32(20)));
            f.instruction(&Instruction::LocalGet(7));
            f.instruction(&Instruction::I32Const((3 + pi) as i32));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::I32Const(2));
            f.instruction(&Instruction::I32Shl);
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::LocalSet(13));

            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::LocalGet(13));
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::Call(spec.node_fn_indices[pnode]));
            f.instruction(&Instruction::I32Eqz);
            f.instruction(&Instruction::If(BlockType::Empty));
            for prev in 0..pi {
              let pty = &spec.node_types[payloads[prev]];
              if classify_ownership(pty.as_ref()).is_heap_managed() && wasm_val_type(pty.as_ref()) == ValType::I32 {
                f.instruction(&Instruction::LocalGet(val_i32_local(prev)));
                f.instruction(&Instruction::Call(io + FN_RC_DROP));
              }
            }
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::Return);
            f.instruction(&Instruction::End);

            match wasm_val_type(spec.node_types[pnode].as_ref()) {
              ValType::F64 => {
                f.instruction(&Instruction::LocalGet(2));
                f.instruction(&Instruction::F64Load(mem_f64(8)));
                f.instruction(&Instruction::LocalSet(val_f64_local(pi)));
              }
              _ => {
                f.instruction(&Instruction::LocalGet(2));
                f.instruction(&Instruction::I32Load(mem_i32(8)));
                f.instruction(&Instruction::LocalSet(val_i32_local(pi)));
              }
            }
          }

          f.instruction(&Instruction::I32Const(e_layout.total_bytes));
          f.instruction(&Instruction::Call(io + FN_ALLOC));
          f.instruction(&Instruction::LocalTee(11));
          f.instruction(&Instruction::I32Const(e_layout.kind_and_size));
          f.instruction(&Instruction::I32Store(mem_i32(4)));
          f.instruction(&Instruction::LocalGet(11));
          f.instruction(&Instruction::I32Const(v_idx as i32));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
          for (pi, &pnode) in payloads.iter().enumerate() {
            f.instruction(&Instruction::LocalGet(11));
            match wasm_val_type(spec.node_types[pnode].as_ref()) {
              ValType::F64 => {
                f.instruction(&Instruction::LocalGet(val_f64_local(pi)));
                f.instruction(&Instruction::F64Store(mem_f64(EnumLayout::payload_offset(pi))));
              }
              _ => {
                f.instruction(&Instruction::LocalGet(val_i32_local(pi)));
                f.instruction(&Instruction::I32Store(mem_i32(EnumLayout::payload_offset(pi))));
              }
            }
          }
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::LocalGet(11));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::Return);
        }
        f.instruction(&Instruction::End);
      }
      f.instruction(&Instruction::I32Const(0));
    }
    ShapeNode::Dynamic => {
      f.instruction(&Instruction::I32Const(0));
    }
  }

  f.instruction(&Instruction::End);
  Ok(f)
}

// ---------------------------------------------------------------------------
// Monomorphized `decode-map-as` / `try-decode-map-as` (`JsonValue`, `EdnValue`, `Map`)
// ---------------------------------------------------------------------------

fn build_fn_map_decode_entry(
  plan: &CodecModulePlan,
  spec: &MapShapeDecoderSpec,
  env: &CompileEnv<'_>,
) -> Result<Function, PerceusCodegenError> {
  let _ = plan;
  let _ = &spec.key;
  let io = env.import_offset;
  let root_ty = &spec.node_types[spec.graph.root];
  let root_vt = wasm_val_type(root_ty.as_ref());
  let root_fn = spec.node_fn_indices[spec.graph.root];
  let res_ty = result_str_err_type(root_ty.clone());
  let r_layout = env
    .registry
    .lookup_enum_spec(None, res_ty.as_ref(), None)
    .ok_or_else(|| PerceusCodegenError::new("$map_dec_entry", "missing Result layout"))?;
  let ok_idx = r_layout.resolve_variant_index(&EdnTag::new("ok"), None).unwrap_or(0) as i32;
  let err_idx = r_layout.resolve_variant_index(&EdnTag::new("err"), None).unwrap_or(1) as i32;
  let (err_addr, err_len) = env.registry.lookup_string(b"map value failed DataShape validation");

  // Param 0: input_ptr (i32); Locals: 1=out_box, 2=ok, 3=res_ptr, 4=val_i32, 5=val_f64
  let mut f = Function::new([(4, ValType::I32), (1, ValType::F64)]);

  f.instruction(&Instruction::I32Const(24));
  f.instruction(&Instruction::Call(io + FN_ALLOC));
  f.instruction(&Instruction::LocalTee(1));
  f.instruction(&Instruction::I32Const(24 << 16));
  f.instruction(&Instruction::I32Store(mem_i32(4)));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::Call(root_fn));
  f.instruction(&Instruction::LocalSet(2));

  match root_vt {
    ValType::F64 => {
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::F64Load(mem_f64(8)));
      f.instruction(&Instruction::LocalSet(5));
    }
    _ => {
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(4));
    }
  }

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::Call(io + FN_FREE));
  // Consume input heap value!
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::Call(io + FN_RC_DROP));

  f.instruction(&Instruction::I32Const(r_layout.total_bytes));
  f.instruction(&Instruction::Call(io + FN_ALLOC));
  f.instruction(&Instruction::LocalTee(3));
  f.instruction(&Instruction::I32Const(r_layout.kind_and_size));
  f.instruction(&Instruction::I32Store(mem_i32(4)));

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(ok_idx));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(3));
    match root_vt {
      ValType::F64 => {
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::F64Store(mem_f64(16)));
      }
      _ => {
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Store(mem_i32(16)));
      }
    }
  }
  f.instruction(&Instruction::Else);
  {
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(err_idx));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(err_addr));
    f.instruction(&Instruction::I32Const(err_len));
    f.instruction(&Instruction::Call(io + FN_STR_FROM_RODATA));
    f.instruction(&Instruction::I32Store(mem_i32(16)));
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::End);
  Ok(f)
}

fn build_fn_map_decode_node(
  plan: &CodecModulePlan,
  spec: &MapShapeDecoderSpec,
  node_idx: usize,
  env: &CompileEnv<'_>,
  _type_sec: &mut TypeSection,
  _sig_cache: &mut HashMap<(Vec<ValType>, Vec<ValType>), u32>,
) -> Result<Function, PerceusCodegenError> {
  let _ = plan;
  let io = env.import_offset;
  let node = &spec.graph.nodes[node_idx];
  let node_ty = &spec.node_types[node_idx];

  let field_slot_count = match node {
    ShapeNode::Struct { fields, .. } => fields.len(),
    ShapeNode::Tuple(slots) => slots.len(),
    ShapeNode::Enum { variants, .. } => variants.iter().map(|(_, ps)| ps.len()).max().unwrap_or(0),
    ShapeNode::Map { .. } => 2,
    _ => 0,
  };

  // Params: 0=in_val(in_vt), 1=out_box(i32)
  // Scratch locals: 2=tag, 3=p, 4=len, 5=i, 6=coll, 7=k_ptr, 8=v_ptr, 9=tmp, 10=num_f64
  let base_i32 = 8u32;
  let extra_i32 = base_i32 + (field_slot_count as u32) * 2;
  let extra_f64 = 1u32 + (field_slot_count as u32);
  let seen_local = |k: usize| -> u32 { 2 + base_i32 + (k as u32) * 2 };
  let val_i32_local = |k: usize| -> u32 { 2 + base_i32 + (k as u32) * 2 + 1 };
  let val_f64_local = |k: usize| -> u32 { 2 + extra_i32 + 1 + (k as u32) };
  let num_f64 = 2 + extra_i32;
  let matched_field = 6;

  let mut f = Function::new([(extra_i32, ValType::I32), (extra_f64, ValType::F64)]);

  if let ShapeNode::Ref(inner) = node {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::Call(spec.node_fn_indices[*inner]));
    f.instruction(&Instruction::End);
    return Ok(f);
  }

  let wire_node_mode = match &spec.input_kind {
    MapDecodeInputKind::JsonValue => Some(true),
    MapDecodeInputKind::EdnValue => Some(false),
    MapDecodeInputKind::TypedMap { val_ty, .. } if node_idx != spec.graph.root => {
      if is_nominal_named(val_ty.as_ref(), "JsonValue") {
        Some(true)
      } else if is_nominal_named(val_ty.as_ref(), "EdnValue") {
        Some(false)
      } else {
        None
      }
    }
    _ => None,
  };

  match (&spec.input_kind, wire_node_mode) {
    (_, Some(is_jv)) => {
      let dyn_ty = CalcitTypeAnnotation::TypeRef(
        Arc::from(if is_jv { "calcit.core/JsonValue" } else { "calcit.core/EdnValue" }),
        Arc::new(Vec::new()),
      );
      let d_layout = env
        .registry
        .lookup_enum_spec(None, &dyn_ty, None)
        .ok_or_else(|| PerceusCodegenError::new("$map_dec", "missing JsonValue/EdnValue layout"))?;
      let v_null = d_layout
        .resolve_variant_index(&EdnTag::new(if is_jv { "null" } else { "nil" }), None)
        .unwrap_or(0) as i32;
      let v_bool = d_layout.resolve_variant_index(&EdnTag::new("bool"), None).unwrap_or(1) as i32;
      let v_num = d_layout.resolve_variant_index(&EdnTag::new("number"), None).unwrap_or(2) as i32;
      let v_str = d_layout.resolve_variant_index(&EdnTag::new("string"), None).unwrap_or(3) as i32;
      let v_tag_ev = d_layout.resolve_variant_index(&EdnTag::new("tag"), None).unwrap_or(99) as i32;
      let v_arr = d_layout
        .resolve_variant_index(&EdnTag::new(if is_jv { "array" } else { "list" }), None)
        .unwrap_or(4) as i32;
      let v_set_ev = d_layout.resolve_variant_index(&EdnTag::new("set"), None).unwrap_or(99) as i32;
      let v_obj = d_layout
        .resolve_variant_index(&EdnTag::new(if is_jv { "object" } else { "map" }), None)
        .unwrap_or(5) as i32;

      if (is_jv && is_nominal_named(node_ty.as_ref(), "JsonValue")) || (!is_jv && is_nominal_named(node_ty.as_ref(), "EdnValue")) {
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::Call(io + FN_RC_DUP));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Store(mem_i32(8)));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::End);
        return Ok(f);
      }

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(2));

      match node {
        ShapeNode::Nil | ShapeNode::Unit => {
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Const(v_null));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);
          f.instruction(&Instruction::I32Const(0));
        }
        ShapeNode::Bool => {
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Const(v_bool));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Load(mem_i32(16)));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);
          f.instruction(&Instruction::I32Const(0));
        }
        ShapeNode::Number | ShapeNode::Numeric(_) => {
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Const(v_num));
          f.instruction(&Instruction::I32Ne);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::F64Load(mem_f64(16)));
          f.instruction(&Instruction::LocalSet(num_f64));
          if let ShapeNode::Numeric(kind) = node {
            emit_validate_numeric_refinement(&mut f, *kind, num_f64);
          }
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::LocalGet(num_f64));
          f.instruction(&Instruction::F64Store(mem_f64(8)));
          f.instruction(&Instruction::I32Const(1));
        }
        ShapeNode::String | ShapeNode::Symbol => {
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Const(v_str));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Load(mem_i32(16)));
          f.instruction(&Instruction::LocalTee(3));
          f.instruction(&Instruction::Call(io + FN_RC_DUP));
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::LocalGet(3));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);
          f.instruction(&Instruction::I32Const(0));
        }
        ShapeNode::Tag => {
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Const(v_str));
          f.instruction(&Instruction::I32Eq);
          if !is_jv {
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I32Const(v_tag_ev));
            f.instruction(&Instruction::I32Eq);
            f.instruction(&Instruction::I32Or);
          }
          f.instruction(&Instruction::If(BlockType::Empty));
          {
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Load(mem_i32(16)));
            f.instruction(&Instruction::LocalTee(3));
            f.instruction(&Instruction::I32Const(12));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(7));
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::LocalSet(4));
            for (tname, &tid) in &env.registry.tag_ids {
              emit_bytes_eq_const(&mut f, 7, 4, tname.as_bytes());
              f.instruction(&Instruction::If(BlockType::Empty));
              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::I32Const(tid));
              f.instruction(&Instruction::I32Store(mem_i32(8)));
              f.instruction(&Instruction::I32Const(1));
              f.instruction(&Instruction::Return);
              f.instruction(&Instruction::End);
            }
          }
          f.instruction(&Instruction::End);
          f.instruction(&Instruction::I32Const(0));
        }
        ShapeNode::MapOption { inner, .. } => {
          let opt_layout = env
            .registry
            .lookup_enum_spec(None, node_ty.as_ref(), None)
            .ok_or_else(|| PerceusCodegenError::new("$map_dec", "missing Option layout"))?;
          let some_idx = opt_layout.resolve_variant_index(&EdnTag::new("some"), None).unwrap_or(0) as i32;
          let none_idx = opt_layout.resolve_variant_index(&EdnTag::new("none"), None).unwrap_or(1) as i32;
          let inner_vt = wasm_val_type(spec.node_types[*inner].as_ref());

          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Const(v_null));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::If(BlockType::Empty));
          {
            f.instruction(&Instruction::I32Const(opt_layout.total_bytes));
            f.instruction(&Instruction::Call(io + FN_ALLOC));
            f.instruction(&Instruction::LocalTee(6));
            f.instruction(&Instruction::I32Const(opt_layout.kind_and_size));
            f.instruction(&Instruction::I32Store(mem_i32(4)));
            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::I32Const(none_idx));
            f.instruction(&Instruction::I32Store(mem_i32(8)));
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::I32Store(mem_i32(8)));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::Return);
          }
          f.instruction(&Instruction::End);

          if option_needs_tagged_some(&spec.graph, *inner) {
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I32Const(v_arr));
            f.instruction(&Instruction::I32Ne);
            f.instruction(&Instruction::If(BlockType::Empty));
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::Return);
            f.instruction(&Instruction::End);

            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Load(mem_i32(16)));
            f.instruction(&Instruction::LocalTee(3));
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::I32Const(2));
            f.instruction(&Instruction::I32Ne);
            f.instruction(&Instruction::If(BlockType::Empty));
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::Return);
            f.instruction(&Instruction::End);

            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::I32Load(mem_i32(16)));
            f.instruction(&Instruction::LocalTee(7));
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::LocalTee(8));
            f.instruction(&Instruction::I32Const(v_str));
            f.instruction(&Instruction::I32Eq);
            if !is_jv {
              f.instruction(&Instruction::LocalGet(8));
              f.instruction(&Instruction::I32Const(v_tag_ev));
              f.instruction(&Instruction::I32Eq);
              f.instruction(&Instruction::I32Or);
            }
            f.instruction(&Instruction::I32Eqz);
            f.instruction(&Instruction::If(BlockType::Empty));
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::Return);
            f.instruction(&Instruction::End);

            f.instruction(&Instruction::LocalGet(7));
            f.instruction(&Instruction::I32Load(mem_i32(16)));
            f.instruction(&Instruction::LocalTee(7));
            f.instruction(&Instruction::I32Const(12));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(8));
            f.instruction(&Instruction::LocalGet(7));
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::LocalSet(9));
            emit_bytes_eq_const(&mut f, 8, 9, b"some");
            f.instruction(&Instruction::I32Eqz);
            f.instruction(&Instruction::If(BlockType::Empty));
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::Return);
            f.instruction(&Instruction::End);

            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::I32Load(mem_i32(24)));
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::Call(spec.node_fn_indices[*inner]));
            f.instruction(&Instruction::I32Eqz);
            f.instruction(&Instruction::If(BlockType::Empty));
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::Return);
            f.instruction(&Instruction::End);
          } else {
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::Call(spec.node_fn_indices[*inner]));
            f.instruction(&Instruction::I32Eqz);
            f.instruction(&Instruction::If(BlockType::Empty));
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::Return);
            f.instruction(&Instruction::End);
          }

          match inner_vt {
            ValType::F64 => {
              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::F64Load(mem_f64(8)));
              f.instruction(&Instruction::LocalSet(num_f64));
            }
            _ => {
              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::I32Load(mem_i32(8)));
              f.instruction(&Instruction::LocalSet(3));
            }
          }

          f.instruction(&Instruction::I32Const(opt_layout.total_bytes));
          f.instruction(&Instruction::Call(io + FN_ALLOC));
          f.instruction(&Instruction::LocalTee(6));
          f.instruction(&Instruction::I32Const(opt_layout.kind_and_size));
          f.instruction(&Instruction::I32Store(mem_i32(4)));
          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::I32Const(some_idx));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
          f.instruction(&Instruction::LocalGet(6));
          match inner_vt {
            ValType::F64 => {
              f.instruction(&Instruction::LocalGet(num_f64));
              f.instruction(&Instruction::F64Store(mem_f64(16)));
            }
            _ => {
              f.instruction(&Instruction::LocalGet(3));
              f.instruction(&Instruction::I32Store(mem_i32(16)));
            }
          }
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
          f.instruction(&Instruction::I32Const(1));
        }
        ShapeNode::List(inner) | ShapeNode::Set(inner) => {
          let is_set = matches!(node, ShapeNode::Set(_));
          let inner_ty = &spec.node_types[*inner];
          let inner_vt = wasm_val_type(inner_ty.as_ref());
          let inner_heap = classify_ownership(inner_ty.as_ref()).is_heap_managed() && inner_vt == ValType::I32;
          let desc_id = match (is_set, inner_heap) {
            (false, false) => DESC_LIST_SCALAR,
            (false, true) => DESC_LIST_HEAP,
            (true, false) => DESC_SET_SCALAR,
            (true, true) => DESC_SET_HEAP,
          };

          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Const(v_arr));
          f.instruction(&Instruction::I32Eq);
          if !is_jv && is_set {
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I32Const(v_set_ev));
            f.instruction(&Instruction::I32Eq);
            f.instruction(&Instruction::I32Or);
          }
          f.instruction(&Instruction::I32Eqz);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Load(mem_i32(16)));
          f.instruction(&Instruction::LocalTee(3));
          f.instruction(&Instruction::I32Load(mem_i32(8)));
          f.instruction(&Instruction::LocalSet(4));

          f.instruction(&Instruction::I32Const(16));
          f.instruction(&Instruction::Call(io + FN_ALLOC));
          f.instruction(&Instruction::LocalTee(6));
          f.instruction(&Instruction::I32Const((16 << 16) | (desc_id & 0xFFFF)));
          f.instruction(&Instruction::I32Store(mem_i32(4)));
          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::I32Store(mem_i32(12)));

          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::LocalSet(5));
          f.instruction(&Instruction::Block(BlockType::Empty));
          f.instruction(&Instruction::Loop(BlockType::Empty));
          {
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::LocalGet(4));
            f.instruction(&Instruction::I32GeU);
            f.instruction(&Instruction::BrIf(1));

            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::I32Const(3));
            f.instruction(&Instruction::I32Shl);
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::I32Load(mem_i32(16)));
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::Call(spec.node_fn_indices[*inner]));
            f.instruction(&Instruction::I32Eqz);
            f.instruction(&Instruction::If(BlockType::Empty));
            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::Call(io + FN_RC_DROP));
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::Return);
            f.instruction(&Instruction::End);

            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::LocalSet(9));

            if is_set {
              f.instruction(&Instruction::I32Const(0));
              f.instruction(&Instruction::LocalSet(7));
              f.instruction(&Instruction::Block(BlockType::Empty));
              f.instruction(&Instruction::Loop(BlockType::Empty));
              {
                f.instruction(&Instruction::LocalGet(7));
                f.instruction(&Instruction::LocalGet(9));
                f.instruction(&Instruction::I32GeU);
                f.instruction(&Instruction::BrIf(1));

                f.instruction(&Instruction::LocalGet(6));
                f.instruction(&Instruction::LocalGet(7));
                f.instruction(&Instruction::I32Const(3));
                f.instruction(&Instruction::I32Shl);
                f.instruction(&Instruction::I32Add);
                match inner_vt {
                  ValType::F64 => {
                    f.instruction(&Instruction::F64Load(mem_f64(16)));
                    f.instruction(&Instruction::LocalGet(1));
                    f.instruction(&Instruction::F64Load(mem_f64(8)));
                    f.instruction(&Instruction::F64Eq);
                  }
                  _ if inner_heap => {
                    f.instruction(&Instruction::I32Load(mem_i32(16)));
                    f.instruction(&Instruction::LocalGet(1));
                    f.instruction(&Instruction::I32Load(mem_i32(8)));
                    f.instruction(&Instruction::Call(io + FN_DISPATCH_EQ_BORROW));
                  }
                  _ => {
                    f.instruction(&Instruction::I32Load(mem_i32(16)));
                    f.instruction(&Instruction::LocalGet(1));
                    f.instruction(&Instruction::I32Load(mem_i32(8)));
                    f.instruction(&Instruction::I32Eq);
                  }
                }
                f.instruction(&Instruction::If(BlockType::Empty));
                {
                  if inner_heap {
                    f.instruction(&Instruction::LocalGet(1));
                    f.instruction(&Instruction::I32Load(mem_i32(8)));
                    f.instruction(&Instruction::Call(io + FN_RC_DROP));
                  }
                  f.instruction(&Instruction::LocalGet(6));
                  f.instruction(&Instruction::Call(io + FN_RC_DROP));
                  f.instruction(&Instruction::I32Const(0));
                  f.instruction(&Instruction::Return);
                }
                f.instruction(&Instruction::End);

                f.instruction(&Instruction::LocalGet(7));
                f.instruction(&Instruction::I32Const(1));
                f.instruction(&Instruction::I32Add);
                f.instruction(&Instruction::LocalSet(7));
                f.instruction(&Instruction::Br(0));
              }
              f.instruction(&Instruction::End);
              f.instruction(&Instruction::End);
            }

            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::I32Const(desc_id));
            f.instruction(&Instruction::Call(io + FN_LIST_PREPARE_APPEND));
            f.instruction(&Instruction::LocalTee(6));
            f.instruction(&Instruction::LocalGet(9));
            f.instruction(&Instruction::I32Const(3));
            f.instruction(&Instruction::I32Shl);
            f.instruction(&Instruction::I32Add);
            match inner_vt {
              ValType::F64 => {
                f.instruction(&Instruction::LocalGet(1));
                f.instruction(&Instruction::F64Load(mem_f64(8)));
                f.instruction(&Instruction::F64Store(mem_f64(16)));
              }
              _ => {
                f.instruction(&Instruction::LocalGet(1));
                f.instruction(&Instruction::I32Load(mem_i32(8)));
                f.instruction(&Instruction::I32Store(mem_i32(16)));
              }
            }

            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(5));
            f.instruction(&Instruction::Br(0));
          }
          f.instruction(&Instruction::End);
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
          f.instruction(&Instruction::I32Const(1));
        }
        ShapeNode::Struct { name, fields, .. } => {
          let s_layout = env
            .registry
            .lookup_struct_spec(None, node_ty.as_ref(), None)
            .ok_or_else(|| PerceusCodegenError::new("$map_dec", format!("missing struct layout for `{name}`")))?;

          let emit_cleanup_seen = |f: &mut Function| {
            for (fi, (_, fnode)) in fields.iter().enumerate() {
              let fty = &spec.node_types[*fnode];
              if classify_ownership(fty.as_ref()).is_heap_managed() && wasm_val_type(fty.as_ref()) == ValType::I32 {
                f.instruction(&Instruction::LocalGet(seen_local(fi)));
                f.instruction(&Instruction::If(BlockType::Empty));
                f.instruction(&Instruction::LocalGet(val_i32_local(fi)));
                f.instruction(&Instruction::Call(io + FN_RC_DROP));
                f.instruction(&Instruction::End);
              }
            }
          };

          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Const(v_obj));
          f.instruction(&Instruction::I32Ne);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Load(mem_i32(16)));
          f.instruction(&Instruction::LocalTee(3));
          f.instruction(&Instruction::I32Load(mem_i32(8)));
          f.instruction(&Instruction::LocalSet(4));

          for fi in 0..fields.len() {
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::LocalSet(seen_local(fi)));
          }

          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::LocalSet(5));
          f.instruction(&Instruction::Block(BlockType::Empty));
          f.instruction(&Instruction::Loop(BlockType::Empty));
          {
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::LocalGet(4));
            f.instruction(&Instruction::I32GeU);
            f.instruction(&Instruction::BrIf(1));
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::LocalSet(matched_field));

            // Entry key and value in `map = local 3`
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::I32Const(4));
            f.instruction(&Instruction::I32Shl);
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalTee(9));
            f.instruction(&Instruction::I32Load(mem_i32(16)));
            f.instruction(&Instruction::LocalSet(7));
            f.instruction(&Instruction::LocalGet(9));
            f.instruction(&Instruction::I32Load(mem_i32(24)));
            f.instruction(&Instruction::LocalSet(8));

            // For EdnValue map, unwrap `:tag` / `:string` key string into `local 7`
            if !is_jv {
              f.instruction(&Instruction::LocalGet(7));
              f.instruction(&Instruction::I32Load(mem_i32(8)));
              f.instruction(&Instruction::LocalTee(9));
              f.instruction(&Instruction::I32Const(v_tag_ev));
              f.instruction(&Instruction::I32Eq);
              f.instruction(&Instruction::LocalGet(9));
              f.instruction(&Instruction::I32Const(v_str));
              f.instruction(&Instruction::I32Eq);
              f.instruction(&Instruction::I32Or);
              f.instruction(&Instruction::If(BlockType::Empty));
              f.instruction(&Instruction::LocalGet(7));
              f.instruction(&Instruction::I32Load(mem_i32(16)));
              f.instruction(&Instruction::LocalSet(7));
              f.instruction(&Instruction::Else);
              f.instruction(&Instruction::I32Const(0));
              f.instruction(&Instruction::LocalSet(7));
              f.instruction(&Instruction::End);
            }

            f.instruction(&Instruction::LocalGet(7));
            f.instruction(&Instruction::If(BlockType::Empty));
            {
              f.instruction(&Instruction::LocalGet(7));
              f.instruction(&Instruction::I32Const(12));
              f.instruction(&Instruction::I32Add);
              f.instruction(&Instruction::LocalSet(9));
              f.instruction(&Instruction::LocalGet(7));
              f.instruction(&Instruction::I32Load(mem_i32(8)));
              f.instruction(&Instruction::LocalSet(7));

              for (fi, (fname, fnode)) in fields.iter().enumerate() {
                emit_bytes_eq_const(&mut f, 9, 7, fname.as_bytes());
                f.instruction(&Instruction::If(BlockType::Empty));
                {
                  let fty = &spec.node_types[*fnode];
                  let fvt = wasm_val_type(fty.as_ref());
                  let fheap = classify_ownership(fty.as_ref()).is_heap_managed() && fvt == ValType::I32;
                  if fheap {
                    f.instruction(&Instruction::LocalGet(seen_local(fi)));
                    f.instruction(&Instruction::If(BlockType::Empty));
                    f.instruction(&Instruction::LocalGet(val_i32_local(fi)));
                    f.instruction(&Instruction::Call(io + FN_RC_DROP));
                    f.instruction(&Instruction::I32Const(0));
                    f.instruction(&Instruction::LocalSet(seen_local(fi)));
                    f.instruction(&Instruction::End);
                  }

                  f.instruction(&Instruction::LocalGet(8));
                  f.instruction(&Instruction::LocalGet(1));
                  f.instruction(&Instruction::Call(spec.node_fn_indices[*fnode]));
                  f.instruction(&Instruction::I32Eqz);
                  f.instruction(&Instruction::If(BlockType::Empty));
                  emit_cleanup_seen(&mut f);
                  f.instruction(&Instruction::I32Const(0));
                  f.instruction(&Instruction::Return);
                  f.instruction(&Instruction::End);

                  match fvt {
                    ValType::F64 => {
                      f.instruction(&Instruction::LocalGet(1));
                      f.instruction(&Instruction::F64Load(mem_f64(8)));
                      f.instruction(&Instruction::LocalSet(val_f64_local(fi)));
                    }
                    _ => {
                      f.instruction(&Instruction::LocalGet(1));
                      f.instruction(&Instruction::I32Load(mem_i32(8)));
                      f.instruction(&Instruction::LocalSet(val_i32_local(fi)));
                    }
                  }
                  f.instruction(&Instruction::I32Const(1));
                  f.instruction(&Instruction::LocalSet(seen_local(fi)));
                  f.instruction(&Instruction::I32Const(1));
                  f.instruction(&Instruction::LocalSet(matched_field));
                }
                f.instruction(&Instruction::End);
              }
            }
            f.instruction(&Instruction::End);

            f.instruction(&Instruction::LocalGet(matched_field));
            f.instruction(&Instruction::I32Eqz);
            f.instruction(&Instruction::If(BlockType::Empty));
            emit_cleanup_seen(&mut f);
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::Return);
            f.instruction(&Instruction::End);

            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(5));
            f.instruction(&Instruction::Br(0));
          }
          f.instruction(&Instruction::End);
          f.instruction(&Instruction::End);

          for (fi, (_, fnode)) in fields.iter().enumerate() {
            let fty = &spec.node_types[*fnode];
            f.instruction(&Instruction::LocalGet(seen_local(fi)));
            f.instruction(&Instruction::I32Eqz);
            f.instruction(&Instruction::If(BlockType::Empty));
            if matches!(spec.graph.nodes[*fnode], ShapeNode::MapOption { .. }) || fty.is_option_type() {
              let opt_layout = env
                .registry
                .lookup_enum_spec(None, fty.as_ref(), None)
                .ok_or_else(|| PerceusCodegenError::new("$map_dec", "missing Option field layout"))?;
              let none_idx = opt_layout.resolve_variant_index(&EdnTag::new("none"), None).unwrap_or(1) as i32;
              f.instruction(&Instruction::I32Const(opt_layout.total_bytes));
              f.instruction(&Instruction::Call(io + FN_ALLOC));
              f.instruction(&Instruction::LocalTee(9));
              f.instruction(&Instruction::I32Const(opt_layout.kind_and_size));
              f.instruction(&Instruction::I32Store(mem_i32(4)));
              f.instruction(&Instruction::LocalGet(9));
              f.instruction(&Instruction::I32Const(none_idx));
              f.instruction(&Instruction::I32Store(mem_i32(8)));
              f.instruction(&Instruction::LocalGet(9));
              f.instruction(&Instruction::LocalSet(val_i32_local(fi)));
              f.instruction(&Instruction::I32Const(1));
              f.instruction(&Instruction::LocalSet(seen_local(fi)));
            } else {
              emit_cleanup_seen(&mut f);
              f.instruction(&Instruction::I32Const(0));
              f.instruction(&Instruction::Return);
            }
            f.instruction(&Instruction::End);
          }

          f.instruction(&Instruction::I32Const(s_layout.total_bytes));
          f.instruction(&Instruction::Call(io + FN_ALLOC));
          f.instruction(&Instruction::LocalTee(6));
          f.instruction(&Instruction::I32Const(s_layout.kind_and_size));
          f.instruction(&Instruction::I32Store(mem_i32(4)));

          for (fi, (fname, fnode)) in fields.iter().enumerate() {
            let layout_idx = s_layout
              .resolve_field_index(&EdnTag::new(fname.as_str()), None)
              .ok_or_else(|| PerceusCodegenError::new("$map_dec", format!("unknown struct field `{fname}`")))?;
            let offset = s_layout.field_offset(layout_idx);
            f.instruction(&Instruction::LocalGet(6));
            match wasm_val_type(spec.node_types[*fnode].as_ref()) {
              ValType::F64 => {
                f.instruction(&Instruction::LocalGet(val_f64_local(fi)));
                f.instruction(&Instruction::F64Store(mem_f64(offset)));
              }
              _ => {
                f.instruction(&Instruction::LocalGet(val_i32_local(fi)));
                f.instruction(&Instruction::I32Store(mem_i32(offset)));
              }
            }
          }
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
          f.instruction(&Instruction::I32Const(1));
        }
        ShapeNode::Map { key, value } => {
          let kt = &spec.node_types[*key];
          let vt = &spec.node_types[*value];
          let k_vt = wasm_val_type(kt.as_ref());
          let v_vt = wasm_val_type(vt.as_ref());
          let k_heap = classify_ownership(kt.as_ref()).is_heap_managed() && k_vt == ValType::I32;
          let v_heap = classify_ownership(vt.as_ref()).is_heap_managed() && v_vt == ValType::I32;
          let m_desc = map_desc_id(k_heap, v_heap);

          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Const(v_obj));
          f.instruction(&Instruction::I32Ne);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Load(mem_i32(16)));
          f.instruction(&Instruction::LocalTee(3));
          f.instruction(&Instruction::I32Load(mem_i32(8)));
          f.instruction(&Instruction::LocalSet(4));

          f.instruction(&Instruction::I32Const(16));
          f.instruction(&Instruction::Call(io + FN_ALLOC));
          f.instruction(&Instruction::LocalTee(6));
          f.instruction(&Instruction::I32Const((16 << 16) | (m_desc & 0xFFFF)));
          f.instruction(&Instruction::I32Store(mem_i32(4)));
          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::I32Store(mem_i32(12)));

          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::LocalSet(5));
          f.instruction(&Instruction::Block(BlockType::Empty));
          f.instruction(&Instruction::Loop(BlockType::Empty));
          {
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::LocalGet(4));
            f.instruction(&Instruction::I32GeU);
            f.instruction(&Instruction::BrIf(1));

            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::I32Const(4));
            f.instruction(&Instruction::I32Shl);
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalTee(9));
            f.instruction(&Instruction::I32Load(mem_i32(16)));
            f.instruction(&Instruction::LocalSet(7));
            f.instruction(&Instruction::LocalGet(9));
            f.instruction(&Instruction::I32Load(mem_i32(24)));
            f.instruction(&Instruction::LocalSet(8));

            // For JsonValue object, key `local 7` is a raw `DESC_STRING`; wrap or match for Tag/String
            if is_jv {
              if matches!(spec.graph.nodes[*key], ShapeNode::String) {
                f.instruction(&Instruction::LocalGet(7));
                f.instruction(&Instruction::Call(io + FN_RC_DUP));
              } else if matches!(spec.graph.nodes[*key], ShapeNode::Tag) {
                f.instruction(&Instruction::LocalGet(7));
                f.instruction(&Instruction::I32Const(12));
                f.instruction(&Instruction::I32Add);
                f.instruction(&Instruction::LocalSet(9));
                f.instruction(&Instruction::LocalGet(7));
                f.instruction(&Instruction::I32Load(mem_i32(8)));
                f.instruction(&Instruction::LocalSet(7));
                let mut open = 0usize;
                for (tname, &tid) in &env.registry.tag_ids {
                  emit_bytes_eq_const(&mut f, 9, 7, tname.as_bytes());
                  f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
                  open += 1;
                  f.instruction(&Instruction::I32Const(tid));
                  f.instruction(&Instruction::Else);
                }
                f.instruction(&Instruction::I32Const(0));
                for _ in 0..open {
                  f.instruction(&Instruction::End);
                }
                f.instruction(&Instruction::LocalTee(7));
                f.instruction(&Instruction::I32Eqz);
                f.instruction(&Instruction::If(BlockType::Empty));
                f.instruction(&Instruction::LocalGet(6));
                f.instruction(&Instruction::Call(io + FN_RC_DROP));
                f.instruction(&Instruction::I32Const(0));
                f.instruction(&Instruction::Return);
                f.instruction(&Instruction::End);
              } else {
                f.instruction(&Instruction::LocalGet(6));
                f.instruction(&Instruction::Call(io + FN_RC_DROP));
                f.instruction(&Instruction::I32Const(0));
                f.instruction(&Instruction::Return);
              }
            } else {
              f.instruction(&Instruction::LocalGet(7));
              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::Call(spec.node_fn_indices[*key]));
              f.instruction(&Instruction::I32Eqz);
              f.instruction(&Instruction::If(BlockType::Empty));
              f.instruction(&Instruction::LocalGet(6));
              f.instruction(&Instruction::Call(io + FN_RC_DROP));
              f.instruction(&Instruction::I32Const(0));
              f.instruction(&Instruction::Return);
              f.instruction(&Instruction::End);
              match k_vt {
                ValType::F64 => {
                  f.instruction(&Instruction::LocalGet(1));
                  f.instruction(&Instruction::F64Load(mem_f64(8)));
                  f.instruction(&Instruction::LocalSet(num_f64));
                }
                _ => {
                  f.instruction(&Instruction::LocalGet(1));
                  f.instruction(&Instruction::I32Load(mem_i32(8)));
                  f.instruction(&Instruction::LocalSet(7));
                }
              }
            }

            let key_local = if k_vt == ValType::F64 { num_f64 } else { 7 };
            emit_reject_decoded_key_collision(&mut f, io, 6, 9, key_local, k_vt, k_heap);

            f.instruction(&Instruction::LocalGet(8));
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::Call(spec.node_fn_indices[*value]));
            f.instruction(&Instruction::I32Eqz);
            f.instruction(&Instruction::If(BlockType::Empty));
            if k_heap {
              f.instruction(&Instruction::LocalGet(7));
              f.instruction(&Instruction::Call(io + FN_RC_DROP));
            }
            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::Call(io + FN_RC_DROP));
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::Return);
            f.instruction(&Instruction::End);

            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::LocalSet(9));
            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::I32Const(m_desc));
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::Call(io + FN_MAP_PREPARE_INSERT));
            f.instruction(&Instruction::LocalTee(6));
            f.instruction(&Instruction::LocalGet(9));
            f.instruction(&Instruction::I32Const(4));
            f.instruction(&Instruction::I32Shl);
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalTee(9));
            match k_vt {
              ValType::F64 => {
                f.instruction(&Instruction::LocalGet(num_f64));
                f.instruction(&Instruction::F64Store(mem_f64(16)));
              }
              _ => {
                f.instruction(&Instruction::LocalGet(7));
                f.instruction(&Instruction::I32Store(mem_i32(16)));
              }
            }
            f.instruction(&Instruction::LocalGet(9));
            match v_vt {
              ValType::F64 => {
                f.instruction(&Instruction::LocalGet(1));
                f.instruction(&Instruction::F64Load(mem_f64(8)));
                f.instruction(&Instruction::F64Store(mem_f64(24)));
              }
              _ => {
                f.instruction(&Instruction::LocalGet(1));
                f.instruction(&Instruction::I32Load(mem_i32(8)));
                f.instruction(&Instruction::I32Store(mem_i32(24)));
              }
            }

            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(5));
            f.instruction(&Instruction::Br(0));
          }
          f.instruction(&Instruction::End);
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
          f.instruction(&Instruction::I32Const(1));
        }
        ShapeNode::Enum { variants, .. } => {
          let e_layout = env
            .registry
            .lookup_enum_spec(None, node_ty.as_ref(), None)
            .ok_or_else(|| PerceusCodegenError::new("$map_dec", "missing enum layout"))?;

          // 0-arity variant encoded as `"variant"` string or `:variant` tag
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Const(v_str));
          f.instruction(&Instruction::I32Eq);
          if !is_jv {
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I32Const(v_tag_ev));
            f.instruction(&Instruction::I32Eq);
            f.instruction(&Instruction::I32Or);
          }
          f.instruction(&Instruction::If(BlockType::Empty));
          {
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Load(mem_i32(16)));
            f.instruction(&Instruction::LocalTee(3));
            f.instruction(&Instruction::I32Const(12));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(7));
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::LocalSet(4));
            for (vname, payloads) in variants {
              if !payloads.is_empty() {
                continue;
              }
              let v_idx = e_layout
                .resolve_variant_index(&EdnTag::new(vname.as_str()), None)
                .ok_or_else(|| PerceusCodegenError::new("$map_dec", "missing variant"))? as i32;
              emit_bytes_eq_const(&mut f, 7, 4, vname.as_bytes());
              f.instruction(&Instruction::If(BlockType::Empty));
              f.instruction(&Instruction::I32Const(e_layout.total_bytes));
              f.instruction(&Instruction::Call(io + FN_ALLOC));
              f.instruction(&Instruction::LocalTee(6));
              f.instruction(&Instruction::I32Const(e_layout.kind_and_size));
              f.instruction(&Instruction::I32Store(mem_i32(4)));
              f.instruction(&Instruction::LocalGet(6));
              f.instruction(&Instruction::I32Const(v_idx));
              f.instruction(&Instruction::I32Store(mem_i32(8)));
              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::LocalGet(6));
              f.instruction(&Instruction::I32Store(mem_i32(8)));
              f.instruction(&Instruction::I32Const(1));
              f.instruction(&Instruction::Return);
              f.instruction(&Instruction::End);
            }
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::Return);
          }
          f.instruction(&Instruction::End);

          // Array `["variant", p0, ...]`
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Const(v_arr));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::If(BlockType::Empty));
          {
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Load(mem_i32(16)));
            f.instruction(&Instruction::LocalTee(3));
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::LocalTee(4));
            f.instruction(&Instruction::I32Eqz);
            f.instruction(&Instruction::If(BlockType::Empty));
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::Return);
            f.instruction(&Instruction::End);

            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::I32Load(mem_i32(16)));
            f.instruction(&Instruction::LocalTee(9));
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::LocalTee(8));
            f.instruction(&Instruction::I32Const(v_str));
            f.instruction(&Instruction::I32Eq);
            if !is_jv {
              f.instruction(&Instruction::LocalGet(8));
              f.instruction(&Instruction::I32Const(v_tag_ev));
              f.instruction(&Instruction::I32Eq);
              f.instruction(&Instruction::I32Or);
            }
            f.instruction(&Instruction::I32Eqz);
            f.instruction(&Instruction::If(BlockType::Empty));
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::Return);
            f.instruction(&Instruction::End);

            f.instruction(&Instruction::LocalGet(9));
            f.instruction(&Instruction::I32Load(mem_i32(16)));
            f.instruction(&Instruction::LocalTee(9));
            f.instruction(&Instruction::I32Const(12));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(7));
            f.instruction(&Instruction::LocalGet(9));
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::LocalSet(8));

            for (vname, payloads) in variants {
              let v_idx = e_layout
                .resolve_variant_index(&EdnTag::new(vname.as_str()), None)
                .ok_or_else(|| PerceusCodegenError::new("$map_dec", "missing variant"))? as i32;
              emit_bytes_eq_const(&mut f, 7, 8, vname.as_bytes());
              f.instruction(&Instruction::If(BlockType::Empty));
              {
                f.instruction(&Instruction::LocalGet(4));
                f.instruction(&Instruction::I32Const((1 + payloads.len()) as i32));
                f.instruction(&Instruction::I32Ne);
                f.instruction(&Instruction::If(BlockType::Empty));
                f.instruction(&Instruction::I32Const(0));
                f.instruction(&Instruction::Return);
                f.instruction(&Instruction::End);

                for (pi, &pnode) in payloads.iter().enumerate() {
                  f.instruction(&Instruction::LocalGet(3));
                  f.instruction(&Instruction::I32Load(mem_i32(16 + ((1 + pi) as u64) * 8)));
                  f.instruction(&Instruction::LocalGet(1));
                  f.instruction(&Instruction::Call(spec.node_fn_indices[pnode]));
                  f.instruction(&Instruction::I32Eqz);
                  f.instruction(&Instruction::If(BlockType::Empty));
                  for prev in 0..pi {
                    let pty = &spec.node_types[payloads[prev]];
                    if classify_ownership(pty.as_ref()).is_heap_managed() && wasm_val_type(pty.as_ref()) == ValType::I32 {
                      f.instruction(&Instruction::LocalGet(val_i32_local(prev)));
                      f.instruction(&Instruction::Call(io + FN_RC_DROP));
                    }
                  }
                  f.instruction(&Instruction::I32Const(0));
                  f.instruction(&Instruction::Return);
                  f.instruction(&Instruction::End);

                  match wasm_val_type(spec.node_types[pnode].as_ref()) {
                    ValType::F64 => {
                      f.instruction(&Instruction::LocalGet(1));
                      f.instruction(&Instruction::F64Load(mem_f64(8)));
                      f.instruction(&Instruction::LocalSet(val_f64_local(pi)));
                    }
                    _ => {
                      f.instruction(&Instruction::LocalGet(1));
                      f.instruction(&Instruction::I32Load(mem_i32(8)));
                      f.instruction(&Instruction::LocalSet(val_i32_local(pi)));
                    }
                  }
                }

                f.instruction(&Instruction::I32Const(e_layout.total_bytes));
                f.instruction(&Instruction::Call(io + FN_ALLOC));
                f.instruction(&Instruction::LocalTee(6));
                f.instruction(&Instruction::I32Const(e_layout.kind_and_size));
                f.instruction(&Instruction::I32Store(mem_i32(4)));
                f.instruction(&Instruction::LocalGet(6));
                f.instruction(&Instruction::I32Const(v_idx));
                f.instruction(&Instruction::I32Store(mem_i32(8)));
                for (pi, &pnode) in payloads.iter().enumerate() {
                  f.instruction(&Instruction::LocalGet(6));
                  match wasm_val_type(spec.node_types[pnode].as_ref()) {
                    ValType::F64 => {
                      f.instruction(&Instruction::LocalGet(val_f64_local(pi)));
                      f.instruction(&Instruction::F64Store(mem_f64(EnumLayout::payload_offset(pi))));
                    }
                    _ => {
                      f.instruction(&Instruction::LocalGet(val_i32_local(pi)));
                      f.instruction(&Instruction::I32Store(mem_i32(EnumLayout::payload_offset(pi))));
                    }
                  }
                }
                f.instruction(&Instruction::LocalGet(1));
                f.instruction(&Instruction::LocalGet(6));
                f.instruction(&Instruction::I32Store(mem_i32(8)));
                f.instruction(&Instruction::I32Const(1));
                f.instruction(&Instruction::Return);
              }
              f.instruction(&Instruction::End);
            }
          }
          f.instruction(&Instruction::End);
          f.instruction(&Instruction::I32Const(0));
        }
        ShapeNode::Tuple(slots) => {
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Const(v_arr));
          f.instruction(&Instruction::I32Ne);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Load(mem_i32(16)));
          f.instruction(&Instruction::LocalTee(3));
          f.instruction(&Instruction::I32Load(mem_i32(8)));
          f.instruction(&Instruction::I32Const(slots.len() as i32));
          f.instruction(&Instruction::I32Ne);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);

          for (si, &snode) in slots.iter().enumerate() {
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::I32Load(mem_i32(16 + (si as u64) * 8)));
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::Call(spec.node_fn_indices[snode]));
            f.instruction(&Instruction::I32Eqz);
            f.instruction(&Instruction::If(BlockType::Empty));
            for prev in 0..si {
              let pty = &spec.node_types[slots[prev]];
              if classify_ownership(pty.as_ref()).is_heap_managed() && wasm_val_type(pty.as_ref()) == ValType::I32 {
                f.instruction(&Instruction::LocalGet(val_i32_local(prev)));
                f.instruction(&Instruction::Call(io + FN_RC_DROP));
              }
            }
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::Return);
            f.instruction(&Instruction::End);

            match wasm_val_type(spec.node_types[snode].as_ref()) {
              ValType::F64 => {
                f.instruction(&Instruction::LocalGet(1));
                f.instruction(&Instruction::F64Load(mem_f64(8)));
                f.instruction(&Instruction::LocalSet(val_f64_local(si)));
              }
              _ => {
                f.instruction(&Instruction::LocalGet(1));
                f.instruction(&Instruction::I32Load(mem_i32(8)));
                f.instruction(&Instruction::LocalSet(val_i32_local(si)));
              }
            }
          }

          let (total_bytes, kind_and_size) = if let Some(s_layout) = env.registry.lookup_struct_spec(None, node_ty.as_ref(), None) {
            (s_layout.total_bytes, s_layout.kind_and_size)
          } else {
            let any_heap = slots
              .iter()
              .any(|&sn| classify_ownership(spec.node_types[sn].as_ref()).is_heap_managed());
            let desc = if any_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };
            let tb = (16 + (slots.len() as i32) * 8).max(MIN_ALLOC_BYTES);
            let ks = (compute_header_size_tag(tb) << 16) | (desc & 0xFFFF);
            (tb, ks)
          };

          f.instruction(&Instruction::I32Const(total_bytes));
          f.instruction(&Instruction::Call(io + FN_ALLOC));
          f.instruction(&Instruction::LocalTee(6));
          f.instruction(&Instruction::I32Const(kind_and_size));
          f.instruction(&Instruction::I32Store(mem_i32(4)));
          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::I32Const(slots.len() as i32));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::I32Const(slots.len() as i32));
          f.instruction(&Instruction::I32Store(mem_i32(12)));

          for (si, &snode) in slots.iter().enumerate() {
            f.instruction(&Instruction::LocalGet(6));
            match wasm_val_type(spec.node_types[snode].as_ref()) {
              ValType::F64 => {
                f.instruction(&Instruction::LocalGet(val_f64_local(si)));
                f.instruction(&Instruction::F64Store(mem_f64(16 + (si as u64) * 8)));
              }
              _ => {
                f.instruction(&Instruction::LocalGet(val_i32_local(si)));
                f.instruction(&Instruction::I32Store(mem_i32(16 + (si as u64) * 8)));
              }
            }
          }
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
          f.instruction(&Instruction::I32Const(1));
        }
        _ => {
          f.instruction(&Instruction::I32Const(0));
        }
      }
    }
    (MapDecodeInputKind::TypedMap { key_ty, val_ty }, None) => {
      if node_idx == spec.graph.root {
        match node {
          ShapeNode::Struct { name, fields, .. } => {
            let s_layout = env
              .registry
              .lookup_struct_spec(None, node_ty.as_ref(), None)
              .ok_or_else(|| PerceusCodegenError::new("$map_dec", format!("missing struct layout for `{name}`")))?;
            let val_vt = wasm_val_type(val_ty.as_ref());
            let key_is_str = matches!(key_ty.as_ref(), CalcitTypeAnnotation::String);
            let key_is_tag = matches!(key_ty.as_ref(), CalcitTypeAnnotation::Tag);

            let emit_cleanup_seen = |f: &mut Function| {
              for (fi, (_, fnode)) in fields.iter().enumerate() {
                let fty = &spec.node_types[*fnode];
                if classify_ownership(fty.as_ref()).is_heap_managed() && wasm_val_type(fty.as_ref()) == ValType::I32 {
                  f.instruction(&Instruction::LocalGet(seen_local(fi)));
                  f.instruction(&Instruction::If(BlockType::Empty));
                  f.instruction(&Instruction::LocalGet(val_i32_local(fi)));
                  f.instruction(&Instruction::Call(io + FN_RC_DROP));
                  f.instruction(&Instruction::End);
                }
              }
            };

            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::LocalSet(4));
            for fi in 0..fields.len() {
              f.instruction(&Instruction::I32Const(0));
              f.instruction(&Instruction::LocalSet(seen_local(fi)));
            }

            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::LocalSet(5));
            f.instruction(&Instruction::Block(BlockType::Empty));
            f.instruction(&Instruction::Loop(BlockType::Empty));
            {
              f.instruction(&Instruction::LocalGet(5));
              f.instruction(&Instruction::LocalGet(4));
              f.instruction(&Instruction::I32GeU);
              f.instruction(&Instruction::BrIf(1));
              f.instruction(&Instruction::I32Const(0));
              f.instruction(&Instruction::LocalSet(matched_field));

              f.instruction(&Instruction::LocalGet(0));
              f.instruction(&Instruction::LocalGet(5));
              f.instruction(&Instruction::I32Const(4));
              f.instruction(&Instruction::I32Shl);
              f.instruction(&Instruction::I32Add);
              f.instruction(&Instruction::LocalTee(9));
              f.instruction(&Instruction::I32Load(mem_i32(16)));
              f.instruction(&Instruction::LocalSet(7));

              for (fi, (fname, fnode)) in fields.iter().enumerate() {
                if key_is_tag {
                  let tid = env.registry.tag_ids.get(fname.as_str()).copied().unwrap_or(-1);
                  f.instruction(&Instruction::LocalGet(7));
                  f.instruction(&Instruction::I32Const(tid));
                  f.instruction(&Instruction::I32Eq);
                } else if key_is_str {
                  f.instruction(&Instruction::LocalGet(7));
                  f.instruction(&Instruction::I32Const(12));
                  f.instruction(&Instruction::I32Add);
                  f.instruction(&Instruction::LocalSet(2));
                  f.instruction(&Instruction::LocalGet(7));
                  f.instruction(&Instruction::I32Load(mem_i32(8)));
                  f.instruction(&Instruction::LocalSet(3));
                  emit_bytes_eq_const(&mut f, 2, 3, fname.as_bytes());
                } else {
                  f.instruction(&Instruction::I32Const(0));
                }

                f.instruction(&Instruction::If(BlockType::Empty));
                {
                  let fty = &spec.node_types[*fnode];
                  let fvt = wasm_val_type(fty.as_ref());
                  let fheap = classify_ownership(fty.as_ref()).is_heap_managed() && fvt == ValType::I32;
                  if fheap {
                    f.instruction(&Instruction::LocalGet(seen_local(fi)));
                    f.instruction(&Instruction::If(BlockType::Empty));
                    f.instruction(&Instruction::LocalGet(val_i32_local(fi)));
                    f.instruction(&Instruction::Call(io + FN_RC_DROP));
                    f.instruction(&Instruction::I32Const(0));
                    f.instruction(&Instruction::LocalSet(seen_local(fi)));
                    f.instruction(&Instruction::End);
                  }

                  f.instruction(&Instruction::LocalGet(9));
                  match val_vt {
                    ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(24))),
                    _ => f.instruction(&Instruction::I32Load(mem_i32(24))),
                  };
                  f.instruction(&Instruction::LocalGet(1));
                  f.instruction(&Instruction::Call(spec.node_fn_indices[*fnode]));
                  f.instruction(&Instruction::I32Eqz);
                  f.instruction(&Instruction::If(BlockType::Empty));
                  emit_cleanup_seen(&mut f);
                  f.instruction(&Instruction::I32Const(0));
                  f.instruction(&Instruction::Return);
                  f.instruction(&Instruction::End);

                  match fvt {
                    ValType::F64 => {
                      f.instruction(&Instruction::LocalGet(1));
                      f.instruction(&Instruction::F64Load(mem_f64(8)));
                      f.instruction(&Instruction::LocalSet(val_f64_local(fi)));
                    }
                    _ => {
                      f.instruction(&Instruction::LocalGet(1));
                      f.instruction(&Instruction::I32Load(mem_i32(8)));
                      f.instruction(&Instruction::LocalSet(val_i32_local(fi)));
                    }
                  }
                  f.instruction(&Instruction::I32Const(1));
                  f.instruction(&Instruction::LocalSet(seen_local(fi)));
                  f.instruction(&Instruction::I32Const(1));
                  f.instruction(&Instruction::LocalSet(matched_field));
                }
                f.instruction(&Instruction::End);
              }

              f.instruction(&Instruction::LocalGet(matched_field));
              f.instruction(&Instruction::I32Eqz);
              f.instruction(&Instruction::If(BlockType::Empty));
              emit_cleanup_seen(&mut f);
              f.instruction(&Instruction::I32Const(0));
              f.instruction(&Instruction::Return);
              f.instruction(&Instruction::End);

              f.instruction(&Instruction::LocalGet(5));
              f.instruction(&Instruction::I32Const(1));
              f.instruction(&Instruction::I32Add);
              f.instruction(&Instruction::LocalSet(5));
              f.instruction(&Instruction::Br(0));
            }
            f.instruction(&Instruction::End);
            f.instruction(&Instruction::End);

            for (fi, (_, fnode)) in fields.iter().enumerate() {
              let fty = &spec.node_types[*fnode];
              f.instruction(&Instruction::LocalGet(seen_local(fi)));
              f.instruction(&Instruction::I32Eqz);
              f.instruction(&Instruction::If(BlockType::Empty));
              if matches!(spec.graph.nodes[*fnode], ShapeNode::MapOption { .. }) || fty.is_option_type() {
                let opt_layout = env
                  .registry
                  .lookup_enum_spec(None, fty.as_ref(), None)
                  .ok_or_else(|| PerceusCodegenError::new("$map_dec", "missing Option field layout"))?;
                let none_idx = opt_layout.resolve_variant_index(&EdnTag::new("none"), None).unwrap_or(1) as i32;
                f.instruction(&Instruction::I32Const(opt_layout.total_bytes));
                f.instruction(&Instruction::Call(io + FN_ALLOC));
                f.instruction(&Instruction::LocalTee(9));
                f.instruction(&Instruction::I32Const(opt_layout.kind_and_size));
                f.instruction(&Instruction::I32Store(mem_i32(4)));
                f.instruction(&Instruction::LocalGet(9));
                f.instruction(&Instruction::I32Const(none_idx));
                f.instruction(&Instruction::I32Store(mem_i32(8)));
                f.instruction(&Instruction::LocalGet(9));
                f.instruction(&Instruction::LocalSet(val_i32_local(fi)));
                f.instruction(&Instruction::I32Const(1));
                f.instruction(&Instruction::LocalSet(seen_local(fi)));
              } else {
                emit_cleanup_seen(&mut f);
                f.instruction(&Instruction::I32Const(0));
                f.instruction(&Instruction::Return);
              }
              f.instruction(&Instruction::End);
            }

            f.instruction(&Instruction::I32Const(s_layout.total_bytes));
            f.instruction(&Instruction::Call(io + FN_ALLOC));
            f.instruction(&Instruction::LocalTee(6));
            f.instruction(&Instruction::I32Const(s_layout.kind_and_size));
            f.instruction(&Instruction::I32Store(mem_i32(4)));
            for (fi, (fname, fnode)) in fields.iter().enumerate() {
              let layout_idx = s_layout
                .resolve_field_index(&EdnTag::new(fname.as_str()), None)
                .ok_or_else(|| PerceusCodegenError::new("$map_dec", format!("unknown struct field `{fname}`")))?;
              let offset = s_layout.field_offset(layout_idx);
              f.instruction(&Instruction::LocalGet(6));
              match wasm_val_type(spec.node_types[*fnode].as_ref()) {
                ValType::F64 => {
                  f.instruction(&Instruction::LocalGet(val_f64_local(fi)));
                  f.instruction(&Instruction::F64Store(mem_f64(offset)));
                }
                _ => {
                  f.instruction(&Instruction::LocalGet(val_i32_local(fi)));
                  f.instruction(&Instruction::I32Store(mem_i32(offset)));
                }
              }
            }
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::I32Store(mem_i32(8)));
            f.instruction(&Instruction::I32Const(1));
          }
          ShapeNode::Map { key, value } => {
            let same_map = env.registry.monomorphized_type_key(node_ty.as_ref(), 0)
              == env
                .registry
                .monomorphized_type_key(&CalcitTypeAnnotation::Map(key_ty.clone(), val_ty.clone()), 0);
            if same_map {
              f.instruction(&Instruction::LocalGet(0));
              f.instruction(&Instruction::Call(io + FN_RC_DUP));
              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::LocalGet(0));
              f.instruction(&Instruction::I32Store(mem_i32(8)));
              f.instruction(&Instruction::I32Const(1));
            } else {
              let out_kt = &spec.node_types[*key];
              let out_vt = &spec.node_types[*value];
              let in_k_vt = wasm_val_type(key_ty.as_ref());
              let in_v_vt = wasm_val_type(val_ty.as_ref());
              let out_k_vt = wasm_val_type(out_kt.as_ref());
              let out_v_vt = wasm_val_type(out_vt.as_ref());
              let out_k_heap = classify_ownership(out_kt.as_ref()).is_heap_managed() && out_k_vt == ValType::I32;
              let out_v_heap = classify_ownership(out_vt.as_ref()).is_heap_managed() && out_v_vt == ValType::I32;
              let same_k =
                env.registry.monomorphized_type_key(key_ty.as_ref(), 0) == env.registry.monomorphized_type_key(out_kt.as_ref(), 0);
              let k_conv_fn = spec.child_key_decoder_key.as_deref().and_then(|ck| {
                plan
                  .map_decoders
                  .get(ck)
                  .map(|child_spec| child_spec.node_fn_indices[child_spec.graph.root])
              });
              let v_conv_fn = if let Some(vk) = spec.child_val_decoder_key.as_deref() {
                let child_spec = &plan.map_decoders[vk];
                child_spec.node_fn_indices[child_spec.graph.root]
              } else {
                spec.node_fn_indices[*value]
              };

              if !same_k && k_conv_fn.is_none() {
                f.instruction(&Instruction::I32Const(0));
              } else {
                let m_desc = map_desc_id(out_k_heap, out_v_heap);
                f.instruction(&Instruction::I32Const(16));
                f.instruction(&Instruction::Call(io + FN_ALLOC));
                f.instruction(&Instruction::LocalTee(6));
                f.instruction(&Instruction::I32Const((16 << 16) | m_desc));
                f.instruction(&Instruction::I32Store(mem_i32(4)));
                f.instruction(&Instruction::LocalGet(6));
                f.instruction(&Instruction::I32Const(0));
                f.instruction(&Instruction::I32Store(mem_i32(8)));
                f.instruction(&Instruction::LocalGet(6));
                f.instruction(&Instruction::I32Const(0));
                f.instruction(&Instruction::I32Store(mem_i32(12)));

                f.instruction(&Instruction::LocalGet(0));
                f.instruction(&Instruction::I32Load(mem_i32(8)));
                f.instruction(&Instruction::LocalSet(3));
                f.instruction(&Instruction::I32Const(0));
                f.instruction(&Instruction::LocalSet(4));
                f.instruction(&Instruction::Block(BlockType::Empty));
                f.instruction(&Instruction::Loop(BlockType::Empty));
                {
                  f.instruction(&Instruction::LocalGet(4));
                  f.instruction(&Instruction::LocalGet(3));
                  f.instruction(&Instruction::I32GeU);
                  f.instruction(&Instruction::BrIf(1));

                  f.instruction(&Instruction::LocalGet(0));
                  f.instruction(&Instruction::LocalGet(4));
                  f.instruction(&Instruction::I32Const(4));
                  f.instruction(&Instruction::I32Shl);
                  f.instruction(&Instruction::I32Add);
                  f.instruction(&Instruction::LocalSet(7));

                  if let Some(k_fn) = k_conv_fn {
                    f.instruction(&Instruction::LocalGet(7));
                    match in_k_vt {
                      ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(16))),
                      _ => f.instruction(&Instruction::I32Load(mem_i32(16))),
                    };
                    f.instruction(&Instruction::LocalGet(1));
                    f.instruction(&Instruction::Call(k_fn));
                    f.instruction(&Instruction::I32Eqz);
                    f.instruction(&Instruction::If(BlockType::Empty));
                    f.instruction(&Instruction::LocalGet(6));
                    f.instruction(&Instruction::Call(io + FN_RC_DROP));
                    f.instruction(&Instruction::I32Const(0));
                    f.instruction(&Instruction::Return);
                    f.instruction(&Instruction::End);

                    match out_k_vt {
                      ValType::F64 => {
                        f.instruction(&Instruction::LocalGet(1));
                        f.instruction(&Instruction::F64Load(mem_f64(8)));
                        f.instruction(&Instruction::LocalSet(val_f64_local(0)));
                      }
                      _ => {
                        f.instruction(&Instruction::LocalGet(1));
                        f.instruction(&Instruction::I32Load(mem_i32(8)));
                        f.instruction(&Instruction::LocalSet(2));
                      }
                    }

                    // Check converted key collision with existing keys in output map.
                    f.instruction(&Instruction::LocalGet(6));
                    f.instruction(&Instruction::I32Load(mem_i32(8)));
                    f.instruction(&Instruction::LocalSet(9));
                    f.instruction(&Instruction::I32Const(0));
                    f.instruction(&Instruction::LocalSet(8));
                    f.instruction(&Instruction::Block(BlockType::Empty));
                    f.instruction(&Instruction::Loop(BlockType::Empty));
                    {
                      f.instruction(&Instruction::LocalGet(8));
                      f.instruction(&Instruction::LocalGet(9));
                      f.instruction(&Instruction::I32GeU);
                      f.instruction(&Instruction::BrIf(1));

                      f.instruction(&Instruction::LocalGet(6));
                      f.instruction(&Instruction::LocalGet(8));
                      f.instruction(&Instruction::I32Const(4));
                      f.instruction(&Instruction::I32Shl);
                      f.instruction(&Instruction::I32Add);
                      match out_k_vt {
                        ValType::F64 => {
                          f.instruction(&Instruction::F64Load(mem_f64(16)));
                          f.instruction(&Instruction::LocalGet(val_f64_local(0)));
                          f.instruction(&Instruction::F64Eq);
                        }
                        _ if out_k_heap => {
                          f.instruction(&Instruction::I32Load(mem_i32(16)));
                          f.instruction(&Instruction::LocalGet(2));
                          f.instruction(&Instruction::Call(io + FN_DISPATCH_EQ_BORROW));
                        }
                        _ => {
                          f.instruction(&Instruction::I32Load(mem_i32(16)));
                          f.instruction(&Instruction::LocalGet(2));
                          f.instruction(&Instruction::I32Eq);
                        }
                      }
                      f.instruction(&Instruction::If(BlockType::Empty));
                      if out_k_heap {
                        f.instruction(&Instruction::LocalGet(2));
                        f.instruction(&Instruction::Call(io + FN_RC_DROP));
                      }
                      f.instruction(&Instruction::LocalGet(6));
                      f.instruction(&Instruction::Call(io + FN_RC_DROP));
                      f.instruction(&Instruction::I32Const(0));
                      f.instruction(&Instruction::Return);
                      f.instruction(&Instruction::End);

                      f.instruction(&Instruction::LocalGet(8));
                      f.instruction(&Instruction::I32Const(1));
                      f.instruction(&Instruction::I32Add);
                      f.instruction(&Instruction::LocalSet(8));
                      f.instruction(&Instruction::Br(0));
                    }
                    f.instruction(&Instruction::End);
                    f.instruction(&Instruction::End);
                  } else {
                    f.instruction(&Instruction::LocalGet(7));
                    match out_k_vt {
                      ValType::F64 => {
                        f.instruction(&Instruction::F64Load(mem_f64(16)));
                        f.instruction(&Instruction::LocalSet(val_f64_local(0)));
                      }
                      _ => {
                        f.instruction(&Instruction::I32Load(mem_i32(16)));
                        f.instruction(&Instruction::LocalSet(2));
                        if out_k_heap {
                          f.instruction(&Instruction::LocalGet(2));
                          f.instruction(&Instruction::Call(io + FN_RC_DUP));
                        }
                      }
                    }
                  }

                  f.instruction(&Instruction::LocalGet(7));
                  match in_v_vt {
                    ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(24))),
                    _ => f.instruction(&Instruction::I32Load(mem_i32(24))),
                  };
                  f.instruction(&Instruction::LocalGet(1));
                  f.instruction(&Instruction::Call(v_conv_fn));
                  f.instruction(&Instruction::I32Eqz);
                  f.instruction(&Instruction::If(BlockType::Empty));
                  if out_k_heap {
                    f.instruction(&Instruction::LocalGet(2));
                    f.instruction(&Instruction::Call(io + FN_RC_DROP));
                  }
                  f.instruction(&Instruction::LocalGet(6));
                  f.instruction(&Instruction::Call(io + FN_RC_DROP));
                  f.instruction(&Instruction::I32Const(0));
                  f.instruction(&Instruction::Return);
                  f.instruction(&Instruction::End);

                  match out_v_vt {
                    ValType::F64 => {
                      f.instruction(&Instruction::LocalGet(1));
                      f.instruction(&Instruction::F64Load(mem_f64(8)));
                      f.instruction(&Instruction::LocalSet(val_f64_local(1)));
                    }
                    _ => {
                      f.instruction(&Instruction::LocalGet(1));
                      f.instruction(&Instruction::I32Load(mem_i32(8)));
                      f.instruction(&Instruction::LocalSet(5));
                    }
                  }

                  f.instruction(&Instruction::LocalGet(6));
                  f.instruction(&Instruction::I32Load(mem_i32(8)));
                  f.instruction(&Instruction::LocalSet(9));
                  f.instruction(&Instruction::LocalGet(6));
                  f.instruction(&Instruction::I32Const(m_desc));
                  f.instruction(&Instruction::I32Const(0));
                  f.instruction(&Instruction::Call(io + FN_MAP_PREPARE_INSERT));
                  f.instruction(&Instruction::LocalTee(6));
                  f.instruction(&Instruction::LocalGet(9));
                  f.instruction(&Instruction::I32Const(4));
                  f.instruction(&Instruction::I32Shl);
                  f.instruction(&Instruction::I32Add);
                  f.instruction(&Instruction::LocalTee(7));
                  match out_k_vt {
                    ValType::F64 => {
                      f.instruction(&Instruction::LocalGet(val_f64_local(0)));
                      f.instruction(&Instruction::F64Store(mem_f64(16)));
                    }
                    _ => {
                      f.instruction(&Instruction::LocalGet(2));
                      f.instruction(&Instruction::I32Store(mem_i32(16)));
                    }
                  }
                  f.instruction(&Instruction::LocalGet(7));
                  match out_v_vt {
                    ValType::F64 => {
                      f.instruction(&Instruction::LocalGet(val_f64_local(1)));
                      f.instruction(&Instruction::F64Store(mem_f64(24)));
                    }
                    _ => {
                      f.instruction(&Instruction::LocalGet(5));
                      f.instruction(&Instruction::I32Store(mem_i32(24)));
                    }
                  }

                  f.instruction(&Instruction::LocalGet(4));
                  f.instruction(&Instruction::I32Const(1));
                  f.instruction(&Instruction::I32Add);
                  f.instruction(&Instruction::LocalSet(4));
                  f.instruction(&Instruction::Br(0));
                }
                f.instruction(&Instruction::End);
                f.instruction(&Instruction::End);

                f.instruction(&Instruction::LocalGet(1));
                f.instruction(&Instruction::LocalGet(6));
                f.instruction(&Instruction::I32Store(mem_i32(8)));
                f.instruction(&Instruction::I32Const(1));
              }
            }
          }
          _ => {
            f.instruction(&Instruction::I32Const(0));
          }
        }
      } else {
        // Value conversion from `val_ty` -> `node_ty`
        let in_vt = wasm_val_type(val_ty.as_ref());
        let out_vt = wasm_val_type(node_ty.as_ref());
        let input_key = env.registry.monomorphized_type_key(val_ty.as_ref(), 0);
        let target_key = env.registry.monomorphized_type_key(node_ty.as_ref(), 0);
        let same_type = input_key.is_some() && input_key == target_key;
        if let ShapeNode::MapOption { inner, .. } = node
          && !same_type
        {
          let opt_layout = env
            .registry
            .lookup_enum_spec(None, node_ty.as_ref(), None)
            .ok_or_else(|| PerceusCodegenError::new("$map_dec", "missing Option layout"))?;
          let some_idx = opt_layout.resolve_variant_index(&EdnTag::new("some"), None).unwrap_or(0) as i32;
          let none_idx = opt_layout.resolve_variant_index(&EdnTag::new("none"), None).unwrap_or(1) as i32;
          let inner_vt = wasm_val_type(spec.node_types[*inner].as_ref());
          let nil_id = matches!(val_ty.as_ref(), CalcitTypeAnnotation::Any)
            .then(|| lookup_any_id_in_registry(env.registry, "nil"))
            .flatten();
          let is_nil = matches!(val_ty.as_ref(), CalcitTypeAnnotation::Nil);
          if !option_needs_tagged_some(&spec.graph, *inner) && (is_nil || nil_id.is_some()) {
            if let Some(nil_id) = nil_id {
              f.instruction(&Instruction::LocalGet(0));
              f.instruction(&Instruction::I32Load(mem_i32(8)));
              f.instruction(&Instruction::I32Const(nil_id));
              f.instruction(&Instruction::I32Eq);
            } else {
              f.instruction(&Instruction::I32Const(1));
            }
            f.instruction(&Instruction::If(BlockType::Empty));
            f.instruction(&Instruction::I32Const(opt_layout.total_bytes));
            f.instruction(&Instruction::Call(io + FN_ALLOC));
            f.instruction(&Instruction::LocalTee(6));
            f.instruction(&Instruction::I32Const(opt_layout.kind_and_size));
            f.instruction(&Instruction::I32Store(mem_i32(4)));
            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::I32Const(none_idx));
            f.instruction(&Instruction::I32Store(mem_i32(8)));
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::I32Store(mem_i32(8)));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::Return);
            f.instruction(&Instruction::End);
          }
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::Call(spec.node_fn_indices[*inner]));
          f.instruction(&Instruction::I32Eqz);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::I32Const(opt_layout.total_bytes));
          f.instruction(&Instruction::Call(io + FN_ALLOC));
          f.instruction(&Instruction::LocalTee(6));
          f.instruction(&Instruction::I32Const(opt_layout.kind_and_size));
          f.instruction(&Instruction::I32Store(mem_i32(4)));
          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::I32Const(some_idx));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
          f.instruction(&Instruction::LocalGet(6));
          match inner_vt {
            ValType::F64 => {
              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::F64Load(mem_f64(8)));
              f.instruction(&Instruction::F64Store(mem_f64(16)));
            }
            _ => {
              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::I32Load(mem_i32(8)));
              f.instruction(&Instruction::I32Store(mem_i32(16)));
            }
          }
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
          f.instruction(&Instruction::I32Const(1));
        } else if matches!(val_ty.as_ref(), CalcitTypeAnnotation::Any) {
          // Unbox `DESC_ANY` (`+8` = type_tag_id, `+16` = payload)
          let target_key = env.registry.monomorphized_type_key(node_ty.as_ref(), 0).unwrap_or_default();
          // Note: if `node` is `Numeric(kind)`, `Any` might hold `Number` ("number") or exact numeric!
          let mut matching_ids: Vec<i32> = Vec::new();
          if let Some(id) = env.registry.monomorphized_type_key(node_ty.as_ref(), 0)
            && let Some(any_id) = lookup_any_id_in_registry(env.registry, &id)
          {
            matching_ids.push(any_id);
          }
          if matches!(node, ShapeNode::Numeric(_))
            && let Some(num_id) = lookup_any_id_in_registry(env.registry, "number")
            && !matching_ids.contains(&num_id)
          {
            matching_ids.push(num_id);
          }
          let _ = target_key;
          if matching_ids.is_empty() {
            f.instruction(&Instruction::I32Const(0));
          } else {
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::LocalSet(2));
            f.instruction(&Instruction::I32Const(0));
            for mid in matching_ids {
              f.instruction(&Instruction::LocalGet(2));
              f.instruction(&Instruction::I32Const(mid));
              f.instruction(&Instruction::I32Eq);
              f.instruction(&Instruction::I32Or);
            }
            f.instruction(&Instruction::If(BlockType::Empty));
            {
              match out_vt {
                ValType::F64 => {
                  f.instruction(&Instruction::LocalGet(0));
                  f.instruction(&Instruction::F64Load(mem_f64(16)));
                  f.instruction(&Instruction::LocalSet(num_f64));
                  if let ShapeNode::Numeric(kind) = node {
                    emit_validate_numeric_refinement(&mut f, *kind, num_f64);
                  }
                  f.instruction(&Instruction::LocalGet(1));
                  f.instruction(&Instruction::LocalGet(num_f64));
                  f.instruction(&Instruction::F64Store(mem_f64(8)));
                }
                _ => {
                  f.instruction(&Instruction::LocalGet(0));
                  f.instruction(&Instruction::I32Load(mem_i32(16)));
                  f.instruction(&Instruction::LocalSet(3));
                  if classify_ownership(node_ty.as_ref()).is_heap_managed() {
                    f.instruction(&Instruction::LocalGet(3));
                    f.instruction(&Instruction::Call(io + FN_RC_DUP));
                  }
                  f.instruction(&Instruction::LocalGet(1));
                  f.instruction(&Instruction::LocalGet(3));
                  f.instruction(&Instruction::I32Store(mem_i32(8)));
                }
              }
              f.instruction(&Instruction::I32Const(1));
              f.instruction(&Instruction::Return);
            }
            f.instruction(&Instruction::End);
            f.instruction(&Instruction::I32Const(0));
          }
        } else if is_nominal_named(val_ty.as_ref(), "JsonValue") || is_nominal_named(val_ty.as_ref(), "EdnValue") {
          f.instruction(&Instruction::I32Const(0));
        } else if in_vt == out_vt
          && (same_type
            || (matches!(val_ty.as_ref(), CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_))
              && matches!(node, ShapeNode::Number | ShapeNode::Numeric(_))))
        {
          match out_vt {
            ValType::F64 => {
              if let ShapeNode::Numeric(kind) = node {
                emit_validate_numeric_refinement(&mut f, *kind, 0);
              }
              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::LocalGet(0));
              f.instruction(&Instruction::F64Store(mem_f64(8)));
            }
            _ => {
              if classify_ownership(node_ty.as_ref()).is_heap_managed() {
                f.instruction(&Instruction::LocalGet(0));
                f.instruction(&Instruction::Call(io + FN_RC_DUP));
              }
              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::LocalGet(0));
              f.instruction(&Instruction::I32Store(mem_i32(8)));
            }
          }
          f.instruction(&Instruction::I32Const(1));
        } else {
          f.instruction(&Instruction::I32Const(0));
        }
      }
    }
    (MapDecodeInputKind::TypedList { elem_ty }, None) => {
      if node_idx == spec.graph.root {
        if let ShapeNode::List(elem_node) = node {
          let same_list = env.registry.monomorphized_type_key(node_ty.as_ref(), 0)
            == env.registry.monomorphized_type_key(&CalcitTypeAnnotation::List(elem_ty.clone()), 0);
          if same_list {
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::Call(io + FN_RC_DUP));
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Store(mem_i32(8)));
            f.instruction(&Instruction::I32Const(1));
          } else {
            let out_et = &spec.node_types[*elem_node];
            let in_e_vt = wasm_val_type(elem_ty.as_ref());
            let out_e_vt = wasm_val_type(out_et.as_ref());
            let out_e_heap = classify_ownership(out_et.as_ref()).is_heap_managed() && out_e_vt == ValType::I32;
            let l_desc = if out_e_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };
            let elem_fn = if let Some(vk) = spec.child_val_decoder_key.as_deref() {
              let child_spec = &plan.map_decoders[vk];
              child_spec.node_fn_indices[child_spec.graph.root]
            } else {
              spec.node_fn_indices[*elem_node]
            };

            f.instruction(&Instruction::I32Const(16));
            f.instruction(&Instruction::Call(io + FN_ALLOC));
            f.instruction(&Instruction::LocalTee(6));
            f.instruction(&Instruction::I32Const((16 << 16) | l_desc));
            f.instruction(&Instruction::I32Store(mem_i32(4)));
            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::I32Store(mem_i32(8)));
            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::I32Store(mem_i32(12)));

            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::LocalSet(3));
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::LocalSet(4));
            f.instruction(&Instruction::Block(BlockType::Empty));
            f.instruction(&Instruction::Loop(BlockType::Empty));
            {
              f.instruction(&Instruction::LocalGet(4));
              f.instruction(&Instruction::LocalGet(3));
              f.instruction(&Instruction::I32GeU);
              f.instruction(&Instruction::BrIf(1));

              f.instruction(&Instruction::LocalGet(0));
              f.instruction(&Instruction::LocalGet(4));
              f.instruction(&Instruction::I32Const(3));
              f.instruction(&Instruction::I32Shl);
              f.instruction(&Instruction::I32Add);
              match in_e_vt {
                ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(16))),
                _ => f.instruction(&Instruction::I32Load(mem_i32(16))),
              };
              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::Call(elem_fn));
              f.instruction(&Instruction::I32Eqz);
              f.instruction(&Instruction::If(BlockType::Empty));
              f.instruction(&Instruction::LocalGet(6));
              f.instruction(&Instruction::Call(io + FN_RC_DROP));
              f.instruction(&Instruction::I32Const(0));
              f.instruction(&Instruction::Return);
              f.instruction(&Instruction::End);

              match out_e_vt {
                ValType::F64 => {
                  f.instruction(&Instruction::LocalGet(1));
                  f.instruction(&Instruction::F64Load(mem_f64(8)));
                  f.instruction(&Instruction::LocalSet(num_f64));
                }
                _ => {
                  f.instruction(&Instruction::LocalGet(1));
                  f.instruction(&Instruction::I32Load(mem_i32(8)));
                  f.instruction(&Instruction::LocalSet(5));
                }
              }

              f.instruction(&Instruction::LocalGet(6));
              f.instruction(&Instruction::I32Load(mem_i32(8)));
              f.instruction(&Instruction::LocalSet(9));
              f.instruction(&Instruction::LocalGet(6));
              f.instruction(&Instruction::I32Const(l_desc));
              f.instruction(&Instruction::Call(io + FN_LIST_PREPARE_APPEND));
              f.instruction(&Instruction::LocalTee(6));
              f.instruction(&Instruction::LocalGet(9));
              f.instruction(&Instruction::I32Const(3));
              f.instruction(&Instruction::I32Shl);
              f.instruction(&Instruction::I32Add);
              match out_e_vt {
                ValType::F64 => {
                  f.instruction(&Instruction::LocalGet(num_f64));
                  f.instruction(&Instruction::F64Store(mem_f64(16)));
                }
                _ => {
                  f.instruction(&Instruction::LocalGet(5));
                  f.instruction(&Instruction::I32Store(mem_i32(16)));
                }
              }

              f.instruction(&Instruction::LocalGet(4));
              f.instruction(&Instruction::I32Const(1));
              f.instruction(&Instruction::I32Add);
              f.instruction(&Instruction::LocalSet(4));
              f.instruction(&Instruction::Br(0));
            }
            f.instruction(&Instruction::End);
            f.instruction(&Instruction::End);

            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::I32Store(mem_i32(8)));
            f.instruction(&Instruction::I32Const(1));
          }
        } else {
          f.instruction(&Instruction::I32Const(0));
        }
      } else {
        // Element conversion from `elem_ty` -> `node_ty`
        let in_vt = wasm_val_type(elem_ty.as_ref());
        let out_vt = wasm_val_type(node_ty.as_ref());
        let input_key = env.registry.monomorphized_type_key(elem_ty.as_ref(), 0);
        let target_key = env.registry.monomorphized_type_key(node_ty.as_ref(), 0);
        let same_type = input_key.is_some() && input_key == target_key;
        if in_vt == out_vt
          && (same_type
            || (matches!(elem_ty.as_ref(), CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_))
              && matches!(node, ShapeNode::Number | ShapeNode::Numeric(_))))
        {
          match out_vt {
            ValType::F64 => {
              if let ShapeNode::Numeric(kind) = node {
                emit_validate_numeric_refinement(&mut f, *kind, 0);
              }
              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::LocalGet(0));
              f.instruction(&Instruction::F64Store(mem_f64(8)));
            }
            _ => {
              if classify_ownership(node_ty.as_ref()).is_heap_managed() {
                f.instruction(&Instruction::LocalGet(0));
                f.instruction(&Instruction::Call(io + FN_RC_DUP));
              }
              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::LocalGet(0));
              f.instruction(&Instruction::I32Store(mem_i32(8)));
            }
          }
          f.instruction(&Instruction::I32Const(1));
        } else {
          f.instruction(&Instruction::I32Const(0));
        }
      }
    }
    (_, None) => unreachable!(),
  }

  f.instruction(&Instruction::End);
  Ok(f)
}

fn lookup_any_id_in_registry(registry: &TypeRegistry, key: &str) -> Option<i32> {
  registry.lookup_any_id_by_canonical_key(key)
}

// ---------------------------------------------------------------------------
// Monomorphized `encode-map-as` (Struct / Enum / Collection -> Map / EdnValue)
// ---------------------------------------------------------------------------

fn build_fn_map_encode_entry(spec: &MapShapeEncoderSpec, env: &CompileEnv<'_>) -> Function {
  let io = env.import_offset;
  let root_task = &spec.tasks[spec.root_task_idx];
  let in_vt = wasm_val_type(root_task.in_ty.as_ref());
  let out_vt = wasm_val_type(root_task.out_ty.as_ref());
  let in_is_heap = classify_ownership(root_task.in_ty.as_ref()).is_heap_managed() && in_vt == ValType::I32;

  // Param 0: in_val (owned); Local 1: out_val
  let mut f = Function::new([(1, out_vt)]);
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::Call(root_task.fn_idx));
  f.instruction(&Instruction::LocalSet(1));
  if in_is_heap {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::Call(io + FN_RC_DROP));
  }
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::End);
  f
}

fn lookup_map_encode_child_fn(
  spec: &MapShapeEncoderSpec,
  child_node_idx: usize,
  child_out_ty: &CalcitTypeAnnotation,
  registry: &TypeRegistry,
) -> Result<u32, PerceusCodegenError> {
  let norm = unwrap_schema_alias(child_out_ty).unwrap_or_else(|| Arc::new(child_out_ty.clone()));
  let key = registry
    .monomorphized_type_key(norm.as_ref(), 0)
    .ok_or_else(|| PerceusCodegenError::new("$map_enc", format!("missing child type key `{norm:?}`")))?;
  let &t_idx = spec
    .task_lookup
    .get(&(child_node_idx, key.clone()))
    .ok_or_else(|| PerceusCodegenError::new("$map_enc", format!("missing task `({child_node_idx}, {key})`")))?;
  Ok(spec.tasks[t_idx].fn_idx)
}

fn build_fn_map_encode_node(
  plan: &CodecModulePlan,
  spec: &MapShapeEncoderSpec,
  task_idx: usize,
  env: &CompileEnv<'_>,
) -> Result<Function, PerceusCodegenError> {
  let io = env.import_offset;
  let task = &spec.tasks[task_idx];
  let node = &spec.graph.nodes[task.node_idx];
  let in_ty = &task.in_ty;
  let out_ty = &task.out_ty;

  let slot_count = match node {
    ShapeNode::Tuple(slots) => slots.len(),
    _ => 0,
  };
  // Param 0: in_val (borrowed)
  // Locals: 1=coll, 2=len, 3=i, 4=k_i32, 5=v_i32, 6=tmp, 7=tmp2, 8=dup_flag, plus tuple slot locals
  let base_i32 = 8u32;
  let extra_i32 = base_i32 + (slot_count as u32);
  let extra_f64 = 2u32 + (slot_count as u32); // k_f64, v_f64, plus tuple f64 slots
  let k_f64 = 1 + extra_i32;
  let v_f64 = 2 + extra_i32;
  let slot_i32_loc = |si: usize| -> u32 { 1 + base_i32 + (si as u32) };
  let slot_f64_loc = |si: usize| -> u32 { 3 + extra_i32 + (si as u32) };

  let mut f = Function::new([(extra_i32, ValType::I32), (extra_f64, ValType::F64)]);

  if is_nominal_named(out_ty.as_ref(), "EdnValue") {
    let ev_ty = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/EdnValue"), Arc::new(Vec::new()));
    let ev_layout = env
      .registry
      .lookup_enum_spec(None, &ev_ty, None)
      .ok_or_else(|| PerceusCodegenError::new("$map_enc", "missing EdnValue layout"))?;
    let v_nil = ev_layout.resolve_variant_index(&EdnTag::new("nil"), None).unwrap_or(0) as i32;
    let v_bool = ev_layout.resolve_variant_index(&EdnTag::new("bool"), None).unwrap_or(1) as i32;
    let v_num = ev_layout.resolve_variant_index(&EdnTag::new("number"), None).unwrap_or(2) as i32;
    let v_str = ev_layout.resolve_variant_index(&EdnTag::new("string"), None).unwrap_or(3) as i32;
    let v_sym = ev_layout.resolve_variant_index(&EdnTag::new("symbol"), None).unwrap_or(4) as i32;
    let v_tag = ev_layout.resolve_variant_index(&EdnTag::new("tag"), None).unwrap_or(5) as i32;
    let v_list = ev_layout.resolve_variant_index(&EdnTag::new("list"), None).unwrap_or(6) as i32;
    let v_set = ev_layout.resolve_variant_index(&EdnTag::new("set"), None).unwrap_or(7) as i32;
    let v_map = ev_layout.resolve_variant_index(&EdnTag::new("map"), None).unwrap_or(8) as i32;

    let emit_ev_nil = |f: &mut Function| {
      f.instruction(&Instruction::I32Const(ev_layout.total_bytes));
      f.instruction(&Instruction::Call(io + FN_ALLOC));
      f.instruction(&Instruction::LocalTee(6));
      f.instruction(&Instruction::I32Const(ev_layout.kind_and_size));
      f.instruction(&Instruction::I32Store(mem_i32(4)));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(v_nil));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(6));
    };
    let emit_ev_i32 = |f: &mut Function, v_idx: i32, payload_loc: u32| {
      f.instruction(&Instruction::I32Const(ev_layout.total_bytes));
      f.instruction(&Instruction::Call(io + FN_ALLOC));
      f.instruction(&Instruction::LocalTee(6));
      f.instruction(&Instruction::I32Const(ev_layout.kind_and_size));
      f.instruction(&Instruction::I32Store(mem_i32(4)));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(v_idx));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::LocalGet(payload_loc));
      f.instruction(&Instruction::I32Store(mem_i32(16)));
      f.instruction(&Instruction::LocalGet(6));
    };

    let emit_wrap_tagged_some = |f: &mut Function, payload_local: u32| {
      let (some_addr, some_len) = env.registry.lookup_string(b"some");
      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::Call(io + FN_ALLOC));
      f.instruction(&Instruction::LocalTee(2));
      f.instruction(&Instruction::I32Const((16 << 16) | DESC_LIST_HEAP));
      f.instruction(&Instruction::I32Store(mem_i32(4)));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Store(mem_i32(12)));

      f.instruction(&Instruction::I32Const(some_addr));
      f.instruction(&Instruction::I32Const(some_len));
      f.instruction(&Instruction::Call(io + FN_STR_FROM_RODATA));
      f.instruction(&Instruction::LocalSet(3));
      emit_ev_i32(f, v_tag, 3);
      f.instruction(&Instruction::LocalSet(3));

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(8));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(DESC_LIST_HEAP));
      f.instruction(&Instruction::Call(io + FN_LIST_PREPARE_APPEND));
      f.instruction(&Instruction::LocalTee(2));
      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::I32Const(3));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Store(mem_i32(16)));

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(8));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(DESC_LIST_HEAP));
      f.instruction(&Instruction::Call(io + FN_LIST_PREPARE_APPEND));
      f.instruction(&Instruction::LocalTee(2));
      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::I32Const(3));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(payload_local));
      f.instruction(&Instruction::I32Store(mem_i32(16)));

      emit_ev_i32(f, v_list, 2);
    };

    if is_nominal_named(in_ty.as_ref(), "EdnValue") {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::Call(io + FN_RC_DUP));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::End);
      return Ok(f);
    }

    match node {
      ShapeNode::Nil | ShapeNode::Unit => emit_ev_nil(&mut f),
      ShapeNode::Bool => emit_ev_i32(&mut f, v_bool, 0),
      ShapeNode::Number | ShapeNode::Numeric(_) => {
        f.instruction(&Instruction::I32Const(ev_layout.total_bytes));
        f.instruction(&Instruction::Call(io + FN_ALLOC));
        f.instruction(&Instruction::LocalTee(6));
        f.instruction(&Instruction::I32Const(ev_layout.kind_and_size));
        f.instruction(&Instruction::I32Store(mem_i32(4)));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Const(v_num));
        f.instruction(&Instruction::I32Store(mem_i32(8)));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::F64Store(mem_f64(16)));
        f.instruction(&Instruction::LocalGet(6));
      }
      ShapeNode::String => {
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::Call(io + FN_RC_DUP));
        emit_ev_i32(&mut f, v_str, 0);
      }
      ShapeNode::Symbol => {
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::Call(io + FN_RC_DUP));
        emit_ev_i32(&mut f, v_sym, 0);
      }
      ShapeNode::Tag => {
        let mut open = 0usize;
        for (tname, &tid) in &env.registry.tag_ids {
          let (addr, len) = env.registry.lookup_string(tname.as_bytes());
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(tid));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
          open += 1;
          f.instruction(&Instruction::I32Const(addr));
          f.instruction(&Instruction::I32Const(len));
          f.instruction(&Instruction::Call(io + FN_STR_FROM_RODATA));
          f.instruction(&Instruction::Else);
        }
        let (e_addr, e_len) = env.registry.lookup_string(b"");
        f.instruction(&Instruction::I32Const(e_addr));
        f.instruction(&Instruction::I32Const(e_len));
        f.instruction(&Instruction::Call(io + FN_STR_FROM_RODATA));
        for _ in 0..open {
          f.instruction(&Instruction::End);
        }
        f.instruction(&Instruction::LocalSet(5));
        emit_ev_i32(&mut f, v_tag, 5);
      }
      ShapeNode::Ref(inner) => {
        let inner_in = unwrap_schema_alias(spec.node_in_types[*inner].as_ref()).unwrap_or_else(|| spec.node_in_types[*inner].clone());
        let c_fn = lookup_map_encode_child_fn(spec, *inner, &ev_ty, env.registry)?;
        f.instruction(&Instruction::LocalGet(0));
        match wasm_val_type(inner_in.as_ref()) {
          ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(8))),
          _ => f.instruction(&Instruction::I32Load(mem_i32(8))),
        };
        f.instruction(&Instruction::Call(c_fn));
      }
      ShapeNode::MapOption { inner, .. } => {
        let opt_layout = env
          .registry
          .lookup_enum_spec(None, in_ty.as_ref(), None)
          .ok_or_else(|| PerceusCodegenError::new("$map_enc", "missing Option layout"))?;
        let some_idx = opt_layout.resolve_variant_index(&EdnTag::new("some"), None).unwrap_or(0) as i32;
        let inner_in = unwrap_schema_alias(spec.node_in_types[*inner].as_ref()).unwrap_or_else(|| spec.node_in_types[*inner].clone());
        let c_fn = lookup_map_encode_child_fn(spec, *inner, &ev_ty, env.registry)?;
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::I32Const(some_idx));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
        f.instruction(&Instruction::LocalGet(0));
        match wasm_val_type(inner_in.as_ref()) {
          ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(16))),
          _ => f.instruction(&Instruction::I32Load(mem_i32(16))),
        };
        f.instruction(&Instruction::Call(c_fn));
        if option_needs_tagged_some(&spec.graph, *inner) {
          f.instruction(&Instruction::LocalSet(5));
          emit_wrap_tagged_some(&mut f, 5);
        }
        f.instruction(&Instruction::Else);
        emit_ev_nil(&mut f);
        f.instruction(&Instruction::End);
      }
      ShapeNode::List(inner) | ShapeNode::Set(inner) => {
        let is_set = matches!(node, ShapeNode::Set(_));
        let desc = if is_set { DESC_SET_HEAP } else { DESC_LIST_HEAP };
        let inner_in = unwrap_schema_alias(spec.node_in_types[*inner].as_ref()).unwrap_or_else(|| spec.node_in_types[*inner].clone());
        let in_elem_vt = wasm_val_type(inner_in.as_ref());
        let c_fn = lookup_map_encode_child_fn(spec, *inner, &ev_ty, env.registry)?;

        f.instruction(&Instruction::I32Const(16));
        f.instruction(&Instruction::Call(io + FN_ALLOC));
        f.instruction(&Instruction::LocalTee(1));
        f.instruction(&Instruction::I32Const((16 << 16) | desc));
        f.instruction(&Instruction::I32Store(mem_i32(4)));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem_i32(8)));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem_i32(12)));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(2));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(3));

        f.instruction(&Instruction::Block(BlockType::Empty));
        f.instruction(&Instruction::Loop(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(3));
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32GeU);
          f.instruction(&Instruction::BrIf(1));

          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::LocalGet(3));
          f.instruction(&Instruction::I32Const(3));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          match in_elem_vt {
            ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(16))),
            _ => f.instruction(&Instruction::I32Load(mem_i32(16))),
          };
          f.instruction(&Instruction::Call(c_fn));
          f.instruction(&Instruction::LocalSet(5));

          if is_set {
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::LocalSet(8));
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::LocalSet(7));
            f.instruction(&Instruction::Block(BlockType::Empty));
            f.instruction(&Instruction::Loop(BlockType::Empty));
            {
              f.instruction(&Instruction::LocalGet(7));
              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::I32Load(mem_i32(8)));
              f.instruction(&Instruction::I32GeU);
              f.instruction(&Instruction::BrIf(1));
              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::LocalGet(7));
              f.instruction(&Instruction::I32Const(3));
              f.instruction(&Instruction::I32Shl);
              f.instruction(&Instruction::I32Add);
              f.instruction(&Instruction::I32Load(mem_i32(16)));
              f.instruction(&Instruction::LocalGet(5));
              f.instruction(&Instruction::Call(plan.fn_edn_eq));
              f.instruction(&Instruction::If(BlockType::Empty));
              f.instruction(&Instruction::I32Const(1));
              f.instruction(&Instruction::LocalSet(8));
              f.instruction(&Instruction::Br(2));
              f.instruction(&Instruction::End);
              f.instruction(&Instruction::LocalGet(7));
              f.instruction(&Instruction::I32Const(1));
              f.instruction(&Instruction::I32Add);
              f.instruction(&Instruction::LocalSet(7));
              f.instruction(&Instruction::Br(0));
            }
            f.instruction(&Instruction::End);
            f.instruction(&Instruction::End);

            f.instruction(&Instruction::LocalGet(8));
            f.instruction(&Instruction::If(BlockType::Empty));
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::Call(io + FN_RC_DROP));
            f.instruction(&Instruction::Else);
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::LocalSet(7));
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::I32Const(desc));
            f.instruction(&Instruction::Call(io + FN_LIST_PREPARE_APPEND));
            f.instruction(&Instruction::LocalTee(1));
            f.instruction(&Instruction::LocalGet(7));
            f.instruction(&Instruction::I32Const(3));
            f.instruction(&Instruction::I32Shl);
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::I32Store(mem_i32(16)));
            f.instruction(&Instruction::End);
          } else {
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::LocalSet(7));
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::I32Const(desc));
            f.instruction(&Instruction::Call(io + FN_LIST_PREPARE_APPEND));
            f.instruction(&Instruction::LocalTee(1));
            f.instruction(&Instruction::LocalGet(7));
            f.instruction(&Instruction::I32Const(3));
            f.instruction(&Instruction::I32Shl);
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::I32Store(mem_i32(16)));
          }

          f.instruction(&Instruction::LocalGet(3));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalSet(3));
          f.instruction(&Instruction::Br(0));
        }
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);

        emit_ev_i32(&mut f, if is_set { v_set } else { v_list }, 1);
      }
      ShapeNode::Tuple(slots) => {
        f.instruction(&Instruction::I32Const(16));
        f.instruction(&Instruction::Call(io + FN_ALLOC));
        f.instruction(&Instruction::LocalTee(1));
        f.instruction(&Instruction::I32Const((16 << 16) | DESC_LIST_HEAP));
        f.instruction(&Instruction::I32Store(mem_i32(4)));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem_i32(8)));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem_i32(12)));

        for (si, &snode) in slots.iter().enumerate() {
          let s_in = unwrap_schema_alias(spec.node_in_types[snode].as_ref()).unwrap_or_else(|| spec.node_in_types[snode].clone());
          let c_fn = lookup_map_encode_child_fn(spec, snode, &ev_ty, env.registry)?;
          f.instruction(&Instruction::LocalGet(0));
          match wasm_val_type(s_in.as_ref()) {
            ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(16 + (si as u64) * 8))),
            _ => f.instruction(&Instruction::I32Load(mem_i32(16 + (si as u64) * 8))),
          };
          f.instruction(&Instruction::Call(c_fn));
          f.instruction(&Instruction::LocalSet(5));
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::I32Load(mem_i32(8)));
          f.instruction(&Instruction::LocalSet(7));
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::I32Const(DESC_LIST_HEAP));
          f.instruction(&Instruction::Call(io + FN_LIST_PREPARE_APPEND));
          f.instruction(&Instruction::LocalTee(1));
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(3));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalGet(5));
          f.instruction(&Instruction::I32Store(mem_i32(16)));
        }
        emit_ev_i32(&mut f, v_list, 1);
      }
      ShapeNode::Map { key, value } => {
        let m_desc = map_desc_id(true, true);
        let k_in = unwrap_schema_alias(spec.node_in_types[*key].as_ref()).unwrap_or_else(|| spec.node_in_types[*key].clone());
        let v_in = unwrap_schema_alias(spec.node_in_types[*value].as_ref()).unwrap_or_else(|| spec.node_in_types[*value].clone());
        let k_fn = lookup_map_encode_child_fn(spec, *key, &ev_ty, env.registry)?;
        let v_fn = lookup_map_encode_child_fn(spec, *value, &ev_ty, env.registry)?;

        f.instruction(&Instruction::I32Const(16));
        f.instruction(&Instruction::Call(io + FN_ALLOC));
        f.instruction(&Instruction::LocalTee(1));
        f.instruction(&Instruction::I32Const((16 << 16) | m_desc));
        f.instruction(&Instruction::I32Store(mem_i32(4)));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem_i32(8)));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem_i32(12)));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(2));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(3));
        f.instruction(&Instruction::Block(BlockType::Empty));
        f.instruction(&Instruction::Loop(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(3));
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32GeU);
          f.instruction(&Instruction::BrIf(1));

          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::LocalGet(3));
          f.instruction(&Instruction::I32Const(4));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalTee(7));
          match wasm_val_type(k_in.as_ref()) {
            ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(16))),
            _ => f.instruction(&Instruction::I32Load(mem_i32(16))),
          };
          f.instruction(&Instruction::Call(k_fn));
          f.instruction(&Instruction::LocalSet(4));

          f.instruction(&Instruction::LocalGet(7));
          match wasm_val_type(v_in.as_ref()) {
            ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(24))),
            _ => f.instruction(&Instruction::I32Load(mem_i32(24))),
          };
          f.instruction(&Instruction::Call(v_fn));
          f.instruction(&Instruction::LocalSet(5));

          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::I32Load(mem_i32(8)));
          f.instruction(&Instruction::LocalSet(7));
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::I32Const(m_desc));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::Call(io + FN_MAP_PREPARE_INSERT));
          f.instruction(&Instruction::LocalTee(1));
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(4));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalTee(7));
          f.instruction(&Instruction::LocalGet(4));
          f.instruction(&Instruction::I32Store(mem_i32(16)));
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::LocalGet(5));
          f.instruction(&Instruction::I32Store(mem_i32(24)));

          f.instruction(&Instruction::LocalGet(3));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalSet(3));
          f.instruction(&Instruction::Br(0));
        }
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);
        emit_ev_i32(&mut f, v_map, 1);
      }
      ShapeNode::Struct { fields, .. } => {
        let m_desc = map_desc_id(true, true);
        let s_layout = env
          .registry
          .lookup_struct_spec(None, in_ty.as_ref(), None)
          .ok_or_else(|| PerceusCodegenError::new("$map_enc", "missing struct layout"))?;

        f.instruction(&Instruction::I32Const(16));
        f.instruction(&Instruction::Call(io + FN_ALLOC));
        f.instruction(&Instruction::LocalTee(1));
        f.instruction(&Instruction::I32Const((16 << 16) | m_desc));
        f.instruction(&Instruction::I32Store(mem_i32(4)));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem_i32(8)));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem_i32(12)));

        for (fname, fnode) in fields {
          let layout_idx = s_layout
            .resolve_field_index(&EdnTag::new(fname.as_str()), None)
            .ok_or_else(|| PerceusCodegenError::new("$map_enc", format!("unknown struct field `{fname}`")))?;
          let offset = s_layout.field_offset(layout_idx);
          let (k_addr, k_len) = env.registry.lookup_string(fname.as_bytes());

          if let ShapeNode::MapOption { inner, .. } = spec.graph.nodes[*fnode] {
            let f_opt_ty = &s_layout.fields[layout_idx].ty;
            let opt_layout = env
              .registry
              .lookup_enum_spec(None, f_opt_ty.as_ref(), None)
              .ok_or_else(|| PerceusCodegenError::new("$map_enc", "missing Option field layout"))?;
            let some_idx = opt_layout.resolve_variant_index(&EdnTag::new("some"), None).unwrap_or(0) as i32;
            let inner_in = unwrap_schema_alias(spec.node_in_types[inner].as_ref()).unwrap_or_else(|| spec.node_in_types[inner].clone());
            let c_fn = lookup_map_encode_child_fn(spec, inner, &ev_ty, env.registry)?;

            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Load(mem_i32(offset)));
            f.instruction(&Instruction::LocalTee(7));
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::I32Const(some_idx));
            f.instruction(&Instruction::I32Eq);
            f.instruction(&Instruction::If(BlockType::Empty));
            {
              f.instruction(&Instruction::I32Const(k_addr));
              f.instruction(&Instruction::I32Const(k_len));
              f.instruction(&Instruction::Call(io + FN_STR_FROM_RODATA));
              f.instruction(&Instruction::LocalSet(4));
              emit_ev_i32(&mut f, v_tag, 4);
              f.instruction(&Instruction::LocalSet(4));

              f.instruction(&Instruction::LocalGet(7));
              match wasm_val_type(inner_in.as_ref()) {
                ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(16))),
                _ => f.instruction(&Instruction::I32Load(mem_i32(16))),
              };
              f.instruction(&Instruction::Call(c_fn));
              f.instruction(&Instruction::LocalSet(5));
              if option_needs_tagged_some(&spec.graph, inner) {
                emit_wrap_tagged_some(&mut f, 5);
                f.instruction(&Instruction::LocalSet(5));
              }

              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::I32Load(mem_i32(8)));
              f.instruction(&Instruction::LocalSet(7));
              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::I32Const(m_desc));
              f.instruction(&Instruction::I32Const(0));
              f.instruction(&Instruction::Call(io + FN_MAP_PREPARE_INSERT));
              f.instruction(&Instruction::LocalTee(1));
              f.instruction(&Instruction::LocalGet(7));
              f.instruction(&Instruction::I32Const(4));
              f.instruction(&Instruction::I32Shl);
              f.instruction(&Instruction::I32Add);
              f.instruction(&Instruction::LocalTee(7));
              f.instruction(&Instruction::LocalGet(4));
              f.instruction(&Instruction::I32Store(mem_i32(16)));
              f.instruction(&Instruction::LocalGet(7));
              f.instruction(&Instruction::LocalGet(5));
              f.instruction(&Instruction::I32Store(mem_i32(24)));
            }
            f.instruction(&Instruction::End);
          } else {
            let f_in = unwrap_schema_alias(spec.node_in_types[*fnode].as_ref()).unwrap_or_else(|| spec.node_in_types[*fnode].clone());
            let c_fn = lookup_map_encode_child_fn(spec, *fnode, &ev_ty, env.registry)?;

            f.instruction(&Instruction::I32Const(k_addr));
            f.instruction(&Instruction::I32Const(k_len));
            f.instruction(&Instruction::Call(io + FN_STR_FROM_RODATA));
            f.instruction(&Instruction::LocalSet(4));
            emit_ev_i32(&mut f, v_tag, 4);
            f.instruction(&Instruction::LocalSet(4));

            f.instruction(&Instruction::LocalGet(0));
            match wasm_val_type(f_in.as_ref()) {
              ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(offset))),
              _ => f.instruction(&Instruction::I32Load(mem_i32(offset))),
            };
            f.instruction(&Instruction::Call(c_fn));
            f.instruction(&Instruction::LocalSet(5));

            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::LocalSet(7));
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::I32Const(m_desc));
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::Call(io + FN_MAP_PREPARE_INSERT));
            f.instruction(&Instruction::LocalTee(1));
            f.instruction(&Instruction::LocalGet(7));
            f.instruction(&Instruction::I32Const(4));
            f.instruction(&Instruction::I32Shl);
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalTee(7));
            f.instruction(&Instruction::LocalGet(4));
            f.instruction(&Instruction::I32Store(mem_i32(16)));
            f.instruction(&Instruction::LocalGet(7));
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::I32Store(mem_i32(24)));
          }
        }
        emit_ev_i32(&mut f, v_map, 1);
      }
      ShapeNode::Enum { variants, .. } => {
        let e_layout = env
          .registry
          .lookup_enum_spec(None, in_ty.as_ref(), None)
          .ok_or_else(|| PerceusCodegenError::new("$map_enc", "missing enum layout"))?;
        if in_ty.is_option_type() {
          let some_idx = e_layout.resolve_variant_index(&EdnTag::new("some"), None).unwrap_or(0) as i32;
          let some_payload = variants
            .iter()
            .find(|(vn, _)| vn == "some")
            .and_then(|(_, ps)| ps.first().copied())
            .ok_or_else(|| PerceusCodegenError::new("$map_enc", "Option missing :some payload"))?;
          let p_in =
            unwrap_schema_alias(spec.node_in_types[some_payload].as_ref()).unwrap_or_else(|| spec.node_in_types[some_payload].clone());
          let c_fn = lookup_map_encode_child_fn(spec, some_payload, &ev_ty, env.registry)?;
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Load(mem_i32(8)));
          f.instruction(&Instruction::I32Const(some_idx));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
          f.instruction(&Instruction::LocalGet(0));
          match wasm_val_type(p_in.as_ref()) {
            ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(16))),
            _ => f.instruction(&Instruction::I32Load(mem_i32(16))),
          };
          f.instruction(&Instruction::Call(c_fn));
          if option_needs_tagged_some(&spec.graph, some_payload) {
            f.instruction(&Instruction::LocalSet(5));
            emit_wrap_tagged_some(&mut f, 5);
          }
          f.instruction(&Instruction::Else);
          emit_ev_nil(&mut f);
          f.instruction(&Instruction::End);
        } else {
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Load(mem_i32(8)));
          f.instruction(&Instruction::LocalSet(2));
          let mut open = 0usize;
          for (vname, payloads) in variants {
            let v_idx = e_layout
              .resolve_variant_index(&EdnTag::new(vname.as_str()), None)
              .ok_or_else(|| PerceusCodegenError::new("$map_enc", "missing enum variant"))? as i32;
            let (va, vl) = env.registry.lookup_string(vname.as_bytes());
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I32Const(v_idx));
            f.instruction(&Instruction::I32Eq);
            f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
            open += 1;
            if payloads.is_empty() {
              f.instruction(&Instruction::I32Const(va));
              f.instruction(&Instruction::I32Const(vl));
              f.instruction(&Instruction::Call(io + FN_STR_FROM_RODATA));
              f.instruction(&Instruction::LocalSet(5));
              emit_ev_i32(&mut f, v_str, 5);
            } else {
              f.instruction(&Instruction::I32Const(16));
              f.instruction(&Instruction::Call(io + FN_ALLOC));
              f.instruction(&Instruction::LocalTee(1));
              f.instruction(&Instruction::I32Const((16 << 16) | DESC_LIST_HEAP));
              f.instruction(&Instruction::I32Store(mem_i32(4)));
              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::I32Const(0));
              f.instruction(&Instruction::I32Store(mem_i32(8)));
              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::I32Const(0));
              f.instruction(&Instruction::I32Store(mem_i32(12)));

              f.instruction(&Instruction::I32Const(va));
              f.instruction(&Instruction::I32Const(vl));
              f.instruction(&Instruction::Call(io + FN_STR_FROM_RODATA));
              f.instruction(&Instruction::LocalSet(5));
              emit_ev_i32(&mut f, v_str, 5);
              f.instruction(&Instruction::LocalSet(5));

              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::I32Const(DESC_LIST_HEAP));
              f.instruction(&Instruction::Call(io + FN_LIST_PREPARE_APPEND));
              f.instruction(&Instruction::LocalTee(1));
              f.instruction(&Instruction::LocalGet(5));
              f.instruction(&Instruction::I32Store(mem_i32(16)));

              for (pi, &pnode) in payloads.iter().enumerate() {
                let p_in = unwrap_schema_alias(spec.node_in_types[pnode].as_ref()).unwrap_or_else(|| spec.node_in_types[pnode].clone());
                let c_fn = lookup_map_encode_child_fn(spec, pnode, &ev_ty, env.registry)?;
                f.instruction(&Instruction::LocalGet(0));
                match wasm_val_type(p_in.as_ref()) {
                  ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(EnumLayout::payload_offset(pi)))),
                  _ => f.instruction(&Instruction::I32Load(mem_i32(EnumLayout::payload_offset(pi)))),
                };
                f.instruction(&Instruction::Call(c_fn));
                f.instruction(&Instruction::LocalSet(5));

                f.instruction(&Instruction::LocalGet(1));
                f.instruction(&Instruction::I32Load(mem_i32(8)));
                f.instruction(&Instruction::LocalSet(7));
                f.instruction(&Instruction::LocalGet(1));
                f.instruction(&Instruction::I32Const(DESC_LIST_HEAP));
                f.instruction(&Instruction::Call(io + FN_LIST_PREPARE_APPEND));
                f.instruction(&Instruction::LocalTee(1));
                f.instruction(&Instruction::LocalGet(7));
                f.instruction(&Instruction::I32Const(3));
                f.instruction(&Instruction::I32Shl);
                f.instruction(&Instruction::I32Add);
                f.instruction(&Instruction::LocalGet(5));
                f.instruction(&Instruction::I32Store(mem_i32(16)));
              }
              emit_ev_i32(&mut f, v_list, 1);
            }
            f.instruction(&Instruction::Else);
          }
          f.instruction(&Instruction::Unreachable);
          for _ in 0..open {
            f.instruction(&Instruction::End);
          }
        }
      }
      _ => {
        return Err(PerceusCodegenError::new(
          "$map_enc",
          format!("unsupported ShapeNode `{node:?}` when encoding to EdnValue"),
        ));
      }
    }
    f.instruction(&Instruction::End);
    return Ok(f);
  }

  // Concrete output type
  match node {
    ShapeNode::Nil | ShapeNode::Unit | ShapeNode::Bool | ShapeNode::Number | ShapeNode::Numeric(_) | ShapeNode::Tag => {
      f.instruction(&Instruction::LocalGet(0));
    }
    ShapeNode::String | ShapeNode::Symbol | ShapeNode::Buffer => {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::Call(io + FN_RC_DUP));
      f.instruction(&Instruction::LocalGet(0));
    }
    ShapeNode::Ref(inner) => {
      let CalcitTypeAnnotation::Ref(out_inner, _) = out_ty.as_ref() else {
        return Err(PerceusCodegenError::new("$map_enc", "expected Ref output"));
      };
      let inner_in = unwrap_schema_alias(spec.node_in_types[*inner].as_ref()).unwrap_or_else(|| spec.node_in_types[*inner].clone());
      let out_vt = wasm_val_type(out_inner.as_ref());
      let out_heap = classify_ownership(out_inner.as_ref()).is_heap_managed() && out_vt == ValType::I32;
      let desc_id = if out_heap { DESC_REF_HEAP } else { DESC_REF_SCALAR };
      let kind_and_size = (MIN_ALLOC_BYTES << 16) | (desc_id & 0xFFFF);
      let c_fn = lookup_map_encode_child_fn(spec, *inner, out_inner.as_ref(), env.registry)?;

      f.instruction(&Instruction::LocalGet(0));
      match wasm_val_type(inner_in.as_ref()) {
        ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(8))),
        _ => f.instruction(&Instruction::I32Load(mem_i32(8))),
      };
      f.instruction(&Instruction::Call(c_fn));
      match out_vt {
        ValType::F64 => f.instruction(&Instruction::LocalSet(v_f64)),
        _ => f.instruction(&Instruction::LocalSet(5)),
      };
      f.instruction(&Instruction::I32Const(MIN_ALLOC_BYTES));
      f.instruction(&Instruction::Call(io + FN_ALLOC));
      f.instruction(&Instruction::LocalTee(1));
      f.instruction(&Instruction::I32Const(kind_and_size));
      f.instruction(&Instruction::I32Store(mem_i32(4)));
      f.instruction(&Instruction::LocalGet(1));
      match out_vt {
        ValType::F64 => {
          f.instruction(&Instruction::LocalGet(v_f64));
          f.instruction(&Instruction::F64Store(mem_f64(8)));
        }
        _ => {
          f.instruction(&Instruction::LocalGet(5));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
        }
      }
      f.instruction(&Instruction::LocalGet(1));
    }
    ShapeNode::MapOption { inner, .. } => {
      if !out_ty.is_option_type() {
        return Err(PerceusCodegenError::new("$map_enc", "expected Option output"));
      }
      let in_opt_layout = env
        .registry
        .lookup_enum_spec(None, in_ty.as_ref(), None)
        .ok_or_else(|| PerceusCodegenError::new("$map_enc", "missing input Option layout"))?;
      let out_opt_layout = env
        .registry
        .lookup_enum_spec(None, out_ty.as_ref(), None)
        .ok_or_else(|| PerceusCodegenError::new("$map_enc", "missing output Option layout"))?;
      let in_some_idx = in_opt_layout.resolve_variant_index(&EdnTag::new("some"), None).unwrap_or(0) as i32;
      let out_some_idx = out_opt_layout.resolve_variant_index(&EdnTag::new("some"), None).unwrap_or(0) as i32;
      let out_none_idx = out_opt_layout.resolve_variant_index(&EdnTag::new("none"), None).unwrap_or(1) as i32;
      let applied = extract_applied_type_args(out_ty.as_ref());
      let out_inner = applied
        .first()
        .ok_or_else(|| PerceusCodegenError::new("$map_enc", "Option output missing inner type"))?;
      let out_vt = wasm_val_type(out_inner.as_ref());
      let inner_in = unwrap_schema_alias(spec.node_in_types[*inner].as_ref()).unwrap_or_else(|| spec.node_in_types[*inner].clone());
      let c_fn = lookup_map_encode_child_fn(spec, *inner, out_inner.as_ref(), env.registry)?;

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::I32Const(in_some_idx));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
      {
        f.instruction(&Instruction::LocalGet(0));
        match wasm_val_type(inner_in.as_ref()) {
          ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(16))),
          _ => f.instruction(&Instruction::I32Load(mem_i32(16))),
        };
        f.instruction(&Instruction::Call(c_fn));
        match out_vt {
          ValType::F64 => f.instruction(&Instruction::LocalSet(v_f64)),
          _ => f.instruction(&Instruction::LocalSet(5)),
        };
        f.instruction(&Instruction::I32Const(out_opt_layout.total_bytes));
        f.instruction(&Instruction::Call(io + FN_ALLOC));
        f.instruction(&Instruction::LocalTee(1));
        f.instruction(&Instruction::I32Const(out_opt_layout.kind_and_size));
        f.instruction(&Instruction::I32Store(mem_i32(4)));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(out_some_idx));
        f.instruction(&Instruction::I32Store(mem_i32(8)));
        f.instruction(&Instruction::LocalGet(1));
        match out_vt {
          ValType::F64 => {
            f.instruction(&Instruction::LocalGet(v_f64));
            f.instruction(&Instruction::F64Store(mem_f64(16)));
          }
          _ => {
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::I32Store(mem_i32(16)));
          }
        }
        f.instruction(&Instruction::LocalGet(1));
      }
      f.instruction(&Instruction::Else);
      {
        f.instruction(&Instruction::I32Const(out_opt_layout.total_bytes));
        f.instruction(&Instruction::Call(io + FN_ALLOC));
        f.instruction(&Instruction::LocalTee(1));
        f.instruction(&Instruction::I32Const(out_opt_layout.kind_and_size));
        f.instruction(&Instruction::I32Store(mem_i32(4)));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(out_none_idx));
        f.instruction(&Instruction::I32Store(mem_i32(8)));
        f.instruction(&Instruction::LocalGet(1));
      }
      f.instruction(&Instruction::End);
    }
    ShapeNode::Struct { fields, .. } => {
      let (out_k, out_v) =
        extract_map_kv_types(out_ty.as_ref()).ok_or_else(|| PerceusCodegenError::new("$map_enc", "expected Map output for Struct"))?;
      let use_str_keys = match out_k.as_ref() {
        CalcitTypeAnnotation::Tag => false,
        CalcitTypeAnnotation::String => true,
        _ => {
          return Err(PerceusCodegenError::new(
            "$map_enc",
            format!("expected Tag or String map key for Struct encode-map-as, got `{out_k:?}`"),
          ));
        }
      };
      let v_vt = wasm_val_type(out_v.as_ref());
      let v_heap = classify_ownership(out_v.as_ref()).is_heap_managed() && v_vt == ValType::I32;
      let m_desc = map_desc_id(use_str_keys, v_heap);
      let s_layout = env
        .registry
        .lookup_struct_spec(None, in_ty.as_ref(), None)
        .ok_or_else(|| PerceusCodegenError::new("$map_enc", "missing struct layout"))?;

      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::Call(io + FN_ALLOC));
      f.instruction(&Instruction::LocalTee(1));
      f.instruction(&Instruction::I32Const((16 << 16) | m_desc));
      f.instruction(&Instruction::I32Store(mem_i32(4)));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Store(mem_i32(12)));

      let emit_insert_struct_kv = |f: &mut Function, fname: &str| -> Result<(), PerceusCodegenError> {
        if use_str_keys {
          let (k_addr, k_len) = env.registry.lookup_string(fname.as_bytes());
          f.instruction(&Instruction::I32Const(k_addr));
          f.instruction(&Instruction::I32Const(k_len));
          f.instruction(&Instruction::Call(io + FN_STR_FROM_RODATA));
          f.instruction(&Instruction::LocalSet(4));
        }
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(7));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(m_desc));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Call(io + FN_MAP_PREPARE_INSERT));
        f.instruction(&Instruction::LocalTee(1));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalTee(7));
        if use_str_keys {
          f.instruction(&Instruction::LocalGet(4));
        } else {
          let tag_id = *env
            .registry
            .tag_ids
            .get(fname)
            .ok_or_else(|| PerceusCodegenError::new("$map_enc", format!("missing tag id `:{fname}`")))?;
          f.instruction(&Instruction::I32Const(tag_id));
        }
        f.instruction(&Instruction::I32Store(mem_i32(16)));
        f.instruction(&Instruction::LocalGet(7));
        match v_vt {
          ValType::F64 => {
            f.instruction(&Instruction::LocalGet(v_f64));
            f.instruction(&Instruction::F64Store(mem_f64(24)));
          }
          _ => {
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::I32Store(mem_i32(24)));
          }
        }
        Ok(())
      };

      for (fname, fnode) in fields {
        let layout_idx = s_layout
          .resolve_field_index(&EdnTag::new(fname.as_str()), None)
          .ok_or_else(|| PerceusCodegenError::new("$map_enc", format!("unknown struct field `{fname}`")))?;
        let offset = s_layout.field_offset(layout_idx);

        if let ShapeNode::MapOption { inner, .. } = spec.graph.nodes[*fnode] {
          let use_tagged_opt = is_nominal_named(out_v.as_ref(), "EdnValue") && option_needs_tagged_some(&spec.graph, inner);
          let f_opt_ty = &s_layout.fields[layout_idx].ty;
          let opt_layout = env
            .registry
            .lookup_enum_spec(None, f_opt_ty.as_ref(), None)
            .ok_or_else(|| PerceusCodegenError::new("$map_enc", "missing Option field layout"))?;
          let some_idx = opt_layout.resolve_variant_index(&EdnTag::new("some"), None).unwrap_or(0) as i32;
          let inner_in = unwrap_schema_alias(spec.node_in_types[inner].as_ref()).unwrap_or_else(|| spec.node_in_types[inner].clone());
          let child_target_node = if use_tagged_opt { *fnode } else { inner };
          let c_fn = lookup_map_encode_child_fn(spec, child_target_node, out_v.as_ref(), env.registry)?;

          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Load(mem_i32(offset)));
          f.instruction(&Instruction::LocalTee(7));
          f.instruction(&Instruction::I32Load(mem_i32(8)));
          f.instruction(&Instruction::I32Const(some_idx));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::If(BlockType::Empty));
          {
            if use_tagged_opt {
              f.instruction(&Instruction::LocalGet(7));
            } else {
              f.instruction(&Instruction::LocalGet(7));
              match wasm_val_type(inner_in.as_ref()) {
                ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(16))),
                _ => f.instruction(&Instruction::I32Load(mem_i32(16))),
              };
            }
            f.instruction(&Instruction::Call(c_fn));
            match v_vt {
              ValType::F64 => f.instruction(&Instruction::LocalSet(v_f64)),
              _ => f.instruction(&Instruction::LocalSet(5)),
            };
            emit_insert_struct_kv(&mut f, fname.as_str())?;
          }
          f.instruction(&Instruction::End);
        } else {
          let f_in = unwrap_schema_alias(spec.node_in_types[*fnode].as_ref()).unwrap_or_else(|| spec.node_in_types[*fnode].clone());
          let c_fn = lookup_map_encode_child_fn(spec, *fnode, out_v.as_ref(), env.registry)?;

          f.instruction(&Instruction::LocalGet(0));
          match wasm_val_type(f_in.as_ref()) {
            ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(offset))),
            _ => f.instruction(&Instruction::I32Load(mem_i32(offset))),
          };
          f.instruction(&Instruction::Call(c_fn));
          match v_vt {
            ValType::F64 => f.instruction(&Instruction::LocalSet(v_f64)),
            _ => f.instruction(&Instruction::LocalSet(5)),
          };
          emit_insert_struct_kv(&mut f, fname.as_str())?;
        }
      }
      f.instruction(&Instruction::LocalGet(1));
    }
    ShapeNode::List(inner) | ShapeNode::Set(inner) => {
      let is_set = matches!(node, ShapeNode::Set(_));
      let out_elem = extract_list_elem_type(out_ty.as_ref())
        .or_else(|| extract_set_elem_type(out_ty.as_ref()))
        .ok_or_else(|| PerceusCodegenError::new("$map_enc", "expected List/Set output"))?;
      let out_vt = wasm_val_type(out_elem.as_ref());
      let out_heap = classify_ownership(out_elem.as_ref()).is_heap_managed() && out_vt == ValType::I32;
      let desc = match (is_set, out_heap) {
        (false, false) => DESC_LIST_SCALAR,
        (false, true) => DESC_LIST_HEAP,
        (true, false) => DESC_SET_SCALAR,
        (true, true) => DESC_SET_HEAP,
      };
      let inner_in = unwrap_schema_alias(spec.node_in_types[*inner].as_ref()).unwrap_or_else(|| spec.node_in_types[*inner].clone());
      let in_vt = wasm_val_type(inner_in.as_ref());
      let c_fn = lookup_map_encode_child_fn(spec, *inner, out_elem.as_ref(), env.registry)?;

      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::Call(io + FN_ALLOC));
      f.instruction(&Instruction::LocalTee(1));
      f.instruction(&Instruction::I32Const((16 << 16) | desc));
      f.instruction(&Instruction::I32Store(mem_i32(4)));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Store(mem_i32(12)));

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(2));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::LocalSet(3));
      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Const(3));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        match in_vt {
          ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(16))),
          _ => f.instruction(&Instruction::I32Load(mem_i32(16))),
        };
        f.instruction(&Instruction::Call(c_fn));
        match out_vt {
          ValType::F64 => f.instruction(&Instruction::LocalSet(v_f64)),
          _ => f.instruction(&Instruction::LocalSet(5)),
        };

        let emit_append = |f: &mut Function| {
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::I32Load(mem_i32(8)));
          f.instruction(&Instruction::LocalSet(7));
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::I32Const(desc));
          f.instruction(&Instruction::Call(io + FN_LIST_PREPARE_APPEND));
          f.instruction(&Instruction::LocalTee(1));
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(3));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          match out_vt {
            ValType::F64 => {
              f.instruction(&Instruction::LocalGet(v_f64));
              f.instruction(&Instruction::F64Store(mem_f64(16)));
            }
            _ => {
              f.instruction(&Instruction::LocalGet(5));
              f.instruction(&Instruction::I32Store(mem_i32(16)));
            }
          }
        };

        if is_set {
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::LocalSet(8));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::LocalSet(7));
          f.instruction(&Instruction::Block(BlockType::Empty));
          f.instruction(&Instruction::Loop(BlockType::Empty));
          {
            f.instruction(&Instruction::LocalGet(7));
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::I32GeU);
            f.instruction(&Instruction::BrIf(1));

            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::LocalGet(7));
            f.instruction(&Instruction::I32Const(3));
            f.instruction(&Instruction::I32Shl);
            f.instruction(&Instruction::I32Add);
            match out_vt {
              ValType::F64 => {
                f.instruction(&Instruction::F64Load(mem_f64(16)));
                f.instruction(&Instruction::LocalGet(v_f64));
                f.instruction(&Instruction::F64Eq);
              }
              _ if out_heap => {
                f.instruction(&Instruction::I32Load(mem_i32(16)));
                f.instruction(&Instruction::LocalGet(5));
                f.instruction(&Instruction::Call(io + FN_DISPATCH_EQ_BORROW));
              }
              _ => {
                f.instruction(&Instruction::I32Load(mem_i32(16)));
                f.instruction(&Instruction::LocalGet(5));
                f.instruction(&Instruction::I32Eq);
              }
            }
            f.instruction(&Instruction::If(BlockType::Empty));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::LocalSet(8));
            f.instruction(&Instruction::Br(2));
            f.instruction(&Instruction::End);

            f.instruction(&Instruction::LocalGet(7));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(7));
            f.instruction(&Instruction::Br(0));
          }
          f.instruction(&Instruction::End);
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::LocalGet(8));
          f.instruction(&Instruction::If(BlockType::Empty));
          if out_heap {
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::Call(io + FN_RC_DROP));
          }
          f.instruction(&Instruction::Else);
          emit_append(&mut f);
          f.instruction(&Instruction::End);
        } else {
          emit_append(&mut f);
        }

        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(3));
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::LocalGet(1));
    }
    ShapeNode::Map { key, value } => {
      let (out_k, out_v) =
        extract_map_kv_types(out_ty.as_ref()).ok_or_else(|| PerceusCodegenError::new("$map_enc", "expected Map output"))?;
      let k_vt = wasm_val_type(out_k.as_ref());
      let v_vt = wasm_val_type(out_v.as_ref());
      let k_heap = classify_ownership(out_k.as_ref()).is_heap_managed() && k_vt == ValType::I32;
      let v_heap = classify_ownership(out_v.as_ref()).is_heap_managed() && v_vt == ValType::I32;
      let m_desc = map_desc_id(k_heap, v_heap);
      let k_in = unwrap_schema_alias(spec.node_in_types[*key].as_ref()).unwrap_or_else(|| spec.node_in_types[*key].clone());
      let v_in = unwrap_schema_alias(spec.node_in_types[*value].as_ref()).unwrap_or_else(|| spec.node_in_types[*value].clone());
      let k_fn = lookup_map_encode_child_fn(spec, *key, out_k.as_ref(), env.registry)?;
      let v_fn = lookup_map_encode_child_fn(spec, *value, out_v.as_ref(), env.registry)?;

      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::Call(io + FN_ALLOC));
      f.instruction(&Instruction::LocalTee(1));
      f.instruction(&Instruction::I32Const((16 << 16) | m_desc));
      f.instruction(&Instruction::I32Store(mem_i32(4)));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Store(mem_i32(12)));

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(2));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::LocalSet(3));
      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalTee(7));
        match wasm_val_type(k_in.as_ref()) {
          ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(16))),
          _ => f.instruction(&Instruction::I32Load(mem_i32(16))),
        };
        f.instruction(&Instruction::Call(k_fn));
        match k_vt {
          ValType::F64 => f.instruction(&Instruction::LocalSet(k_f64)),
          _ => f.instruction(&Instruction::LocalSet(4)),
        };

        f.instruction(&Instruction::LocalGet(7));
        match wasm_val_type(v_in.as_ref()) {
          ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(24))),
          _ => f.instruction(&Instruction::I32Load(mem_i32(24))),
        };
        f.instruction(&Instruction::Call(v_fn));
        match v_vt {
          ValType::F64 => f.instruction(&Instruction::LocalSet(v_f64)),
          _ => f.instruction(&Instruction::LocalSet(5)),
        };

        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(7));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(m_desc));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Call(io + FN_MAP_PREPARE_INSERT));
        f.instruction(&Instruction::LocalTee(1));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalTee(7));
        match k_vt {
          ValType::F64 => {
            f.instruction(&Instruction::LocalGet(k_f64));
            f.instruction(&Instruction::F64Store(mem_f64(16)));
          }
          _ => {
            f.instruction(&Instruction::LocalGet(4));
            f.instruction(&Instruction::I32Store(mem_i32(16)));
          }
        }
        f.instruction(&Instruction::LocalGet(7));
        match v_vt {
          ValType::F64 => {
            f.instruction(&Instruction::LocalGet(v_f64));
            f.instruction(&Instruction::F64Store(mem_f64(24)));
          }
          _ => {
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::I32Store(mem_i32(24)));
          }
        }

        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(3));
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::LocalGet(1));
    }
    ShapeNode::Tuple(slots) => {
      let CalcitTypeAnnotation::Tuple(out_slots) = out_ty.as_ref() else {
        return Err(PerceusCodegenError::new("$map_enc", "expected Tuple output"));
      };
      for (si, (&snode, out_s)) in slots.iter().zip(out_slots.iter()).enumerate() {
        let s_in = unwrap_schema_alias(spec.node_in_types[snode].as_ref()).unwrap_or_else(|| spec.node_in_types[snode].clone());
        let c_fn = lookup_map_encode_child_fn(spec, snode, out_s.as_ref(), env.registry)?;
        f.instruction(&Instruction::LocalGet(0));
        match wasm_val_type(s_in.as_ref()) {
          ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(16 + (si as u64) * 8))),
          _ => f.instruction(&Instruction::I32Load(mem_i32(16 + (si as u64) * 8))),
        };
        f.instruction(&Instruction::Call(c_fn));
        match wasm_val_type(out_s.as_ref()) {
          ValType::F64 => f.instruction(&Instruction::LocalSet(slot_f64_loc(si))),
          _ => f.instruction(&Instruction::LocalSet(slot_i32_loc(si))),
        };
      }
      let (total_bytes, kind_and_size) = if let Some(s_layout) = env.registry.lookup_struct_spec(None, out_ty.as_ref(), None) {
        (s_layout.total_bytes, s_layout.kind_and_size)
      } else {
        let any_heap = out_slots.iter().any(|st| classify_ownership(st.as_ref()).is_heap_managed());
        let desc = if any_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };
        let tb = (16 + (slots.len() as i32) * 8).max(MIN_ALLOC_BYTES);
        let ks = (compute_header_size_tag(tb) << 16) | (desc & 0xFFFF);
        (tb, ks)
      };
      f.instruction(&Instruction::I32Const(total_bytes));
      f.instruction(&Instruction::Call(io + FN_ALLOC));
      f.instruction(&Instruction::LocalTee(1));
      f.instruction(&Instruction::I32Const(kind_and_size));
      f.instruction(&Instruction::I32Store(mem_i32(4)));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Const(slots.len() as i32));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Const(slots.len() as i32));
      f.instruction(&Instruction::I32Store(mem_i32(12)));
      for (si, out_s) in out_slots.iter().enumerate() {
        f.instruction(&Instruction::LocalGet(1));
        match wasm_val_type(out_s.as_ref()) {
          ValType::F64 => {
            f.instruction(&Instruction::LocalGet(slot_f64_loc(si)));
            f.instruction(&Instruction::F64Store(mem_f64(16 + (si as u64) * 8)));
          }
          _ => {
            f.instruction(&Instruction::LocalGet(slot_i32_loc(si)));
            f.instruction(&Instruction::I32Store(mem_i32(16 + (si as u64) * 8)));
          }
        }
      }
      f.instruction(&Instruction::LocalGet(1));
    }
    ShapeNode::Enum { variants, .. } => {
      let in_e_layout = env
        .registry
        .lookup_enum_spec(None, in_ty.as_ref(), None)
        .ok_or_else(|| PerceusCodegenError::new("$map_enc", "missing input Enum layout"))?;
      let out_e_layout = env
        .registry
        .lookup_enum_spec(None, out_ty.as_ref(), None)
        .ok_or_else(|| PerceusCodegenError::new("$map_enc", "missing output Enum layout"))?;
      let out_tmpl = env
        .registry
        .resolve_enum_template(None, out_ty.as_ref())
        .ok_or_else(|| PerceusCodegenError::new("$map_enc", "missing output Enum template"))?;
      let applied = extract_applied_type_args(out_ty.as_ref());
      let mut bindings = HashMap::new();
      for (g, a) in out_tmpl.generics.iter().zip(applied.iter()) {
        bindings.insert(g.clone(), a.clone());
      }
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(2));
      let mut open = 0usize;
      for (vname, payloads) in variants {
        let in_v_idx = in_e_layout
          .resolve_variant_index(&EdnTag::new(vname.as_str()), None)
          .ok_or_else(|| PerceusCodegenError::new("$map_enc", "missing input Enum variant"))? as i32;
        let out_v_idx = out_e_layout
          .resolve_variant_index(&EdnTag::new(vname.as_str()), None)
          .ok_or_else(|| PerceusCodegenError::new("$map_enc", "missing output Enum variant"))? as i32;
        let ov = out_tmpl
          .variants
          .iter()
          .find(|v| v.tag.ref_str() == vname.as_str())
          .ok_or_else(|| PerceusCodegenError::new("$map_enc", "missing output Enum variant template"))?;

        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Const(in_v_idx));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
        open += 1;

        f.instruction(&Instruction::I32Const(out_e_layout.total_bytes));
        f.instruction(&Instruction::Call(io + FN_ALLOC));
        f.instruction(&Instruction::LocalTee(1));
        f.instruction(&Instruction::I32Const(out_e_layout.kind_and_size));
        f.instruction(&Instruction::I32Store(mem_i32(4)));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(out_v_idx));
        f.instruction(&Instruction::I32Store(mem_i32(8)));

        for (pi, (&pnode, opt_ty)) in payloads.iter().zip(ov.payload_types.iter()).enumerate() {
          let out_p_ty = if bindings.is_empty() {
            opt_ty.clone()
          } else {
            opt_ty.substitute_type_vars(&bindings)
          };
          let p_in = unwrap_schema_alias(spec.node_in_types[pnode].as_ref()).unwrap_or_else(|| spec.node_in_types[pnode].clone());
          let c_fn = lookup_map_encode_child_fn(spec, pnode, out_p_ty.as_ref(), env.registry)?;
          f.instruction(&Instruction::LocalGet(0));
          match wasm_val_type(p_in.as_ref()) {
            ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(EnumLayout::payload_offset(pi)))),
            _ => f.instruction(&Instruction::I32Load(mem_i32(EnumLayout::payload_offset(pi)))),
          };
          f.instruction(&Instruction::Call(c_fn));
          match wasm_val_type(out_p_ty.as_ref()) {
            ValType::F64 => {
              f.instruction(&Instruction::LocalSet(v_f64));
              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::LocalGet(v_f64));
              f.instruction(&Instruction::F64Store(mem_f64(EnumLayout::payload_offset(pi))));
            }
            _ => {
              f.instruction(&Instruction::LocalSet(5));
              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::LocalGet(5));
              f.instruction(&Instruction::I32Store(mem_i32(EnumLayout::payload_offset(pi))));
            }
          }
        }
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::Else);
      }
      f.instruction(&Instruction::Unreachable);
      for _ in 0..open {
        f.instruction(&Instruction::End);
      }
    }
    _ => {
      return Err(PerceusCodegenError::new(
        "$map_enc",
        format!("unsupported ShapeNode `{node:?}` for concrete output `{out_ty:?}`"),
      ));
    }
  }

  f.instruction(&Instruction::End);
  Ok(f)
}
