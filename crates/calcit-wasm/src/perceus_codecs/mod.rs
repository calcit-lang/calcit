//! Perceus-native JSON, Cirru EDN, and monomorphized `DataShape` codecs.
//!
//! All buffers, intermediate AST arenas, growable string builders, and decoded
//! values allocate through Perceus `FN_ALLOC` and release through `FN_FREE` /
//! `FN_RC_DROP`, maintaining a single `$live_allocs` ledger with zero leaks on
//! both `:ok` and `:err` paths.

mod cirru_emit;
mod cirru_parse;
mod data_shape;
mod dispatch;
mod edn_emit;
mod edn_parse;
mod equality;
mod json_emit;
mod json_parse;
mod map_decode;
mod map_encode;
mod plan;
mod string_builder;
mod tag_runtime;

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use calcit_core::calcit::CalcitTypeAnnotation;
use wasm_encoder::{BlockType, CodeSection, Function, FunctionSection, Instruction, TypeSection, ValType};

use crate::compiled_fn::CompiledFn;
use crate::number_format;
use crate::number_parse::{compile_number_parse_slice, compile_number_parse_slice_validator};
use crate::perceus_codegen::{
  ANY_KIND_AND_SIZE, BOXED_EXISTENTIAL_BYTES, CompileEnv, FN_ALLOC, PerceusCodegenError, TypeRegistry, classify_ownership,
  intern_wasm_sig, mem_f64, mem_i32, mem_u8, unwrap_schema_alias, wasm_val_type,
};

pub(crate) use data_shape::{ShapeGraph, ShapeNode};
pub(crate) use dispatch::{
  is_codec_core_intrinsic, try_emit_codec_core_call, try_emit_codec_method, try_emit_codec_nominal_borrowed_equals,
  try_emit_codec_proc, try_emit_local_compound_to_str,
};
pub(crate) use plan::prepare_codecs_for_program;

use cirru_emit::{
  build_fn_cirru_format_entry, build_fn_cirru_node_kind, build_fn_cirru_one_liner, build_fn_cirru_one_liner_entry,
  build_fn_cirru_push_inline, build_fn_cirru_push_leaf, build_fn_cirru_write_tree,
};
use cirru_parse::{
  build_fn_cirru_alloc_node, build_fn_cirru_append_form, build_fn_cirru_free_arena, build_fn_cirru_has_later_key,
  build_fn_cirru_node_to_quote, build_fn_cirru_node_to_val, build_fn_cirru_parse, build_fn_cirru_parse_items,
  build_fn_cirru_parse_list, build_fn_cirru_parse_list_entry, build_fn_cirru_parse_quote_entry, build_fn_cirru_push_child,
  build_fn_cirru_quote_to_val, build_fn_cirru_same_form,
};
use edn_emit::{build_fn_edn_fmt_ev, build_fn_edn_formatter};
use edn_parse::{build_fn_edn_decode_entry, build_fn_edn_decode_node, build_fn_edn_parse_ev_entry, build_fn_edn_parse_ev_node};
use equality::{build_fn_edn_eq, build_fn_json_eq};
use json_emit::{build_fn_json_fmt_ev, build_fn_json_fmt_jv, build_fn_json_serializer};
use json_parse::{
  build_fn_json_parse_entry, build_fn_json_parse_str, build_fn_json_parse_val, build_fn_json_skip_ws, build_fn_parse_edn_number,
  build_fn_parse_num_slice,
};
use map_decode::{build_fn_map_decode_entry, build_fn_map_decode_node};
use map_encode::{build_fn_map_encode_entry, build_fn_map_encode_node};
use string_builder::{
  build_fn_sb_ensure, build_fn_sb_finish, build_fn_sb_free, build_fn_sb_new, build_fn_sb_push_bytes, build_fn_sb_push_cirru_token,
  build_fn_sb_push_display_str, build_fn_sb_push_edn_f64, build_fn_sb_push_indent, build_fn_sb_push_json_f64,
  build_fn_sb_push_json_str, build_fn_sb_push_u8,
};
use tag_runtime::{build_fn_tag_compare, build_fn_turn_tag};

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
  strict_struct_fields: bool,
  graph: ShapeGraph,
  node_types: Vec<Arc<CalcitTypeAnnotation>>,
  node_fn_indices: Vec<u32>,
  entry_try_fn_idx: u32,
  child_key_decoder_key: Option<String>,
  child_val_decoder_key: Option<String>,
  child_node_decoders: HashMap<usize, String>,
  child_union_member_decoders: Vec<(usize, String)>,
  child_union_val_decoders: HashMap<usize, Vec<(Arc<CalcitTypeAnnotation>, String)>>,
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
  schema_directed: bool,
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
  uses_cirru_list_parse: bool,
  uses_cirru_quote_parse: bool,
  uses_cirru_quote_to_list: bool,
  uses_cirru_emit: bool,
  uses_turn_tag: bool,
  uses_tag_compare: bool,
  uses_edn_value_parse: bool,
  uses_number_parse: bool,

  fn_sb_new: u32,
  fn_sb_ensure: u32,
  fn_sb_push_u8: u32,
  fn_sb_push_bytes: u32,
  fn_sb_push_indent: u32,
  fn_sb_push_json_str: u32,
  fn_sb_push_cirru_token: u32,
  fn_sb_push_display_str: u32,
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
  fn_cirru_parse_list: u32,
  fn_cirru_node_to_val: u32,
  fn_cirru_parse_list_entry: u32,
  fn_cirru_node_to_quote: u32,
  fn_cirru_parse_quote_entry: u32,
  fn_cirru_quote_to_val: u32,
  pub(crate) fn_turn_tag: u32,
  pub(crate) fn_tag_compare: u32,
  fn_cirru_push_leaf: u32,
  fn_cirru_push_inline: u32,
  fn_cirru_one_liner: u32,
  fn_cirru_node_kind: u32,
  fn_cirru_write_tree: u32,
  fn_cirru_format_entry: u32,
  fn_cirru_one_liner_entry: u32,
  fn_edn_parse_ev_node: u32,
  fn_edn_parse_ev_entry: u32,

  json_serializers: BTreeMap<String, JsonSerializeSpec>,
  edn_formatters: BTreeMap<String, EdnFormatSpec>,
  edn_decoders: BTreeMap<String, EdnShapeDecoderSpec>,
  map_decoders: BTreeMap<String, MapShapeDecoderSpec>,
  map_encoders: BTreeMap<String, MapShapeEncoderSpec>,
  pub(crate) function_names: Vec<(u32, String)>,
}

pub(crate) fn is_nominal_named(ty: &CalcitTypeAnnotation, short_name: &str) -> bool {
  if let Some(exp) = unwrap_schema_alias(ty) {
    return is_nominal_named(exp.as_ref(), short_name);
  }
  let is_core_identity = |name: &str| {
    let stripped = name.trim_start_matches('\'');
    stripped == short_name || stripped.strip_prefix("calcit.core/") == Some(short_name)
  };
  match ty {
    CalcitTypeAnnotation::TypeRef(name, _) => is_core_identity(name),
    CalcitTypeAnnotation::Enum(def, _) => is_core_identity(def.definition_ref().map_or_else(|| def.name().ref_str(), AsRef::as_ref)),
    _ => false,
  }
}

fn result_str_err_type(ok_ty: Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("calcit.core/Result"),
    Arc::new(vec![ok_ty, Arc::new(CalcitTypeAnnotation::String)]),
  ))
}

fn cirru_node_list_type() -> Arc<CalcitTypeAnnotation> {
  Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("calcit.core/CirruNode"),
    Arc::new(Vec::new()),
  ))))
}

fn emit_push_rodata_lit(f: &mut Function, registry: &TypeRegistry, fn_sb_push_bytes: u32, sb_local: u32, lit: &[u8]) {
  let (addr, len) = registry.lookup_string(lit);
  f.instruction(&Instruction::LocalGet(sb_local));
  f.instruction(&Instruction::I32Const(addr));
  f.instruction(&Instruction::I32Const(len));
  f.instruction(&Instruction::Call(fn_sb_push_bytes));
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

#[allow(clippy::too_many_arguments)]
fn emit_box_scalar_for_union_out_box(
  f: &mut Function,
  io: u32,
  registry: &TypeRegistry,
  member_ty: &CalcitTypeAnnotation,
  out_box_local: u32,
  ptr_local: u32,
  val_i32_local: u32,
  val_f64_local: u32,
) -> Result<(), PerceusCodegenError> {
  if !classify_ownership(member_ty).is_scalar() {
    return Ok(());
  }
  let canonical_ty = match member_ty {
    CalcitTypeAnnotation::Numeric(_) => &CalcitTypeAnnotation::Number,
    other => other,
  };
  let type_tag_id = registry
    .lookup_any_type_id(canonical_ty, "")
    .ok_or_else(|| PerceusCodegenError::new("$union_dec", format!("missing Any type tag for union scalar `{member_ty:?}`")))?;
  let vt = wasm_val_type(member_ty);
  match vt {
    ValType::F64 => {
      f.instruction(&Instruction::LocalGet(out_box_local));
      f.instruction(&Instruction::F64Load(mem_f64(8)));
      f.instruction(&Instruction::LocalSet(val_f64_local));
    }
    _ => {
      f.instruction(&Instruction::LocalGet(out_box_local));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(val_i32_local));
    }
  }
  f.instruction(&Instruction::I32Const(BOXED_EXISTENTIAL_BYTES));
  f.instruction(&Instruction::Call(io + FN_ALLOC));
  f.instruction(&Instruction::LocalTee(ptr_local));
  f.instruction(&Instruction::I32Const(ANY_KIND_AND_SIZE));
  f.instruction(&Instruction::I32Store(mem_i32(4)));
  f.instruction(&Instruction::LocalGet(ptr_local));
  f.instruction(&Instruction::I32Const(type_tag_id));
  f.instruction(&Instruction::I32Store(mem_i32(8)));
  f.instruction(&Instruction::LocalGet(ptr_local));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32Store(mem_i32(12)));
  f.instruction(&Instruction::LocalGet(ptr_local));
  match vt {
    ValType::F64 => {
      f.instruction(&Instruction::LocalGet(val_f64_local));
      f.instruction(&Instruction::F64Store(mem_f64(16)));
    }
    _ => {
      f.instruction(&Instruction::LocalGet(val_i32_local));
      f.instruction(&Instruction::I64ExtendI32U);
      f.instruction(&Instruction::I64Store(mem_f64(16)));
    }
  }
  f.instruction(&Instruction::LocalGet(out_box_local));
  f.instruction(&Instruction::LocalGet(ptr_local));
  f.instruction(&Instruction::I32Store(mem_i32(8)));
  Ok(())
}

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
    let mut reg = |name: String, params: Vec<ValType>, results: Vec<ValType>| -> u32 {
      let sig = intern_wasm_sig(type_sec, sig_cache, params, results);
      func_sec.function(sig);
      let idx = next_idx;
      next_idx += 1;
      self.function_names.push((idx, name));
      idx
    };

    for (i, function) in self.number_fns.iter().enumerate() {
      reg(format!("$codec_number_fn_{i}"), function.params.clone(), function.results.clone());
    }

    if self.uses_sb {
      self.fn_sb_new = reg("$sb_new".into(), vec![], vec![ValType::I32]);
      self.fn_sb_ensure = reg("$sb_ensure".into(), vec![ValType::I32, ValType::I32], vec![]);
      self.fn_sb_push_u8 = reg("$sb_push_u8".into(), vec![ValType::I32, ValType::I32], vec![]);
      self.fn_sb_push_bytes = reg("$sb_push_bytes".into(), vec![ValType::I32, ValType::I32, ValType::I32], vec![]);
      self.fn_sb_push_indent = reg("$sb_push_indent".into(), vec![ValType::I32, ValType::I32], vec![]);
      self.fn_sb_push_json_str = reg("$sb_push_json_str".into(), vec![ValType::I32, ValType::I32, ValType::I32], vec![]);
      self.fn_sb_push_cirru_token = reg(
        "$sb_push_cirru_token".into(),
        vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32],
        vec![],
      );
      self.fn_sb_push_display_str = reg(
        "$sb_push_display_str".into(),
        vec![ValType::I32, ValType::I32, ValType::I32],
        vec![],
      );
      if !self.json_serializers.is_empty() {
        self.fn_sb_push_json_f64 = reg("$sb_push_json_f64".into(), vec![ValType::I32, ValType::F64], vec![]);
      }
      if self.uses_edn_number_format {
        self.fn_sb_push_edn_f64 = reg("$sb_push_edn_f64".into(), vec![ValType::I32, ValType::F64], vec![]);
      }
      self.fn_sb_finish = reg("$sb_finish".into(), vec![ValType::I32], vec![ValType::I32]);
      self.fn_sb_free = reg("$sb_free".into(), vec![ValType::I32], vec![]);
    }

    if self.uses_json_eq {
      self.fn_json_eq = reg("$json_eq".into(), vec![ValType::I32, ValType::I32], vec![ValType::I32]);
    }
    if self.uses_edn_eq {
      self.fn_edn_eq = reg("$edn_eq".into(), vec![ValType::I32, ValType::I32], vec![ValType::I32]);
    }
    if self.uses_json_fmt_dynamic {
      // (sb: i32, jv_ptr: i32, pretty: i32, depth: i32)
      self.fn_json_fmt_jv = reg(
        "$json_fmt_jv".into(),
        vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32],
        vec![],
      );
    }
    if self.uses_json_fmt_ev {
      // (sb: i32, ev_ptr: i32, pretty: i32, depth: i32)
      self.fn_json_fmt_ev = reg(
        "$json_fmt_ev".into(),
        vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32],
        vec![],
      );
    }
    if self.uses_edn_fmt_dynamic {
      // (sb: i32, ev_ptr: i32, nested: i32)
      self.fn_edn_fmt_ev = reg("$edn_fmt_ev".into(), vec![ValType::I32, ValType::I32, ValType::I32], vec![]);
    }

    if self.uses_json_parse || self.uses_cirru_parser {
      // $parse_num_slice(ptr: i32, len: i32, out_f64_ptr: i32) -> end_offset_or_neg1: i32
      self.fn_parse_num_slice = reg(
        "$parse_num_slice".into(),
        vec![ValType::I32, ValType::I32, ValType::I32],
        vec![ValType::I32],
      );
    }

    if self.uses_json_parse {
      self.fn_json_skip_ws = reg(
        "$json_skip_ws".into(),
        vec![ValType::I32, ValType::I32, ValType::I32],
        vec![ValType::I32],
      );
      self.fn_json_parse_str = reg(
        "$json_parse_str".into(),
        vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32],
        vec![ValType::I32],
      );
      self.fn_json_parse_val = reg(
        "$json_parse_val".into(),
        vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32],
        vec![ValType::I32],
      );
      self.fn_json_parse_entry = reg("$json_parse_entry".into(), vec![ValType::I32], vec![ValType::I32]);
    }

    if self.uses_cirru_parser {
      self.fn_parse_edn_number = reg(
        "$parse_edn_number".into(),
        vec![ValType::I32, ValType::I32, ValType::I32],
        vec![ValType::I32],
      );
      self.fn_cirru_alloc_node = reg(
        "$cirru_alloc_node".into(),
        vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32],
        vec![ValType::I32],
      );
      self.fn_cirru_push_child = reg("$cirru_push_child".into(), vec![ValType::I32, ValType::I32], vec![ValType::I32]);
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
        self.fn_cirru_same_form = reg("$cirru_same_form".into(), vec![ValType::I32; 4], vec![ValType::I32]);
      }
      if typed_map {
        self.fn_cirru_has_later_key = reg("$cirru_has_later_key".into(), vec![ValType::I32; 5], vec![ValType::I32]);
      }
      self.fn_cirru_parse_items = reg(
        "$cirru_parse_items".into(),
        vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32, ValType::I32],
        vec![ValType::I32],
      );
      self.fn_cirru_append_form = reg("$cirru_append_form".into(), vec![ValType::I32, ValType::I32, ValType::I32], vec![]);
      self.fn_cirru_parse = reg("$cirru_parse".into(), vec![ValType::I32], vec![ValType::I32]);
      self.fn_cirru_free_arena = reg("$cirru_free_arena".into(), vec![ValType::I32], vec![]);
    }

    if self.uses_cirru_list_parse || self.uses_cirru_quote_parse {
      self.fn_cirru_parse_list = reg("$cirru_parse_list".into(), vec![ValType::I32], vec![ValType::I32]);
    }
    if self.uses_cirru_list_parse {
      self.fn_cirru_node_to_val = reg("$cirru_node_to_val".into(), vec![ValType::I32, ValType::I32], vec![ValType::I32]);
      self.fn_cirru_parse_list_entry = reg("$cirru_parse_list_entry".into(), vec![ValType::I32], vec![ValType::I32]);
    }
    if self.uses_cirru_quote_parse {
      self.fn_cirru_node_to_quote = reg("$cirru_node_to_quote".into(), vec![ValType::I32, ValType::I32], vec![ValType::I32]);
      self.fn_cirru_parse_quote_entry = reg("$cirru_parse_quote_entry".into(), vec![ValType::I32], vec![ValType::I32]);
    }
    if self.uses_cirru_quote_to_list {
      self.fn_cirru_quote_to_val = reg("$cirru_quote_to_val".into(), vec![ValType::I32], vec![ValType::I32]);
    }
    if self.uses_turn_tag {
      self.fn_turn_tag = reg("$turn_tag".into(), vec![ValType::I32], vec![ValType::I32]);
    }
    if self.uses_tag_compare {
      self.fn_tag_compare = reg("$tag_compare".into(), vec![ValType::I32, ValType::I32], vec![ValType::F64]);
    }

    if self.uses_cirru_emit {
      self.fn_cirru_push_leaf = reg("$cirru_push_leaf".into(), vec![ValType::I32, ValType::I32], vec![]);
      self.fn_cirru_push_inline = reg("$cirru_push_inline".into(), vec![ValType::I32, ValType::I32], vec![]);
      self.fn_cirru_one_liner = reg("$cirru_one_liner".into(), vec![ValType::I32, ValType::I32], vec![]);
      self.fn_cirru_node_kind = reg("$cirru_node_kind".into(), vec![ValType::I32], vec![ValType::I32]);
      self.fn_cirru_write_tree = reg("$cirru_write_tree".into(), vec![ValType::I32; 6], vec![]);
      self.fn_cirru_format_entry = reg("$cirru_format_entry".into(), vec![ValType::I32, ValType::I32], vec![ValType::I32]);
      self.fn_cirru_one_liner_entry = reg("$cirru_one_liner_entry".into(), vec![ValType::I32], vec![ValType::I32]);
    }

    if self.uses_edn_value_parse {
      self.fn_edn_parse_ev_node = reg(
        "$edn_parse_ev_node".into(),
        vec![ValType::I32, ValType::I32, ValType::I32],
        vec![ValType::I32],
      );
      self.fn_edn_parse_ev_entry = reg("$edn_parse_ev_entry".into(), vec![ValType::I32], vec![ValType::I32]);
    }

    for (key, spec) in &mut self.json_serializers {
      let vt = wasm_val_type(spec.ty.as_ref());
      // (sb: i32, val: vt, depth: i32) -> ()
      spec.fn_idx = reg(format!("$json_serialize<{key}>"), vec![ValType::I32, vt, ValType::I32], vec![]);
    }

    for (key, spec) in &mut self.edn_formatters {
      let vt = wasm_val_type(spec.ty.as_ref());
      // (sb: i32, val: vt, nested: i32) -> ()
      spec.fn_idx = reg(format!("$edn_format<{key}>"), vec![ValType::I32, vt, ValType::I32], vec![]);
    }

    for (key, spec) in &mut self.edn_decoders {
      for (node_i, slot) in spec.node_fn_indices.iter_mut().enumerate() {
        // (arena: i32, node_idx: i32, out_box: i32) -> ok: i32
        *slot = reg(
          format!("$edn_decode<{key}>#node_{node_i}"),
          vec![ValType::I32, ValType::I32, ValType::I32],
          vec![ValType::I32],
        );
      }
      // entry(str_ptr: i32) -> Result<T, String>: i32
      spec.entry_try_fn_idx = reg(format!("$edn_decode<{key}>#entry"), vec![ValType::I32], vec![ValType::I32]);
    }

    for (key, spec) in &mut self.map_decoders {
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
        spec.node_fn_indices[idx] = reg(
          format!("$map_decode<{key}>#node_{idx}"),
          vec![node_in_vt, ValType::I32],
          vec![ValType::I32],
        );
      }
      spec.entry_try_fn_idx = reg(format!("$map_decode<{key}>#entry"), vec![in_vt], vec![ValType::I32]);
    }

    for (key, spec) in &mut self.map_encoders {
      for (task_i, task) in spec.tasks.iter_mut().enumerate() {
        let in_vt = wasm_val_type(task.in_ty.as_ref());
        let out_vt = wasm_val_type(task.out_ty.as_ref());
        task.fn_idx = reg(format!("$map_encode<{key}>#task_{task_i}"), vec![in_vt], vec![out_vt]);
      }
      let root_task = &spec.tasks[spec.root_task_idx];
      let root_in_vt = wasm_val_type(root_task.in_ty.as_ref());
      let root_out_vt = wasm_val_type(root_task.out_ty.as_ref());
      spec.entry_fn_idx = reg(format!("$map_encode<{key}>#entry"), vec![root_in_vt], vec![root_out_vt]);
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
      code_sec.function(&build_fn_sb_push_display_str(self.fn_sb_push_u8, self.fn_sb_push_bytes));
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

    if self.uses_cirru_list_parse || self.uses_cirru_quote_parse {
      code_sec.function(&build_fn_cirru_parse_list(self, io));
    }
    if self.uses_cirru_list_parse {
      code_sec.function(&build_fn_cirru_node_to_val(self, io));
      code_sec.function(&build_fn_cirru_parse_list_entry(self, env)?);
    }
    if self.uses_cirru_quote_parse {
      code_sec.function(&build_fn_cirru_node_to_quote(self, io));
      code_sec.function(&build_fn_cirru_parse_quote_entry(self, env)?);
    }
    if self.uses_cirru_quote_to_list {
      code_sec.function(&build_fn_cirru_quote_to_val(self, io));
    }
    if self.uses_turn_tag {
      code_sec.function(&build_fn_turn_tag(env));
    }
    if self.uses_tag_compare {
      code_sec.function(&build_fn_tag_compare(env));
    }

    if self.uses_cirru_emit {
      code_sec.function(&build_fn_cirru_push_leaf(self));
      code_sec.function(&build_fn_cirru_push_inline(self));
      code_sec.function(&build_fn_cirru_one_liner(self));
      code_sec.function(&build_fn_cirru_node_kind());
      code_sec.function(&build_fn_cirru_write_tree(self));
      code_sec.function(&build_fn_cirru_format_entry(self, io));
      code_sec.function(&build_fn_cirru_one_liner_entry(self, io));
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
