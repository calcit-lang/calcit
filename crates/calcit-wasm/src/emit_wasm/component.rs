use std::collections::{BTreeMap, BTreeSet};

use super::*;
use wasm_encoder::BlockType;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct ComponentListCodec {
  pub lift_index: u32,
  pub lower_index: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct ComponentVariantCodec {
  pub lift_index: u32,
  pub lower_index: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct ComponentStructCodec {
  pub lift_index: u32,
  pub lower_index: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct ComponentTupleCodec {
  pub lift_index: u32,
  pub lower_index: u32,
}

pub(super) struct ComponentValueCodecs<'a> {
  pub str_new_index: u32,
  pub buffer_new_index: u32,
  pub arena_alloc_index: u32,
  pub cabi_realloc_index: u32,
  pub enum_load_payload_index: u32,
  pub option_from_niche_ptr_index: u32,
  pub option_to_niche_ptr_index: u32,
  pub box_scalar_by_tag_index: Option<u32>,
  pub boxed_extract_scalar_by_tag_index: Option<u32>,
  pub enum_layouts: &'a EnumLayouts,
  pub list_codecs: &'a BTreeMap<ComponentAbiType, ComponentListCodec>,
  pub struct_codecs: &'a BTreeMap<ComponentAbiType, ComponentStructCodec>,
  pub tuple_codecs: &'a BTreeMap<ComponentAbiType, ComponentTupleCodec>,
  pub variant_codecs: &'a BTreeMap<ComponentAbiType, ComponentVariantCodec>,
}

#[derive(Clone, Copy)]
pub(super) struct ComponentMemoryLayout {
  pub size: i32,
  pub alignment: i32,
}

pub(super) fn component_memory_layout(value_type: &ComponentAbiType) -> ComponentMemoryLayout {
  match value_type {
    ComponentAbiType::Unit => ComponentMemoryLayout { size: 0, alignment: 1 },
    ComponentAbiType::Bool => ComponentMemoryLayout { size: 1, alignment: 1 },
    ComponentAbiType::Char => ComponentMemoryLayout { size: 4, alignment: 4 },
    ComponentAbiType::Number => ComponentMemoryLayout { size: 8, alignment: 8 },
    ComponentAbiType::Numeric(kind) => match kind {
      CalcitNumericRefinement::Int8 | CalcitNumericRefinement::UInt8 => ComponentMemoryLayout { size: 1, alignment: 1 },
      CalcitNumericRefinement::Int16 | CalcitNumericRefinement::UInt16 => ComponentMemoryLayout { size: 2, alignment: 2 },
      CalcitNumericRefinement::Int32
      | CalcitNumericRefinement::UInt32
      | CalcitNumericRefinement::Float32
      | CalcitNumericRefinement::Char => ComponentMemoryLayout { size: 4, alignment: 4 },
      CalcitNumericRefinement::Int64 | CalcitNumericRefinement::UInt64 | CalcitNumericRefinement::Float64 => {
        ComponentMemoryLayout { size: 8, alignment: 8 }
      }
    },
    ComponentAbiType::Buffer | ComponentAbiType::String | ComponentAbiType::List(_) => ComponentMemoryLayout { size: 8, alignment: 4 },
    ComponentAbiType::Tuple(items) => component_fields_layout(items.iter()).0,
    ComponentAbiType::Option(item) => component_variant_layout(&ComponentAbiType::Unit, item),
    ComponentAbiType::Result(ok, error) => component_variant_layout(ok, error),
    ComponentAbiType::Struct(record) => component_struct_layout(record).0,
    ComponentAbiType::Enum(enum_type) => component_enum_layout(enum_type).0,
  }
}

pub(super) fn component_type_owns_memory(value_type: &ComponentAbiType) -> bool {
  match value_type {
    ComponentAbiType::Buffer | ComponentAbiType::String | ComponentAbiType::List(_) => true,
    ComponentAbiType::Tuple(items) => items.iter().any(component_type_owns_memory),
    ComponentAbiType::Option(item) => component_type_owns_memory(item),
    ComponentAbiType::Result(ok, error) => component_type_owns_memory(ok) || component_type_owns_memory(error),
    ComponentAbiType::Struct(record) => record.fields.iter().any(|field| component_type_owns_memory(&field.value_type)),
    ComponentAbiType::Enum(enum_type) => enum_type
      .variants
      .iter()
      .any(|variant| variant.payload.iter().any(component_type_owns_memory)),
    ComponentAbiType::Unit
    | ComponentAbiType::Bool
    | ComponentAbiType::Char
    | ComponentAbiType::Number
    | ComponentAbiType::Numeric(_) => false,
  }
}

fn collect_component_owned_type(
  value_type: &ComponentAbiType,
  seen: &mut BTreeSet<ComponentAbiType>,
  ordered: &mut Vec<ComponentAbiType>,
) {
  match value_type {
    ComponentAbiType::List(item) | ComponentAbiType::Option(item) => collect_component_owned_type(item, seen, ordered),
    ComponentAbiType::Tuple(items) => {
      for item in items {
        collect_component_owned_type(item, seen, ordered);
      }
    }
    ComponentAbiType::Result(ok, error) => {
      collect_component_owned_type(ok, seen, ordered);
      collect_component_owned_type(error, seen, ordered);
    }
    ComponentAbiType::Struct(record) => {
      for field in &record.fields {
        collect_component_owned_type(&field.value_type, seen, ordered);
      }
    }
    ComponentAbiType::Enum(enum_type) => {
      for variant in &enum_type.variants {
        for payload_type in &variant.payload {
          collect_component_owned_type(payload_type, seen, ordered);
        }
      }
    }
    _ => {}
  }
  if component_type_owns_memory(value_type) && seen.insert(value_type.clone()) {
    ordered.push(value_type.clone());
  }
}

pub(super) fn collect_component_owned_types(
  adapters: &[ComponentExportAdapter],
  import_adapters: &[ComponentImportAdapter],
) -> Vec<ComponentAbiType> {
  let mut seen = BTreeSet::new();
  let mut ordered = Vec::new();
  for adapter in adapters {
    for parameter in &adapter.parameters {
      collect_component_owned_type(parameter, &mut seen, &mut ordered);
    }
    collect_component_owned_type(&adapter.result, &mut seen, &mut ordered);
  }
  for adapter in import_adapters {
    for parameter in &adapter.parameters {
      collect_component_owned_type(parameter, &mut seen, &mut ordered);
    }
    collect_component_owned_type(&adapter.result, &mut seen, &mut ordered);
  }
  ordered
}

fn component_struct_layout(record: &ComponentStructType) -> (ComponentMemoryLayout, Vec<i32>) {
  component_fields_layout(record.fields.iter().map(|field| &field.value_type))
}

pub(super) fn component_fields_layout<'a>(fields: impl Iterator<Item = &'a ComponentAbiType>) -> (ComponentMemoryLayout, Vec<i32>) {
  let mut size = 0;
  let mut alignment = 1;
  let mut offsets = Vec::new();
  for field_type in fields {
    let field = component_memory_layout(field_type);
    size = align_to(size, field.alignment);
    offsets.push(size);
    size += field.size;
    alignment = alignment.max(field.alignment);
  }
  (
    ComponentMemoryLayout {
      size: align_to(size, alignment),
      alignment,
    },
    offsets,
  )
}

fn component_enum_discriminant_size(variant_count: usize) -> i32 {
  if variant_count <= 256 {
    1
  } else if variant_count <= 65_536 {
    2
  } else {
    4
  }
}

fn component_enum_layout(enum_type: &ComponentEnumType) -> (ComponentMemoryLayout, i32, Vec<(ComponentMemoryLayout, Vec<i32>)>) {
  let payloads = enum_type
    .variants
    .iter()
    .map(|variant| component_fields_layout(variant.payload.iter()))
    .collect::<Vec<_>>();
  let discriminant_size = component_enum_discriminant_size(enum_type.variants.len());
  let payload_alignment = payloads.iter().map(|(layout, _)| layout.alignment).max().unwrap_or(1);
  let alignment = discriminant_size.max(payload_alignment);
  let payload_offset = align_to(discriminant_size, payload_alignment);
  let payload_size = payloads.iter().map(|(layout, _)| layout.size).max().unwrap_or(0);
  (
    ComponentMemoryLayout {
      size: align_to(payload_offset + payload_size, alignment),
      alignment,
    },
    payload_offset,
    payloads,
  )
}

fn push_zero(instructions: &mut Vec<Instruction<'static>>, value_type: ValType) {
  instructions.push(match value_type {
    ValType::I32 => Instruction::I32Const(0),
    ValType::I64 => Instruction::I64Const(0),
    ValType::F32 => Instruction::F32Const(wasm_encoder::Ieee32::from(0.0)),
    ValType::F64 => f64_const(0.0),
    other => panic!("unsupported Component flat zero: {other:?}"),
  });
}

fn push_flat_conversion(instructions: &mut Vec<Instruction<'static>>, from: ValType, to: ValType) {
  match (from, to) {
    (from, to) if from == to => {}
    (ValType::I32, ValType::I64) => instructions.push(Instruction::I64ExtendI32U),
    (ValType::I32, ValType::F32) => instructions.push(Instruction::F32ReinterpretI32),
    (ValType::F32, ValType::I32) => instructions.push(Instruction::I32ReinterpretF32),
    (ValType::F32, ValType::I64) => instructions.extend([Instruction::I32ReinterpretF32, Instruction::I64ExtendI32U]),
    (ValType::F64, ValType::I64) => instructions.push(Instruction::I64ReinterpretF64),
    (ValType::I64, ValType::I32) => instructions.push(Instruction::I32WrapI64),
    (ValType::I64, ValType::F32) => instructions.extend([Instruction::I32WrapI64, Instruction::F32ReinterpretI32]),
    (ValType::I64, ValType::F64) => instructions.push(Instruction::F64ReinterpretI64),
    (from, to) => panic!("unsupported Component flat conversion: {from:?} to {to:?}"),
  }
}

fn component_payload_flat_types(value_type: &ComponentAbiType) -> Vec<ValType> {
  component_flat_types(value_type)
}

fn push_validate_numeric_flat(
  instructions: &mut Vec<Instruction<'static>>,
  kind: CalcitNumericRefinement,
  source_local: u32,
  source_type: ValType,
) {
  let actual_type = component_numeric_flat_type(kind);
  let push_value = |instructions: &mut Vec<Instruction<'static>>| {
    instructions.push(Instruction::LocalGet(source_local));
    push_flat_conversion(instructions, source_type, actual_type);
  };
  match kind {
    CalcitNumericRefinement::Int8 | CalcitNumericRefinement::Int16 => {
      let (min, max) = if kind == CalcitNumericRefinement::Int8 {
        (-128, 127)
      } else {
        (-32_768, 32_767)
      };
      push_value(instructions);
      instructions.extend([Instruction::I32Const(min), Instruction::I32LtS]);
      component_trap_if(instructions);
      push_value(instructions);
      instructions.extend([Instruction::I32Const(max), Instruction::I32GtS]);
      component_trap_if(instructions);
    }
    CalcitNumericRefinement::UInt8 | CalcitNumericRefinement::UInt16 => {
      let max = if kind == CalcitNumericRefinement::UInt8 { 255 } else { 65_535 };
      push_value(instructions);
      instructions.extend([Instruction::I32Const(max), Instruction::I32GtU]);
      component_trap_if(instructions);
    }
    CalcitNumericRefinement::Int64 => {
      push_value(instructions);
      instructions.extend([Instruction::I64Const(-9_007_199_254_740_991), Instruction::I64LtS]);
      component_trap_if(instructions);
      push_value(instructions);
      instructions.extend([Instruction::I64Const(9_007_199_254_740_991), Instruction::I64GtS]);
      component_trap_if(instructions);
    }
    CalcitNumericRefinement::UInt64 => {
      push_value(instructions);
      instructions.extend([Instruction::I64Const(9_007_199_254_740_991), Instruction::I64GtU]);
      component_trap_if(instructions);
    }
    CalcitNumericRefinement::Int32
    | CalcitNumericRefinement::UInt32
    | CalcitNumericRefinement::Float32
    | CalcitNumericRefinement::Float64 => {}
    CalcitNumericRefinement::Char => push_validate_char_flat(instructions, source_local, source_type),
  }
}

fn push_validate_char_flat(instructions: &mut Vec<Instruction<'static>>, source_local: u32, source_type: ValType) {
  let push_value = |instructions: &mut Vec<Instruction<'static>>| {
    instructions.push(Instruction::LocalGet(source_local));
    push_flat_conversion(instructions, source_type, ValType::I32);
  };
  push_value(instructions);
  instructions.extend([Instruction::I32Const(0x10_FFFF), Instruction::I32GtU]);
  component_trap_if(instructions);
  push_value(instructions);
  instructions.extend([
    Instruction::I32Const(-0x800), // 0xFFFF_F800u32 as i32
    Instruction::I32And,
    Instruction::I32Const(0xD800),
    Instruction::I32Eq,
  ]);
  component_trap_if(instructions);
}

fn push_store_flat_payload(
  instructions: &mut Vec<Instruction<'static>>,
  payload_type: &ComponentAbiType,
  source_types: &[ValType],
  flat_start: u32,
  dst_local: u32,
  dst_offset: i32,
) {
  let actual_types = component_payload_flat_types(payload_type);
  match payload_type {
    ComponentAbiType::Unit => {}
    ComponentAbiType::Bool => {
      instructions.extend([Instruction::LocalGet(dst_local), Instruction::LocalGet(flat_start)]);
      push_flat_conversion(instructions, source_types[0], actual_types[0]);
      instructions.push(Instruction::I32Store8(mem_arg_byte(dst_offset as u64)));
    }
    ComponentAbiType::Char => {
      push_validate_char_flat(instructions, flat_start, source_types[0]);
      instructions.extend([Instruction::LocalGet(dst_local), Instruction::LocalGet(flat_start)]);
      push_flat_conversion(instructions, source_types[0], actual_types[0]);
      instructions.push(Instruction::I32Store(mem_arg_i32(dst_offset as u64)));
    }
    ComponentAbiType::Number => {
      instructions.extend([Instruction::LocalGet(dst_local), Instruction::LocalGet(flat_start)]);
      push_flat_conversion(instructions, source_types[0], actual_types[0]);
      instructions.push(Instruction::F64Store(mem_arg_f64(dst_offset as u64)));
    }
    ComponentAbiType::Numeric(kind) => {
      push_validate_numeric_flat(instructions, *kind, flat_start, source_types[0]);
      instructions.extend([Instruction::LocalGet(dst_local), Instruction::LocalGet(flat_start)]);
      push_flat_conversion(instructions, source_types[0], actual_types[0]);
      instructions.push(match kind {
        CalcitNumericRefinement::Int8 | CalcitNumericRefinement::UInt8 => Instruction::I32Store8(mem_arg_byte(dst_offset as u64)),
        CalcitNumericRefinement::Int16 | CalcitNumericRefinement::UInt16 => Instruction::I32Store16(mem_arg_i16(dst_offset as u64)),
        CalcitNumericRefinement::Int32 | CalcitNumericRefinement::UInt32 | CalcitNumericRefinement::Char => {
          Instruction::I32Store(mem_arg_i32(dst_offset as u64))
        }
        CalcitNumericRefinement::Int64 | CalcitNumericRefinement::UInt64 => Instruction::I64Store(mem_arg_i64(dst_offset as u64)),
        CalcitNumericRefinement::Float32 => Instruction::F32Store(mem_arg_f32(dst_offset as u64)),
        CalcitNumericRefinement::Float64 => Instruction::F64Store(mem_arg_f64(dst_offset as u64)),
      });
    }
    ComponentAbiType::Buffer | ComponentAbiType::List(_) | ComponentAbiType::String => {
      for index in 0..2 {
        instructions.extend([Instruction::LocalGet(dst_local), Instruction::LocalGet(flat_start + index)]);
        push_flat_conversion(instructions, source_types[index as usize], actual_types[index as usize]);
        instructions.push(Instruction::I32Store(mem_arg_i32((dst_offset + index as i32 * 4) as u64)));
      }
    }
    ComponentAbiType::Option(_) | ComponentAbiType::Result(_, _) => {
      push_store_variant_flat_from(instructions, payload_type, source_types, flat_start, dst_local, dst_offset);
    }
    ComponentAbiType::Enum(enum_type) => {
      push_store_enum_flat_from(instructions, enum_type, source_types, flat_start, dst_local, dst_offset);
    }
    ComponentAbiType::Struct(record) => {
      let (_, offsets) = component_struct_layout(record);
      let mut field_start = flat_start;
      let mut source_offset = 0;
      for (field, field_offset) in record.fields.iter().zip(offsets) {
        let field_type = &field.value_type;
        let field_width = component_flat_types(field_type).len();
        push_store_flat_payload(
          instructions,
          field_type,
          &source_types[source_offset..source_offset + field_width],
          field_start,
          dst_local,
          dst_offset + field_offset,
        );
        field_start += field_width as u32;
        source_offset += field_width;
      }
    }
    ComponentAbiType::Tuple(items) => {
      let (_, offsets) = component_fields_layout(items.iter());
      let mut elem_start = flat_start;
      let mut source_offset = 0;
      for (item_type, item_offset) in items.iter().zip(offsets) {
        let item_width = component_flat_types(item_type).len();
        push_store_flat_payload(
          instructions,
          item_type,
          &source_types[source_offset..source_offset + item_width],
          elem_start,
          dst_local,
          dst_offset + item_offset,
        );
        elem_start += item_width as u32;
        source_offset += item_width;
      }
    }
  }
}

fn push_store_variant_flat_from(
  instructions: &mut Vec<Instruction<'static>>,
  variant_type: &ComponentAbiType,
  source_types: &[ValType],
  flat_start: u32,
  dst_local: u32,
  base_offset: i32,
) {
  let (left, right) = match variant_type {
    ComponentAbiType::Option(item) => (&ComponentAbiType::Unit, item.as_ref()),
    ComponentAbiType::Result(ok, error) => (ok.as_ref(), error.as_ref()),
    _ => unreachable!("flat variant store requires Option or Result"),
  };
  let payload_offset = component_variant_payload_offset(variant_type);
  instructions.push(Instruction::LocalGet(flat_start));
  push_flat_conversion(instructions, source_types[0], ValType::I32);
  instructions.extend([
    Instruction::I32Const(1),
    Instruction::I32GtU,
    Instruction::If(BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
  ]);
  instructions.extend([Instruction::LocalGet(dst_local), Instruction::LocalGet(flat_start)]);
  push_flat_conversion(instructions, source_types[0], ValType::I32);
  instructions.extend([
    Instruction::I32Store8(mem_arg_byte(base_offset as u64)),
    Instruction::LocalGet(flat_start),
  ]);
  push_flat_conversion(instructions, source_types[0], ValType::I32);
  instructions.push(Instruction::If(BlockType::Empty));
  push_store_flat_payload(
    instructions,
    right,
    &source_types[1..],
    flat_start + 1,
    dst_local,
    base_offset + payload_offset,
  );
  instructions.push(Instruction::Else);
  push_store_flat_payload(
    instructions,
    left,
    &source_types[1..],
    flat_start + 1,
    dst_local,
    base_offset + payload_offset,
  );
  instructions.push(Instruction::End);
}

fn push_store_enum_discriminant(
  instructions: &mut Vec<Instruction<'static>>,
  discriminant_size: i32,
  dst_local: u32,
  base_offset: i32,
  discriminant_local: u32,
  discriminant_type: ValType,
) {
  instructions.extend([Instruction::LocalGet(dst_local), Instruction::LocalGet(discriminant_local)]);
  push_flat_conversion(instructions, discriminant_type, ValType::I32);
  instructions.push(match discriminant_size {
    1 => Instruction::I32Store8(mem_arg_byte(base_offset as u64)),
    2 => Instruction::I32Store16(mem_arg_byte(base_offset as u64)),
    4 => Instruction::I32Store(mem_arg_i32(base_offset as u64)),
    _ => unreachable!("Component Enum discriminant size must be 1, 2, or 4"),
  });
}

fn push_load_enum_discriminant(instructions: &mut Vec<Instruction<'static>>, discriminant_size: i32, src_local: u32, base_offset: i32) {
  instructions.push(Instruction::LocalGet(src_local));
  instructions.push(match discriminant_size {
    1 => Instruction::I32Load8U(mem_arg_byte(base_offset as u64)),
    2 => Instruction::I32Load16U(mem_arg_byte(base_offset as u64)),
    4 => Instruction::I32Load(mem_arg_i32(base_offset as u64)),
    _ => unreachable!("Component Enum discriminant size must be 1, 2, or 4"),
  });
}

fn push_store_enum_flat_from(
  instructions: &mut Vec<Instruction<'static>>,
  enum_type: &ComponentEnumType,
  source_types: &[ValType],
  flat_start: u32,
  dst_local: u32,
  base_offset: i32,
) {
  let (_, payload_offset, payload_layouts) = component_enum_layout(enum_type);
  let discriminant_size = component_enum_discriminant_size(enum_type.variants.len());
  instructions.push(Instruction::LocalGet(flat_start));
  push_flat_conversion(instructions, source_types[0], ValType::I32);
  instructions.extend([
    Instruction::I32Const(enum_type.variants.len() as i32),
    Instruction::I32GeU,
    Instruction::If(BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
  ]);
  push_store_enum_discriminant(instructions, discriminant_size, dst_local, base_offset, flat_start, source_types[0]);
  for (variant_index, (variant, (_, offsets))) in enum_type.variants.iter().zip(payload_layouts).enumerate() {
    instructions.push(Instruction::LocalGet(flat_start));
    push_flat_conversion(instructions, source_types[0], ValType::I32);
    instructions.extend([
      Instruction::I32Const(variant_index as i32),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
    ]);
    let mut slot = 0;
    for (payload_type, field_offset) in variant.payload.iter().zip(offsets) {
      let width = component_flat_types(payload_type).len();
      push_store_flat_payload(
        instructions,
        payload_type,
        &source_types[1 + slot..1 + slot + width],
        flat_start + 1 + slot as u32,
        dst_local,
        base_offset + payload_offset + field_offset,
      );
      slot += width;
    }
    instructions.push(Instruction::End);
  }
}

pub(super) fn push_store_value_flat(
  instructions: &mut Vec<Instruction<'static>>,
  value_type: &ComponentAbiType,
  flat_start: u32,
  dst_local: u32,
  base_offset: i32,
) {
  push_store_flat_payload(
    instructions,
    value_type,
    &component_flat_types(value_type),
    flat_start,
    dst_local,
    base_offset,
  );
}

fn push_load_value_flat_slot(
  instructions: &mut Vec<Instruction<'static>>,
  value_type: &ComponentAbiType,
  slot: usize,
  desired_type: ValType,
  src_local: u32,
  src_offset: i32,
) {
  let actual_types = component_payload_flat_types(value_type);
  let Some(actual_type) = actual_types.get(slot).copied() else {
    push_zero(instructions, desired_type);
    return;
  };
  match value_type {
    ComponentAbiType::Bool => instructions.extend([
      Instruction::LocalGet(src_local),
      Instruction::I32Load8U(mem_arg_byte(src_offset as u64)),
    ]),
    ComponentAbiType::Char => instructions.extend([
      Instruction::LocalGet(src_local),
      Instruction::I32Load(mem_arg_i32(src_offset as u64)),
    ]),
    ComponentAbiType::Number => instructions.extend([
      Instruction::LocalGet(src_local),
      Instruction::F64Load(mem_arg_f64(src_offset as u64)),
    ]),
    ComponentAbiType::Numeric(kind) => {
      instructions.push(Instruction::LocalGet(src_local));
      instructions.push(match kind {
        CalcitNumericRefinement::Int8 => Instruction::I32Load8S(mem_arg_byte(src_offset as u64)),
        CalcitNumericRefinement::UInt8 => Instruction::I32Load8U(mem_arg_byte(src_offset as u64)),
        CalcitNumericRefinement::Int16 => Instruction::I32Load16S(mem_arg_i16(src_offset as u64)),
        CalcitNumericRefinement::UInt16 => Instruction::I32Load16U(mem_arg_i16(src_offset as u64)),
        CalcitNumericRefinement::Int32 | CalcitNumericRefinement::UInt32 | CalcitNumericRefinement::Char => {
          Instruction::I32Load(mem_arg_i32(src_offset as u64))
        }
        CalcitNumericRefinement::Int64 | CalcitNumericRefinement::UInt64 => Instruction::I64Load(mem_arg_i64(src_offset as u64)),
        CalcitNumericRefinement::Float32 => Instruction::F32Load(mem_arg_f32(src_offset as u64)),
        CalcitNumericRefinement::Float64 => Instruction::F64Load(mem_arg_f64(src_offset as u64)),
      });
    }
    ComponentAbiType::Buffer | ComponentAbiType::List(_) | ComponentAbiType::String => instructions.extend([
      Instruction::LocalGet(src_local),
      Instruction::I32Load(mem_arg_i32((src_offset + slot as i32 * 4) as u64)),
    ]),
    ComponentAbiType::Unit => unreachable!(),
    ComponentAbiType::Option(_) | ComponentAbiType::Result(_, _) => {
      push_load_variant_flat_slot(instructions, value_type, slot, actual_type, src_local, src_offset)
    }
    ComponentAbiType::Enum(enum_type) => push_load_enum_flat_slot(instructions, enum_type, slot, actual_type, src_local, src_offset),
    ComponentAbiType::Struct(record) => {
      let (_, offsets) = component_struct_layout(record);
      let mut remaining = slot;
      for (field, field_offset) in record.fields.iter().zip(offsets) {
        let field_type = &field.value_type;
        let width = component_flat_types(field_type).len();
        if remaining < width {
          push_load_value_flat_slot(
            instructions,
            field_type,
            remaining,
            actual_type,
            src_local,
            src_offset + field_offset,
          );
          break;
        }
        remaining -= width;
      }
    }
    ComponentAbiType::Tuple(items) => {
      let (_, offsets) = component_fields_layout(items.iter());
      let mut remaining = slot;
      for (item_type, item_offset) in items.iter().zip(offsets) {
        let width = component_flat_types(item_type).len();
        if remaining < width {
          push_load_value_flat_slot(instructions, item_type, remaining, actual_type, src_local, src_offset + item_offset);
          break;
        }
        remaining -= width;
      }
    }
  }
  push_flat_conversion(instructions, actual_type, desired_type);
}

fn push_load_variant_flat_slot(
  instructions: &mut Vec<Instruction<'static>>,
  variant_type: &ComponentAbiType,
  slot: usize,
  desired_type: ValType,
  src_local: u32,
  base_offset: i32,
) {
  let (left, right) = match variant_type {
    ComponentAbiType::Option(item) => (&ComponentAbiType::Unit, item.as_ref()),
    ComponentAbiType::Result(ok, error) => (ok.as_ref(), error.as_ref()),
    _ => unreachable!("flat variant load requires Option or Result"),
  };
  let joined = component_join_flat_types(&component_flat_types(left), &component_flat_types(right));
  if slot == 0 {
    instructions.extend([
      Instruction::LocalGet(src_local),
      Instruction::I32Load8U(mem_arg_byte(base_offset as u64)),
    ]);
    push_flat_conversion(instructions, ValType::I32, desired_type);
    return;
  }
  let Some(joined_type) = joined.get(slot - 1).copied() else {
    push_zero(instructions, desired_type);
    return;
  };
  let payload_offset = component_variant_payload_offset(variant_type);
  instructions.extend([
    Instruction::LocalGet(src_local),
    Instruction::I32Load8U(mem_arg_byte(base_offset as u64)),
    Instruction::If(BlockType::Result(joined_type)),
  ]);
  push_load_value_flat_slot(instructions, right, slot - 1, joined_type, src_local, base_offset + payload_offset);
  instructions.push(Instruction::Else);
  push_load_value_flat_slot(instructions, left, slot - 1, joined_type, src_local, base_offset + payload_offset);
  instructions.push(Instruction::End);
  push_flat_conversion(instructions, joined_type, desired_type);
}

fn push_load_enum_case_payload(
  instructions: &mut Vec<Instruction<'static>>,
  variant: &ComponentEnumVariant,
  offsets: &[i32],
  slot: usize,
  desired_type: ValType,
  src_local: u32,
  payload_offset: i32,
) {
  let mut remaining = slot;
  for (payload_type, field_offset) in variant.payload.iter().zip(offsets) {
    let width = component_flat_types(payload_type).len();
    if remaining < width {
      push_load_value_flat_slot(
        instructions,
        payload_type,
        remaining,
        desired_type,
        src_local,
        payload_offset + field_offset,
      );
      return;
    }
    remaining -= width;
  }
  push_zero(instructions, desired_type);
}

struct EnumFlatLoadContext<'a> {
  enum_type: &'a ComponentEnumType,
  payload_layouts: &'a [(ComponentMemoryLayout, Vec<i32>)],
  src_local: u32,
  base_offset: i32,
  payload_offset: i32,
}

fn push_load_enum_case(
  instructions: &mut Vec<Instruction<'static>>,
  context: &EnumFlatLoadContext<'_>,
  case_index: usize,
  slot: usize,
  desired_type: ValType,
) {
  let discriminant_size = component_enum_discriminant_size(context.enum_type.variants.len());
  push_load_enum_discriminant(instructions, discriminant_size, context.src_local, context.base_offset);
  instructions.extend([Instruction::I32Const(case_index as i32), Instruction::I32Eq]);
  if case_index + 1 == context.enum_type.variants.len() {
    instructions.extend([
      Instruction::If(BlockType::Empty),
      Instruction::Else,
      Instruction::Unreachable,
      Instruction::End,
    ]);
    push_load_enum_case_payload(
      instructions,
      &context.enum_type.variants[case_index],
      &context.payload_layouts[case_index].1,
      slot,
      desired_type,
      context.src_local,
      context.base_offset + context.payload_offset,
    );
    return;
  }
  instructions.push(Instruction::If(BlockType::Result(desired_type)));
  push_load_enum_case_payload(
    instructions,
    &context.enum_type.variants[case_index],
    &context.payload_layouts[case_index].1,
    slot,
    desired_type,
    context.src_local,
    context.base_offset + context.payload_offset,
  );
  instructions.push(Instruction::Else);
  push_load_enum_case(instructions, context, case_index + 1, slot, desired_type);
  instructions.push(Instruction::End);
}

fn push_load_enum_flat_slot(
  instructions: &mut Vec<Instruction<'static>>,
  enum_type: &ComponentEnumType,
  slot: usize,
  desired_type: ValType,
  src_local: u32,
  base_offset: i32,
) {
  let (_, payload_offset, payload_layouts) = component_enum_layout(enum_type);
  let discriminant_size = component_enum_discriminant_size(enum_type.variants.len());
  if slot == 0 {
    push_load_enum_discriminant(instructions, discriminant_size, src_local, base_offset);
    push_flat_conversion(instructions, ValType::I32, desired_type);
    return;
  }
  let context = EnumFlatLoadContext {
    enum_type,
    src_local,
    base_offset,
    payload_offset,
    payload_layouts: &payload_layouts,
  };
  push_load_enum_case(instructions, &context, 0, slot - 1, desired_type);
}

pub(super) fn push_load_value_flat(instructions: &mut Vec<Instruction<'static>>, value_type: &ComponentAbiType, src_local: u32) {
  for (slot, flat_type) in component_flat_types(value_type).into_iter().enumerate() {
    push_load_value_flat_slot(instructions, value_type, slot, flat_type, src_local, 0);
  }
}

fn align_to(value: i32, alignment: i32) -> i32 {
  (value + alignment - 1) / alignment * alignment
}

fn component_variant_layout(left: &ComponentAbiType, right: &ComponentAbiType) -> ComponentMemoryLayout {
  let left = component_memory_layout(left);
  let right = component_memory_layout(right);
  let alignment = left.alignment.max(right.alignment);
  let payload_offset = align_to(1, alignment);
  ComponentMemoryLayout {
    size: align_to(payload_offset + left.size.max(right.size), alignment),
    alignment,
  }
}

fn component_variant_payload_offset(value_type: &ComponentAbiType) -> i32 {
  match value_type {
    ComponentAbiType::Option(item) => component_memory_layout(item).alignment,
    ComponentAbiType::Result(ok, error) => component_memory_layout(ok).alignment.max(component_memory_layout(error).alignment),
    _ => unreachable!("payload offset requires a Component variant type"),
  }
}

fn collect_compound_type(value_type: &ComponentAbiType, seen: &mut BTreeSet<ComponentAbiType>, ordered: &mut Vec<ComponentAbiType>) {
  match value_type {
    ComponentAbiType::List(item) | ComponentAbiType::Option(item) => collect_compound_type(item, seen, ordered),
    ComponentAbiType::Tuple(items) => {
      for item in items {
        collect_compound_type(item, seen, ordered);
      }
    }
    ComponentAbiType::Result(ok, error) => {
      collect_compound_type(ok, seen, ordered);
      collect_compound_type(error, seen, ordered);
    }
    ComponentAbiType::Struct(record) => {
      for field in &record.fields {
        collect_compound_type(&field.value_type, seen, ordered);
      }
    }
    ComponentAbiType::Enum(enum_type) => {
      for variant in &enum_type.variants {
        for payload_type in &variant.payload {
          collect_compound_type(payload_type, seen, ordered);
        }
      }
    }
    _ => return,
  }
  if seen.insert(value_type.clone()) {
    ordered.push(value_type.clone());
  }
}

pub(super) fn collect_component_compound_types(
  program_data: &program::CompiledProgram,
  fn_defs: &[(String, String, CalcitFnArgs, Vec<Calcit>)],
  import_adapters: &[ComponentImportAdapter],
) -> Result<Vec<ComponentAbiType>, String> {
  let mut seen = BTreeSet::new();
  let mut ordered = Vec::new();
  for adapter in import_adapters {
    for parameter in &adapter.parameters {
      collect_compound_type(parameter, &mut seen, &mut ordered);
    }
    collect_compound_type(&adapter.result, &mut seen, &mut ordered);
  }
  for (namespace, name, args, _) in fn_defs {
    let Some(compiled) = program_data.get(namespace.as_str()).and_then(|file| file.defs.get(name.as_str())) else {
      continue;
    };
    if !is_wasm_export_def(&compiled.preprocessed_code) {
      continue;
    }
    let definition = format!("{namespace}/{name}");
    let (parameters, result, _) = component_function_schema(compiled, &definition, fn_param_names(args).len(), program_data, true)?;
    for parameter in &parameters {
      collect_compound_type(parameter, &mut seen, &mut ordered);
    }
    collect_compound_type(&result, &mut seen, &mut ordered);
  }
  Ok(ordered)
}

fn push_component_owned_child_drop(
  instructions: &mut Vec<Instruction<'static>>,
  value_type: &ComponentAbiType,
  base_ptr: u32,
  offset: i32,
  drop_indices: &BTreeMap<ComponentAbiType, u32>,
) {
  let Some(drop_index) = drop_indices.get(value_type) else {
    return;
  };
  instructions.push(Instruction::LocalGet(base_ptr));
  if offset != 0 {
    instructions.extend([Instruction::I32Const(offset), Instruction::I32Add]);
  }
  instructions.push(Instruction::Call(*drop_index));
}

pub(super) fn build_component_drop_fn(
  value_type: &ComponentAbiType,
  cabi_free_index: u32,
  drop_indices: &BTreeMap<ComponentAbiType, u32>,
) -> CompiledFn {
  let data_ptr = 1;
  let len = 2;
  let index = 3;
  let mut instructions = Vec::new();
  match value_type {
    ComponentAbiType::Buffer | ComponentAbiType::String => {
      instructions.extend([
        Instruction::LocalGet(0),
        Instruction::I32Load(mem_arg_i32(0)),
        Instruction::LocalSet(data_ptr),
        Instruction::LocalGet(0),
        Instruction::I32Load(mem_arg_i32(4)),
        Instruction::LocalTee(len),
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(data_ptr),
        Instruction::LocalGet(len),
        Instruction::Call(cabi_free_index),
        Instruction::End,
      ]);
    }
    ComponentAbiType::List(item) => {
      let item_layout = component_memory_layout(item);
      instructions.extend([
        Instruction::LocalGet(0),
        Instruction::I32Load(mem_arg_i32(0)),
        Instruction::LocalSet(data_ptr),
        Instruction::LocalGet(0),
        Instruction::I32Load(mem_arg_i32(4)),
        Instruction::LocalSet(len),
      ]);
      if let Some(item_drop) = drop_indices.get(item.as_ref()) {
        instructions.extend([
          Instruction::I32Const(0),
          Instruction::LocalSet(index),
          Instruction::Block(BlockType::Empty),
          Instruction::Loop(BlockType::Empty),
          Instruction::LocalGet(index),
          Instruction::LocalGet(len),
          Instruction::I32GeU,
          Instruction::BrIf(1),
          Instruction::LocalGet(data_ptr),
          Instruction::LocalGet(index),
          Instruction::I32Const(item_layout.size),
          Instruction::I32Mul,
          Instruction::I32Add,
          Instruction::Call(*item_drop),
          Instruction::LocalGet(index),
          Instruction::I32Const(1),
          Instruction::I32Add,
          Instruction::LocalSet(index),
          Instruction::Br(0),
          Instruction::End,
          Instruction::End,
        ]);
      }
      if item_layout.size > 0 {
        instructions.extend([
          Instruction::LocalGet(len),
          Instruction::If(BlockType::Empty),
          Instruction::LocalGet(data_ptr),
          Instruction::LocalGet(len),
          Instruction::I32Const(item_layout.size),
          Instruction::I32Mul,
          Instruction::Call(cabi_free_index),
          Instruction::End,
        ]);
      }
    }
    ComponentAbiType::Option(item) => {
      let payload_offset = component_variant_payload_offset(value_type);
      instructions.extend([
        Instruction::LocalGet(0),
        Instruction::I32Load8U(mem_arg_byte(0)),
        Instruction::I32Const(1),
        Instruction::I32GtU,
        Instruction::If(BlockType::Empty),
        Instruction::Unreachable,
        Instruction::End,
        Instruction::LocalGet(0),
        Instruction::I32Load8U(mem_arg_byte(0)),
        Instruction::If(BlockType::Empty),
      ]);
      push_component_owned_child_drop(&mut instructions, item, 0, payload_offset, drop_indices);
      instructions.push(Instruction::End);
    }
    ComponentAbiType::Result(ok, error) => {
      let payload_offset = component_variant_payload_offset(value_type);
      instructions.extend([
        Instruction::LocalGet(0),
        Instruction::I32Load8U(mem_arg_byte(0)),
        Instruction::LocalTee(index),
        Instruction::I32Const(1),
        Instruction::I32GtU,
        Instruction::If(BlockType::Empty),
        Instruction::Unreachable,
        Instruction::End,
        Instruction::LocalGet(index),
        Instruction::If(BlockType::Empty),
      ]);
      push_component_owned_child_drop(&mut instructions, error, 0, payload_offset, drop_indices);
      instructions.push(Instruction::Else);
      push_component_owned_child_drop(&mut instructions, ok, 0, payload_offset, drop_indices);
      instructions.push(Instruction::End);
    }
    ComponentAbiType::Struct(record) => {
      let (_, offsets) = component_struct_layout(record);
      for (field, offset) in record.fields.iter().zip(offsets) {
        push_component_owned_child_drop(&mut instructions, &field.value_type, 0, offset, drop_indices);
      }
    }
    ComponentAbiType::Tuple(items) => {
      let (_, offsets) = component_fields_layout(items.iter());
      for (item_type, offset) in items.iter().zip(offsets) {
        push_component_owned_child_drop(&mut instructions, item_type, 0, offset, drop_indices);
      }
    }
    ComponentAbiType::Enum(enum_type) => {
      let (_, payload_offset, payload_layouts) = component_enum_layout(enum_type);
      let discriminant_size = component_enum_discriminant_size(enum_type.variants.len());
      push_load_enum_discriminant(&mut instructions, discriminant_size, 0, 0);
      instructions.extend([
        Instruction::LocalTee(index),
        Instruction::I32Const(enum_type.variants.len() as i32),
        Instruction::I32GeU,
        Instruction::If(BlockType::Empty),
        Instruction::Unreachable,
        Instruction::End,
      ]);
      for (variant_index, (variant, (_, offsets))) in enum_type.variants.iter().zip(payload_layouts).enumerate() {
        instructions.extend([
          Instruction::LocalGet(index),
          Instruction::I32Const(variant_index as i32),
          Instruction::I32Eq,
          Instruction::If(BlockType::Empty),
        ]);
        for (payload_type, offset) in variant.payload.iter().zip(offsets) {
          push_component_owned_child_drop(&mut instructions, payload_type, 0, payload_offset + offset, drop_indices);
        }
        instructions.push(Instruction::End);
      }
    }
    ComponentAbiType::Unit
    | ComponentAbiType::Bool
    | ComponentAbiType::Char
    | ComponentAbiType::Number
    | ComponentAbiType::Numeric(_) => {
      unreachable!("scalar Component values do not need a drop helper")
    }
  }
  CompiledFn {
    export_name: None,
    params: vec![ValType::I32],
    results: vec![],
    locals: vec![ValType::I32; 3],
    instructions,
  }
}

pub(super) fn build_component_post_return_fn(
  adapter: &ComponentExportAdapter,
  cabi_free_index: u32,
  drop_indices: &BTreeMap<ComponentAbiType, u32>,
  turn_exit_index: u32,
) -> CompiledFn {
  let mut instructions = Vec::new();
  push_component_result_reclaim(&adapter.result, 0, cabi_free_index, drop_indices, &mut instructions);
  instructions.push(Instruction::Call(turn_exit_index));
  CompiledFn {
    export_name: Some(component_post_return_symbol(adapter)),
    params: vec![ValType::I32],
    results: vec![],
    locals: vec![],
    instructions,
  }
}

pub(super) fn push_component_result_reclaim(
  result: &ComponentAbiType,
  result_ptr: u32,
  cabi_free_index: u32,
  drop_indices: &BTreeMap<ComponentAbiType, u32>,
  instructions: &mut Vec<Instruction<'static>>,
) {
  if let Some(drop_index) = drop_indices.get(result) {
    instructions.extend([Instruction::LocalGet(result_ptr), Instruction::Call(*drop_index)]);
  }
  instructions.extend([
    Instruction::LocalGet(result_ptr),
    Instruction::I32Const(component_memory_layout(result).size),
    Instruction::Call(cabi_free_index),
  ]);
}

fn push_checked_u32_product(instructions: &mut Vec<Instruction<'static>>, value_local: u32, factor: i32, result_local: u32) {
  instructions.extend([
    Instruction::LocalGet(value_local),
    Instruction::I64ExtendI32U,
    Instruction::I64Const(i64::from(factor)),
    Instruction::I64Mul,
    Instruction::LocalTee(result_local),
    Instruction::I64Const(i64::from(u32::MAX)),
    Instruction::I64GtU,
    Instruction::If(BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
  ]);
}

pub(super) fn push_checked_alignment(instructions: &mut Vec<Instruction<'static>>, ptr_local: u32, alignment: i32) {
  if alignment <= 1 {
    return;
  }
  instructions.extend([
    Instruction::LocalGet(ptr_local),
    Instruction::I32Const(alignment - 1),
    Instruction::I32And,
    Instruction::If(BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
  ]);
}

fn push_checked_memory_region(instructions: &mut Vec<Instruction<'static>>, ptr_local: u32, byte_len_local: u32) {
  instructions.extend([
    Instruction::LocalGet(ptr_local),
    Instruction::I64ExtendI32U,
    Instruction::LocalGet(byte_len_local),
    Instruction::I64Add,
    Instruction::MemorySize(0),
    Instruction::I64ExtendI32U,
    Instruction::I64Const(16),
    Instruction::I64Shl,
    Instruction::I64GtU,
    Instruction::If(BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
  ]);
}

pub(super) fn push_checked_memory_region_const(instructions: &mut Vec<Instruction<'static>>, ptr_local: u32, byte_len: i64) {
  instructions.extend([
    Instruction::LocalGet(ptr_local),
    Instruction::I64ExtendI32U,
    Instruction::I64Const(byte_len),
    Instruction::I64Add,
    Instruction::MemorySize(0),
    Instruction::I64ExtendI32U,
    Instruction::I64Const(16),
    Instruction::I64Shl,
    Instruction::I64GtU,
    Instruction::If(BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
  ]);
}

pub(super) fn push_lift_element(
  instructions: &mut Vec<Instruction<'static>>,
  item_type: &ComponentAbiType,
  src_addr: u32,
  bool_value: u32,
  codecs: &ComponentValueCodecs<'_>,
) {
  match item_type {
    ComponentAbiType::Unit => instructions.push(f64_const(0.0)),
    ComponentAbiType::Bool => instructions.extend([
      Instruction::LocalGet(src_addr),
      Instruction::I32Load8U(mem_arg_byte(0)),
      Instruction::LocalTee(bool_value),
      Instruction::I32Const(1),
      Instruction::I32GtU,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(bool_value),
      Instruction::F64ConvertI32U,
    ]),
    ComponentAbiType::Char => {
      instructions.extend([
        Instruction::LocalGet(src_addr),
        Instruction::I32Load(mem_arg_i32(0)),
        Instruction::LocalSet(bool_value),
      ]);
      instructions.extend(component_char_i32_to_f64(bool_value));
    }
    ComponentAbiType::Number => instructions.extend([Instruction::LocalGet(src_addr), Instruction::F64Load(mem_arg_f64(0))]),
    ComponentAbiType::Numeric(kind) => match kind {
      CalcitNumericRefinement::Int8 => instructions.extend([
        Instruction::LocalGet(src_addr),
        Instruction::I32Load8S(mem_arg_byte(0)),
        Instruction::F64ConvertI32S,
      ]),
      CalcitNumericRefinement::UInt8 => instructions.extend([
        Instruction::LocalGet(src_addr),
        Instruction::I32Load8U(mem_arg_byte(0)),
        Instruction::F64ConvertI32U,
      ]),
      CalcitNumericRefinement::Int16 => instructions.extend([
        Instruction::LocalGet(src_addr),
        Instruction::I32Load16S(mem_arg_i16(0)),
        Instruction::F64ConvertI32S,
      ]),
      CalcitNumericRefinement::UInt16 => instructions.extend([
        Instruction::LocalGet(src_addr),
        Instruction::I32Load16U(mem_arg_i16(0)),
        Instruction::F64ConvertI32U,
      ]),
      CalcitNumericRefinement::Int32 => instructions.extend([
        Instruction::LocalGet(src_addr),
        Instruction::I32Load(mem_arg_i32(0)),
        Instruction::F64ConvertI32S,
      ]),
      CalcitNumericRefinement::UInt32 => instructions.extend([
        Instruction::LocalGet(src_addr),
        Instruction::I32Load(mem_arg_i32(0)),
        Instruction::F64ConvertI32U,
      ]),
      CalcitNumericRefinement::Char => {
        instructions.extend([
          Instruction::LocalGet(src_addr),
          Instruction::I32Load(mem_arg_i32(0)),
          Instruction::LocalSet(bool_value),
        ]);
        instructions.extend(component_char_i32_to_f64(bool_value));
      }
      CalcitNumericRefinement::Int64 => {
        instructions.extend([
          Instruction::LocalGet(src_addr),
          Instruction::I64Load(mem_arg_i64(0)),
          Instruction::I64Const(-9_007_199_254_740_991),
          Instruction::I64LtS,
        ]);
        component_trap_if(instructions);
        instructions.extend([
          Instruction::LocalGet(src_addr),
          Instruction::I64Load(mem_arg_i64(0)),
          Instruction::I64Const(9_007_199_254_740_991),
          Instruction::I64GtS,
        ]);
        component_trap_if(instructions);
        instructions.extend([
          Instruction::LocalGet(src_addr),
          Instruction::I64Load(mem_arg_i64(0)),
          Instruction::F64ConvertI64S,
        ]);
      }
      CalcitNumericRefinement::UInt64 => {
        instructions.extend([
          Instruction::LocalGet(src_addr),
          Instruction::I64Load(mem_arg_i64(0)),
          Instruction::I64Const(9_007_199_254_740_991),
          Instruction::I64GtU,
        ]);
        component_trap_if(instructions);
        instructions.extend([
          Instruction::LocalGet(src_addr),
          Instruction::I64Load(mem_arg_i64(0)),
          Instruction::F64ConvertI64U,
        ]);
      }
      CalcitNumericRefinement::Float32 => {
        instructions.extend([
          Instruction::LocalGet(src_addr),
          Instruction::F32Load(mem_arg_f32(0)),
          Instruction::LocalGet(src_addr),
          Instruction::F32Load(mem_arg_f32(0)),
          Instruction::F32Ne,
        ]);
        component_trap_if(instructions);
        instructions.extend([
          Instruction::LocalGet(src_addr),
          Instruction::F32Load(mem_arg_f32(0)),
          Instruction::F64PromoteF32,
        ]);
      }
      CalcitNumericRefinement::Float64 => instructions.extend([Instruction::LocalGet(src_addr), Instruction::F64Load(mem_arg_f64(0))]),
    },
    ComponentAbiType::Buffer | ComponentAbiType::String => {
      let constructor = if matches!(item_type, ComponentAbiType::Buffer) {
        codecs.buffer_new_index
      } else {
        codecs.str_new_index
      };
      instructions.extend([
        Instruction::LocalGet(src_addr),
        Instruction::I32Load(mem_arg_i32(0)),
        Instruction::LocalGet(src_addr),
        Instruction::I32Load(mem_arg_i32(4)),
        Instruction::Call(constructor),
      ]);
    }
    ComponentAbiType::List(_) => {
      let codec = codecs
        .list_codecs
        .get(item_type)
        .expect("nested Component List lift codec must be registered");
      instructions.extend([
        Instruction::LocalGet(src_addr),
        Instruction::I32Load(mem_arg_i32(0)),
        Instruction::LocalGet(src_addr),
        Instruction::I32Load(mem_arg_i32(4)),
        Instruction::Call(codec.lift_index),
      ]);
    }
    ComponentAbiType::Option(_) | ComponentAbiType::Result(_, _) | ComponentAbiType::Enum(_) => {
      let codec = codecs
        .variant_codecs
        .get(item_type)
        .expect("nested Component variant lift codec must be registered");
      instructions.extend([Instruction::LocalGet(src_addr), Instruction::Call(codec.lift_index)]);
    }
    ComponentAbiType::Struct(_) => {
      let codec = codecs
        .struct_codecs
        .get(item_type)
        .expect("nested Component Struct lift codec must be registered");
      instructions.extend([Instruction::LocalGet(src_addr), Instruction::Call(codec.lift_index)]);
    }
    ComponentAbiType::Tuple(_) => {
      let codec = codecs
        .tuple_codecs
        .get(item_type)
        .expect("nested Component Tuple lift codec must be registered");
      instructions.extend([Instruction::LocalGet(src_addr), Instruction::Call(codec.lift_index)]);
    }
  }
}

pub(super) fn build_component_list_lift_fn(
  list_type: &ComponentAbiType,
  list_tag_id: i32,
  codecs: &ComponentValueCodecs<'_>,
) -> CompiledFn {
  let ComponentAbiType::List(item_type) = list_type else {
    unreachable!("Component List lift helper requires a List type")
  };
  let layout = component_memory_layout(item_type);
  // params: 0 = canonical ptr, 1 = element count
  // locals: 2 = canonical bytes (i64), 3 = allocation bytes (i64),
  // 4 = raw base, 5 = logical list ptr, 6 = index, 7 = source address,
  // 8 = destination address, 9 = canonical Bool value.
  let canonical_bytes = 2;
  let allocation_bytes = 3;
  let raw_base = 4;
  let list_ptr = 5;
  let index = 6;
  let src_addr = 7;
  let dst_addr = 8;
  let bool_value = 9;
  let mut instructions = Vec::new();
  push_checked_u32_product(&mut instructions, 1, layout.size, canonical_bytes);
  push_checked_alignment(&mut instructions, 0, layout.alignment);
  push_checked_memory_region(&mut instructions, 0, canonical_bytes);
  instructions.extend([
    // Complete internal allocation: type header + count slot + f64 elements.
    Instruction::LocalGet(1),
    Instruction::I64ExtendI32U,
    Instruction::I64Const(8),
    Instruction::I64Mul,
    Instruction::I64Const(16),
    Instruction::I64Add,
    Instruction::LocalTee(allocation_bytes),
    Instruction::I64Const(i64::from(u32::MAX)),
    Instruction::I64GtU,
    Instruction::If(BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
    Instruction::LocalGet(allocation_bytes),
    Instruction::I32WrapI64,
    Instruction::Call(codecs.arena_alloc_index),
    Instruction::LocalTee(raw_base),
    Instruction::I32Const(HEAP_MAGIC),
    Instruction::I32Store(mem_arg_i32(0)),
    Instruction::LocalGet(raw_base),
    Instruction::I32Const(list_tag_id),
    Instruction::I32Store(mem_arg_i32(4)),
    Instruction::LocalGet(raw_base),
    Instruction::I32Const(8),
    Instruction::I32Add,
    Instruction::LocalTee(list_ptr),
    Instruction::LocalGet(1),
    Instruction::I32Store(mem_arg_i32(0)),
    Instruction::LocalGet(list_ptr),
    Instruction::I32Const(if matches!(
      item_type.as_ref(),
      ComponentAbiType::Unit
        | ComponentAbiType::Bool
        | ComponentAbiType::Char
        | ComponentAbiType::Number
        | ComponentAbiType::Numeric(_)
    ) {
      ContainerSlotKind::PureScalar
    } else {
      ContainerSlotKind::ExactHeapPtr
    } as i32),
    Instruction::I32Store(mem_arg_i32(4)),
    Instruction::I32Const(0),
    Instruction::LocalSet(index),
    Instruction::Block(BlockType::Empty),
    Instruction::Loop(BlockType::Empty),
    Instruction::LocalGet(index),
    Instruction::LocalGet(1),
    Instruction::I32GeU,
    Instruction::BrIf(1),
    Instruction::LocalGet(0),
    Instruction::LocalGet(index),
    Instruction::I32Const(layout.size),
    Instruction::I32Mul,
    Instruction::I32Add,
    Instruction::LocalSet(src_addr),
    Instruction::LocalGet(list_ptr),
    Instruction::I32Const(8),
    Instruction::I32Add,
    Instruction::LocalGet(index),
    Instruction::I32Const(8),
    Instruction::I32Mul,
    Instruction::I32Add,
    Instruction::LocalTee(dst_addr),
  ]);
  push_lift_element(&mut instructions, item_type, src_addr, bool_value, codecs);
  instructions.extend([
    Instruction::F64Store(mem_arg_f64(0)),
    Instruction::LocalGet(index),
    Instruction::I32Const(1),
    Instruction::I32Add,
    Instruction::LocalSet(index),
    Instruction::Br(0),
    Instruction::End,
    Instruction::End,
    Instruction::LocalGet(list_ptr),
    Instruction::F64ConvertI32U,
  ]);
  CompiledFn {
    export_name: None,
    params: vec![ValType::I32, ValType::I32],
    results: vec![ValType::F64],
    locals: vec![
      ValType::I64,
      ValType::I64,
      ValType::I32,
      ValType::I32,
      ValType::I32,
      ValType::I32,
      ValType::I32,
      ValType::I32,
    ],
    instructions,
  }
}

pub(super) fn push_store_f64_into_compact_struct_field(instructions: &mut Vec<Instruction<'static>>, field: StructFieldLayout) {
  let offset = u64::from(field.offset);
  match field.kind {
    StructFieldKind::UnitZero => {
      instructions.extend([Instruction::Drop, Instruction::Drop]);
    }
    StructFieldKind::BoxedF64 | StructFieldKind::ScalarF64 => instructions.push(Instruction::F64Store(mem_arg_f64(offset))),
    StructFieldKind::BoolU8 => instructions.extend([f64_const(0.0), Instruction::F64Ne, Instruction::I32Store8(mem_arg_byte(offset))]),
    StructFieldKind::Int8 => instructions.extend([Instruction::I32TruncF64S, Instruction::I32Store8(mem_arg_byte(offset))]),
    StructFieldKind::UInt8 => instructions.extend([Instruction::I32TruncF64U, Instruction::I32Store8(mem_arg_byte(offset))]),
    StructFieldKind::Int16 => instructions.extend([Instruction::I32TruncF64S, Instruction::I32Store16(mem_arg_i16(offset))]),
    StructFieldKind::UInt16 => instructions.extend([Instruction::I32TruncF64U, Instruction::I32Store16(mem_arg_i16(offset))]),
    StructFieldKind::Int32 => instructions.extend([Instruction::I32TruncF64S, Instruction::I32Store(mem_arg_i32(offset))]),
    StructFieldKind::TagU32 | StructFieldKind::UInt32 | StructFieldKind::HeapPtrI32 => {
      instructions.extend([Instruction::I32TruncF64U, Instruction::I32Store(mem_arg_i32(offset))]);
    }
    StructFieldKind::Int64 => instructions.extend([Instruction::I64TruncF64S, Instruction::I64Store(mem_arg_i64(offset))]),
    StructFieldKind::UInt64 => instructions.extend([Instruction::I64TruncF64U, Instruction::I64Store(mem_arg_i64(offset))]),
    StructFieldKind::OptionHeapPtrI32 => unreachable!("OptionHeapPtrI32 requires niche helper in Component codecs"),
  }
}

pub(super) fn push_load_compact_struct_field_f64(
  instructions: &mut Vec<Instruction<'static>>,
  struct_ptr: u32,
  field: StructFieldLayout,
) {
  let offset = u64::from(field.offset);
  if field.kind == StructFieldKind::UnitZero {
    instructions.push(f64_const(0.0));
    return;
  }
  instructions.push(Instruction::LocalGet(struct_ptr));
  match field.kind {
    StructFieldKind::BoxedF64 | StructFieldKind::ScalarF64 => instructions.push(Instruction::F64Load(mem_arg_f64(offset))),
    StructFieldKind::BoolU8 | StructFieldKind::UInt8 => {
      instructions.extend([Instruction::I32Load8U(mem_arg_byte(offset)), Instruction::F64ConvertI32U])
    }
    StructFieldKind::Int8 => instructions.extend([Instruction::I32Load8S(mem_arg_byte(offset)), Instruction::F64ConvertI32S]),
    StructFieldKind::UInt16 => instructions.extend([Instruction::I32Load16U(mem_arg_i16(offset)), Instruction::F64ConvertI32U]),
    StructFieldKind::Int16 => instructions.extend([Instruction::I32Load16S(mem_arg_i16(offset)), Instruction::F64ConvertI32S]),
    StructFieldKind::TagU32 | StructFieldKind::UInt32 | StructFieldKind::HeapPtrI32 => {
      instructions.extend([Instruction::I32Load(mem_arg_i32(offset)), Instruction::F64ConvertI32U]);
    }
    StructFieldKind::Int32 => instructions.extend([Instruction::I32Load(mem_arg_i32(offset)), Instruction::F64ConvertI32S]),
    StructFieldKind::Int64 => instructions.extend([Instruction::I64Load(mem_arg_i64(offset)), Instruction::F64ConvertI64S]),
    StructFieldKind::UInt64 => instructions.extend([Instruction::I64Load(mem_arg_i64(offset)), Instruction::F64ConvertI64U]),
    StructFieldKind::UnitZero | StructFieldKind::OptionHeapPtrI32 => {
      unreachable!("UnitZero / OptionHeapPtrI32 handled before load")
    }
  }
}

fn push_lower_field_from_f64_local(
  instructions: &mut Vec<Instruction<'static>>,
  item_type: &ComponentAbiType,
  dst_addr: u32,
  value: u32,
  canonical_bool: u32,
  codecs: &ComponentValueCodecs<'_>,
) {
  match item_type {
    ComponentAbiType::Unit => {}
    ComponentAbiType::Bool => {
      instructions.push(Instruction::LocalGet(dst_addr));
      instructions.extend(component_bool_f64_to_i32(value, canonical_bool));
      instructions.push(Instruction::I32Store8(mem_arg_byte(0)));
    }
    ComponentAbiType::Char => {
      instructions.push(Instruction::LocalGet(dst_addr));
      instructions.extend(component_char_f64_to_i32(value, canonical_bool));
      instructions.push(Instruction::I32Store(mem_arg_i32(0)));
    }
    ComponentAbiType::Number => instructions.extend([
      Instruction::LocalGet(dst_addr),
      Instruction::LocalGet(value),
      Instruction::F64Store(mem_arg_f64(0)),
    ]),
    ComponentAbiType::Numeric(kind) => {
      instructions.push(Instruction::LocalGet(dst_addr));
      instructions.extend(component_numeric_from_f64(*kind, value));
      instructions.push(match kind {
        CalcitNumericRefinement::Int8 | CalcitNumericRefinement::UInt8 => Instruction::I32Store8(mem_arg_byte(0)),
        CalcitNumericRefinement::Int16 | CalcitNumericRefinement::UInt16 => Instruction::I32Store16(mem_arg_i16(0)),
        CalcitNumericRefinement::Int32 | CalcitNumericRefinement::UInt32 | CalcitNumericRefinement::Char => {
          Instruction::I32Store(mem_arg_i32(0))
        }
        CalcitNumericRefinement::Int64 | CalcitNumericRefinement::UInt64 => Instruction::I64Store(mem_arg_i64(0)),
        CalcitNumericRefinement::Float32 => Instruction::F32Store(mem_arg_f32(0)),
        CalcitNumericRefinement::Float64 => Instruction::F64Store(mem_arg_f64(0)),
      });
    }
    ComponentAbiType::Buffer | ComponentAbiType::String => instructions.extend([
      Instruction::LocalGet(value),
      Instruction::I32TruncF64U,
      Instruction::F64Load(mem_arg_f64(0)),
      Instruction::I32TruncF64U,
      Instruction::LocalSet(canonical_bool),
      Instruction::LocalGet(dst_addr),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(1),
      Instruction::LocalGet(canonical_bool),
      Instruction::Call(codecs.cabi_realloc_index),
      Instruction::I32Store(mem_arg_i32(0)),
      Instruction::LocalGet(dst_addr),
      Instruction::LocalGet(canonical_bool),
      Instruction::I32Store(mem_arg_i32(4)),
      Instruction::LocalGet(dst_addr),
      Instruction::I32Load(mem_arg_i32(0)),
      Instruction::LocalGet(value),
      Instruction::I32TruncF64U,
      Instruction::I32Const(8),
      Instruction::I32Add,
      Instruction::LocalGet(canonical_bool),
      Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 },
    ]),
    ComponentAbiType::List(_) => {
      let codec = codecs
        .list_codecs
        .get(item_type)
        .expect("nested Component List lower codec must be registered");
      instructions.extend([
        Instruction::LocalGet(value),
        Instruction::LocalGet(dst_addr),
        Instruction::Call(codec.lower_index),
      ]);
    }
    ComponentAbiType::Option(_) | ComponentAbiType::Result(_, _) | ComponentAbiType::Enum(_) => {
      let codec = codecs
        .variant_codecs
        .get(item_type)
        .expect("nested Component variant lower codec must be registered");
      instructions.extend([
        Instruction::LocalGet(value),
        Instruction::LocalGet(dst_addr),
        Instruction::Call(codec.lower_index),
      ]);
    }
    ComponentAbiType::Struct(_) => {
      let codec = codecs
        .struct_codecs
        .get(item_type)
        .expect("nested Component Struct lower codec must be registered");
      instructions.extend([
        Instruction::LocalGet(value),
        Instruction::LocalGet(dst_addr),
        Instruction::Call(codec.lower_index),
      ]);
    }
    ComponentAbiType::Tuple(_) => {
      let codec = codecs
        .tuple_codecs
        .get(item_type)
        .expect("nested Component Tuple lower codec must be registered");
      instructions.extend([
        Instruction::LocalGet(value),
        Instruction::LocalGet(dst_addr),
        Instruction::Call(codec.lower_index),
      ]);
    }
  }
}

fn push_lower_element(
  instructions: &mut Vec<Instruction<'static>>,
  item_type: &ComponentAbiType,
  src_addr: u32,
  dst_addr: u32,
  value: u32,
  canonical_bool: u32,
  codecs: &ComponentValueCodecs<'_>,
) {
  if !matches!(item_type, ComponentAbiType::Unit) {
    instructions.extend([
      Instruction::LocalGet(src_addr),
      Instruction::F64Load(mem_arg_f64(0)),
      Instruction::LocalSet(value),
    ]);
  }
  push_lower_field_from_f64_local(instructions, item_type, dst_addr, value, canonical_bool, codecs);
}

pub(super) fn build_component_struct_lift_fn(
  struct_type: &ComponentAbiType,
  nominal_tag_id: i32,
  struct_tag_id: i32,
  struct_layout: &StructLayout,
  codecs: &ComponentValueCodecs<'_>,
) -> CompiledFn {
  let ComponentAbiType::Struct(record) = struct_type else {
    unreachable!("Component Struct lift helper requires a Struct type")
  };
  let (layout, offsets) = component_struct_layout(record);
  let logical_size = struct_layout.payload_bytes as i32;
  let raw_base = 1;
  let struct_ptr = 2;
  let source_addr = 3;
  let bool_value = 4;
  let niche_val = 5;
  let mut instructions = Vec::new();
  push_checked_alignment(&mut instructions, 0, layout.alignment);
  push_checked_memory_region_const(&mut instructions, 0, i64::from(layout.size));
  instructions.extend([
    Instruction::I32Const(logical_size + 8),
    Instruction::Call(codecs.arena_alloc_index),
    Instruction::LocalTee(raw_base),
    Instruction::I32Const(HEAP_MAGIC),
    Instruction::I32Store(mem_arg_i32(0)),
    Instruction::LocalGet(raw_base),
    Instruction::I32Const(struct_tag_id),
    Instruction::I32Store(mem_arg_i32(4)),
    Instruction::LocalGet(raw_base),
    Instruction::I32Const(8),
    Instruction::I32Add,
    Instruction::LocalTee(struct_ptr),
    Instruction::I32Const(record.fields.len() as i32),
    Instruction::I32Store(mem_arg_i32(0)),
    Instruction::LocalGet(struct_ptr),
    Instruction::I32Const(nominal_tag_id),
    Instruction::I32Store(mem_arg_i32(4)),
  ]);
  for (field, field_offset) in record.fields.iter().zip(offsets) {
    let field_type = &field.value_type;
    let compact_field = struct_layout.fields[field.internal_index];
    if compact_field.kind == StructFieldKind::UnitZero {
      continue;
    }
    instructions.extend([
      Instruction::LocalGet(0),
      Instruction::I32Const(field_offset),
      Instruction::I32Add,
      Instruction::LocalSet(source_addr),
    ]);
    if compact_field.kind == StructFieldKind::OptionHeapPtrI32 {
      if let ComponentAbiType::Option(inner) = field_type {
        let payload_offset = component_variant_payload_offset(field_type);
        instructions.extend([
          Instruction::LocalGet(source_addr),
          Instruction::I32Load8U(mem_arg_byte(0)),
          Instruction::LocalTee(niche_val),
          Instruction::I32Const(1),
          Instruction::I32GtU,
          Instruction::If(BlockType::Empty),
          Instruction::Unreachable,
          Instruction::End,
          Instruction::LocalGet(niche_val),
          Instruction::I32Eqz,
          Instruction::If(BlockType::Empty),
          Instruction::LocalGet(struct_ptr),
          Instruction::I32Const(0),
          Instruction::I32Store(mem_arg_i32(u64::from(compact_field.offset))),
          Instruction::Else,
          Instruction::LocalGet(source_addr),
          Instruction::I32Const(payload_offset),
          Instruction::I32Add,
          Instruction::LocalSet(source_addr),
        ]);
        push_lift_element(&mut instructions, inner, source_addr, bool_value, codecs);
        instructions.extend([
          Instruction::I32TruncF64U,
          Instruction::LocalSet(niche_val),
          Instruction::LocalGet(struct_ptr),
          Instruction::LocalGet(niche_val),
          Instruction::I32Store(mem_arg_i32(u64::from(compact_field.offset))),
          Instruction::End,
        ]);
      } else {
        instructions.push(Instruction::LocalGet(struct_ptr));
        push_lift_element(&mut instructions, field_type, source_addr, bool_value, codecs);
        instructions.extend([
          Instruction::I32TruncF64U,
          Instruction::Call(codecs.option_to_niche_ptr_index),
          Instruction::I32Store(mem_arg_i32(u64::from(compact_field.offset))),
        ]);
      }
      continue;
    }
    instructions.push(Instruction::LocalGet(struct_ptr));
    push_lift_element(&mut instructions, field_type, source_addr, bool_value, codecs);
    push_store_f64_into_compact_struct_field(&mut instructions, compact_field);
  }
  instructions.extend([Instruction::LocalGet(struct_ptr), Instruction::F64ConvertI32U]);
  CompiledFn {
    export_name: None,
    params: vec![ValType::I32],
    results: vec![ValType::F64],
    locals: vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32, ValType::I32],
    instructions,
  }
}

pub(super) fn build_component_struct_lower_fn(
  struct_type: &ComponentAbiType,
  nominal_tag_id: i32,
  struct_layout: &StructLayout,
  codecs: &ComponentValueCodecs<'_>,
) -> CompiledFn {
  let ComponentAbiType::Struct(record) = struct_type else {
    unreachable!("Component Struct lower helper requires a Struct type")
  };
  let (layout, offsets) = component_struct_layout(record);
  let logical_size = i64::from(struct_layout.payload_bytes);
  let struct_ptr = 2;
  let raw_opt = 3;
  let destination_addr = 4;
  let value = 5;
  let canonical_bool = 6;
  let mut instructions = vec![
    Instruction::LocalGet(0),
    Instruction::I32TruncF64U,
    Instruction::LocalTee(struct_ptr),
    Instruction::F64ConvertI32U,
    Instruction::LocalGet(0),
    Instruction::F64Ne,
    Instruction::If(BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
  ];
  push_checked_alignment(&mut instructions, struct_ptr, 8);
  push_checked_memory_region_const(&mut instructions, struct_ptr, logical_size);
  push_checked_alignment(&mut instructions, 1, layout.alignment);
  push_checked_memory_region_const(&mut instructions, 1, i64::from(layout.size));
  instructions.extend([
    Instruction::LocalGet(struct_ptr),
    Instruction::I32Load(mem_arg_i32(0)),
    Instruction::I32Const(record.fields.len() as i32),
    Instruction::I32Ne,
    Instruction::If(BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
    Instruction::LocalGet(struct_ptr),
    Instruction::I32Load(mem_arg_i32(4)),
    Instruction::I32Const(nominal_tag_id),
    Instruction::I32Ne,
    Instruction::If(BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
  ]);
  for (field, field_offset) in record.fields.iter().zip(offsets) {
    let field_type = &field.value_type;
    let compact_field = struct_layout.fields[field.internal_index];
    if matches!(field_type, ComponentAbiType::Unit) {
      continue;
    }
    if compact_field.kind == StructFieldKind::OptionHeapPtrI32 {
      if let ComponentAbiType::Option(inner) = field_type {
        let payload_offset = component_variant_payload_offset(field_type);
        instructions.extend([
          Instruction::LocalGet(1),
          Instruction::I32Const(field_offset),
          Instruction::I32Add,
          Instruction::LocalSet(destination_addr),
          Instruction::LocalGet(struct_ptr),
          Instruction::I32Load(mem_arg_i32(u64::from(compact_field.offset))),
          Instruction::LocalTee(raw_opt),
          Instruction::I32Eqz,
          Instruction::If(BlockType::Empty),
          Instruction::LocalGet(destination_addr),
          Instruction::I32Const(0),
          Instruction::I32Store8(mem_arg_byte(0)),
          Instruction::Else,
          Instruction::LocalGet(destination_addr),
          Instruction::I32Const(1),
          Instruction::I32Store8(mem_arg_byte(0)),
          Instruction::LocalGet(raw_opt),
          Instruction::F64ConvertI32U,
          Instruction::LocalSet(value),
          Instruction::LocalGet(destination_addr),
          Instruction::I32Const(payload_offset),
          Instruction::I32Add,
          Instruction::LocalSet(destination_addr),
        ]);
        push_lower_field_from_f64_local(&mut instructions, inner, destination_addr, value, canonical_bool, codecs);
        instructions.push(Instruction::End);
        continue;
      }
      instructions.extend([
        Instruction::LocalGet(struct_ptr),
        Instruction::I32Load(mem_arg_i32(u64::from(compact_field.offset))),
        Instruction::Call(codecs.option_from_niche_ptr_index),
        Instruction::F64ConvertI32U,
        Instruction::LocalSet(value),
        Instruction::LocalGet(1),
        Instruction::I32Const(field_offset),
        Instruction::I32Add,
        Instruction::LocalSet(destination_addr),
      ]);
      push_lower_field_from_f64_local(&mut instructions, field_type, destination_addr, value, canonical_bool, codecs);
      continue;
    }
    push_load_compact_struct_field_f64(&mut instructions, struct_ptr, compact_field);
    instructions.extend([
      Instruction::LocalSet(value),
      Instruction::LocalGet(1),
      Instruction::I32Const(field_offset),
      Instruction::I32Add,
      Instruction::LocalSet(destination_addr),
    ]);
    push_lower_field_from_f64_local(&mut instructions, field_type, destination_addr, value, canonical_bool, codecs);
  }
  CompiledFn {
    export_name: None,
    params: vec![ValType::F64, ValType::I32],
    results: vec![],
    locals: vec![ValType::I32, ValType::I32, ValType::I32, ValType::F64, ValType::I32],
    instructions,
  }
}

pub(super) fn build_component_list_lower_fn(
  list_type: &ComponentAbiType,
  cabi_realloc_index: u32,
  codecs: &ComponentValueCodecs<'_>,
) -> CompiledFn {
  let ComponentAbiType::List(item_type) = list_type else {
    unreachable!("Component List lower helper requires a List type")
  };
  let layout = component_memory_layout(item_type);
  // params: 0 = internal List value (f64), 1 = canonical (ptr,len) return area.
  // locals: 2 = list ptr, 3 = count, 4 = canonical bytes (i64),
  // 5 = internal bytes (i64), 6 = canonical ptr, 7 = index,
  // 8 = source address, 9 = destination address, 10 = value (f64),
  // 11 = canonical Bool value.
  let list_ptr = 2;
  let count = 3;
  let canonical_bytes = 4;
  let internal_bytes = 5;
  let canonical_ptr = 6;
  let index = 7;
  let src_addr = 8;
  let dst_addr = 9;
  let value = 10;
  let canonical_bool = 11;
  let mut instructions = vec![
    Instruction::LocalGet(0),
    Instruction::I32TruncF64U,
    Instruction::LocalTee(list_ptr),
    Instruction::F64ConvertI32U,
    Instruction::LocalGet(0),
    Instruction::F64Ne,
    Instruction::If(BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
  ];
  push_checked_alignment(&mut instructions, list_ptr, 8);
  push_checked_memory_region_const(&mut instructions, list_ptr, 8);
  instructions.extend([
    Instruction::LocalGet(list_ptr),
    Instruction::I32Load(mem_arg_i32(0)),
    Instruction::LocalSet(count),
    Instruction::LocalGet(count),
    Instruction::I64ExtendI32U,
    Instruction::I64Const(8),
    Instruction::I64Mul,
    Instruction::I64Const(8),
    Instruction::I64Add,
    Instruction::LocalTee(internal_bytes),
    Instruction::I64Const(i64::from(u32::MAX)),
    Instruction::I64GtU,
    Instruction::If(BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
  ]);
  push_checked_memory_region(&mut instructions, list_ptr, internal_bytes);
  push_checked_u32_product(&mut instructions, count, layout.size, canonical_bytes);
  push_checked_alignment(&mut instructions, 1, 4);
  push_checked_memory_region_const(&mut instructions, 1, 8);
  instructions.extend([
    Instruction::I32Const(0),
    Instruction::I32Const(0),
    Instruction::I32Const(layout.alignment),
    Instruction::LocalGet(canonical_bytes),
    Instruction::I32WrapI64,
    Instruction::Call(cabi_realloc_index),
    Instruction::LocalSet(canonical_ptr),
    Instruction::LocalGet(1),
    Instruction::LocalGet(canonical_ptr),
    Instruction::I32Store(mem_arg_i32(0)),
    Instruction::LocalGet(1),
    Instruction::LocalGet(count),
    Instruction::I32Store(mem_arg_i32(4)),
    Instruction::I32Const(0),
    Instruction::LocalSet(index),
    Instruction::Block(BlockType::Empty),
    Instruction::Loop(BlockType::Empty),
    Instruction::LocalGet(index),
    Instruction::LocalGet(count),
    Instruction::I32GeU,
    Instruction::BrIf(1),
    Instruction::LocalGet(list_ptr),
    Instruction::I32Const(8),
    Instruction::I32Add,
    Instruction::LocalGet(index),
    Instruction::I32Const(8),
    Instruction::I32Mul,
    Instruction::I32Add,
    Instruction::LocalSet(src_addr),
    Instruction::LocalGet(canonical_ptr),
    Instruction::LocalGet(index),
    Instruction::I32Const(layout.size),
    Instruction::I32Mul,
    Instruction::I32Add,
    Instruction::LocalSet(dst_addr),
  ]);
  push_lower_element(&mut instructions, item_type, src_addr, dst_addr, value, canonical_bool, codecs);
  instructions.extend([
    Instruction::LocalGet(index),
    Instruction::I32Const(1),
    Instruction::I32Add,
    Instruction::LocalSet(index),
    Instruction::Br(0),
    Instruction::End,
    Instruction::End,
  ]);
  CompiledFn {
    export_name: None,
    params: vec![ValType::F64, ValType::I32],
    results: vec![],
    locals: vec![
      ValType::I32,
      ValType::I32,
      ValType::I64,
      ValType::I64,
      ValType::I32,
      ValType::I32,
      ValType::I32,
      ValType::I32,
      ValType::F64,
      ValType::I32,
    ],
    instructions,
  }
}

fn component_abi_scalar_tag(item_type: &ComponentAbiType) -> Option<heap::ScalarKindTag> {
  match item_type {
    ComponentAbiType::Unit => Some(heap::ScalarKindTag::Unit),
    ComponentAbiType::Bool => Some(heap::ScalarKindTag::Bool),
    ComponentAbiType::Char | ComponentAbiType::Number | ComponentAbiType::Numeric(_) => Some(heap::ScalarKindTag::Number),
    _ => None,
  }
}

pub(super) fn build_component_tuple_lift_fn(
  tuple_type: &ComponentAbiType,
  list_tag_id: i32,
  codecs: &ComponentValueCodecs<'_>,
) -> CompiledFn {
  let ComponentAbiType::Tuple(items) = tuple_type else {
    unreachable!("Component Tuple lift helper requires a Tuple type")
  };
  let (layout, offsets) = component_fields_layout(items.iter());
  let allocation_bytes = ((items.len() + 2) * 8) as i32;
  let all_scalar = items.iter().all(|item| {
    matches!(
      item,
      ComponentAbiType::Unit
        | ComponentAbiType::Bool
        | ComponentAbiType::Char
        | ComponentAbiType::Number
        | ComponentAbiType::Numeric(_)
    )
  });
  let all_heap = items.iter().all(|item| {
    !matches!(
      item,
      ComponentAbiType::Unit
        | ComponentAbiType::Bool
        | ComponentAbiType::Char
        | ComponentAbiType::Number
        | ComponentAbiType::Numeric(_)
    )
  });
  let slot_kind = if all_scalar {
    ContainerSlotKind::PureScalar
  } else if all_heap {
    ContainerSlotKind::ExactHeapPtr
  } else {
    ContainerSlotKind::DynamicBoxed
  };
  // params: 0 = canonical tuple ptr
  // locals: 1 = raw base, 2 = logical list ptr, 3 = source address, 4 = scalar tmp (i32)
  let raw_base = 1;
  let list_ptr = 2;
  let src_addr = 3;
  let scalar_tmp = 4;
  let mut instructions = Vec::new();
  push_checked_alignment(&mut instructions, 0, layout.alignment);
  push_checked_memory_region_const(&mut instructions, 0, i64::from(layout.size));
  instructions.extend([
    Instruction::I32Const(allocation_bytes),
    Instruction::Call(codecs.arena_alloc_index),
    Instruction::LocalTee(raw_base),
    Instruction::I32Const(HEAP_MAGIC),
    Instruction::I32Store(mem_arg_i32(0)),
    Instruction::LocalGet(raw_base),
    Instruction::I32Const(list_tag_id),
    Instruction::I32Store(mem_arg_i32(4)),
    Instruction::LocalGet(raw_base),
    Instruction::I32Const(8),
    Instruction::I32Add,
    Instruction::LocalTee(list_ptr),
    Instruction::I32Const(items.len() as i32),
    Instruction::I32Store(mem_arg_i32(0)),
    Instruction::LocalGet(list_ptr),
    Instruction::I32Const(slot_kind as i32),
    Instruction::I32Store(mem_arg_i32(4)),
  ]);
  for (index, (item_type, item_offset)) in items.iter().zip(offsets).enumerate() {
    instructions.extend([
      Instruction::LocalGet(0),
      Instruction::I32Const(item_offset),
      Instruction::I32Add,
      Instruction::LocalSet(src_addr),
      Instruction::LocalGet(list_ptr),
    ]);
    push_lift_element(&mut instructions, item_type, src_addr, scalar_tmp, codecs);
    instructions.push(Instruction::F64Store(mem_arg_f64(((index + 1) * 8) as u64)));
  }
  instructions.extend([Instruction::LocalGet(list_ptr), Instruction::F64ConvertI32U]);
  CompiledFn {
    export_name: None,
    params: vec![ValType::I32],
    results: vec![ValType::F64],
    locals: vec![ValType::I32; 4],
    instructions,
  }
}

pub(super) fn build_component_tuple_lower_fn(tuple_type: &ComponentAbiType, codecs: &ComponentValueCodecs<'_>) -> CompiledFn {
  let ComponentAbiType::Tuple(items) = tuple_type else {
    unreachable!("Component Tuple lower helper requires a Tuple type")
  };
  let (layout, offsets) = component_fields_layout(items.iter());
  let internal_bytes = ((items.len() + 1) * 8) as i64;
  // params: 0 = internal List value (f64), 1 = canonical tuple dst ptr (i32)
  // locals: 2 = list_ptr, 3 = dst_addr, 4 = value (f64), 5 = canonical_tmp (i32)
  let list_ptr = 2;
  let dst_addr = 3;
  let value = 4;
  let canonical_tmp = 5;
  let mut instructions = vec![
    Instruction::LocalGet(0),
    Instruction::I32TruncF64U,
    Instruction::LocalTee(list_ptr),
    Instruction::F64ConvertI32U,
    Instruction::LocalGet(0),
    Instruction::F64Ne,
    Instruction::If(BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
  ];
  push_checked_alignment(&mut instructions, list_ptr, 8);
  push_checked_memory_region_const(&mut instructions, list_ptr, internal_bytes);
  push_checked_alignment(&mut instructions, 1, layout.alignment);
  push_checked_memory_region_const(&mut instructions, 1, i64::from(layout.size));
  instructions.extend([
    Instruction::LocalGet(list_ptr),
    Instruction::I32Load(mem_arg_i32(0)),
    Instruction::I32Const(items.len() as i32),
    Instruction::I32Ne,
    Instruction::If(BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
  ]);
  for (index, (item_type, item_offset)) in items.iter().zip(offsets).enumerate() {
    instructions.extend([
      Instruction::LocalGet(list_ptr),
      Instruction::F64Load(mem_arg_f64(((index + 1) * 8) as u64)),
      Instruction::LocalSet(value),
      Instruction::LocalGet(1),
      Instruction::I32Const(item_offset),
      Instruction::I32Add,
      Instruction::LocalSet(dst_addr),
    ]);
    push_lower_field_from_f64_local(&mut instructions, item_type, dst_addr, value, canonical_tmp, codecs);
  }
  CompiledFn {
    export_name: None,
    params: vec![ValType::F64, ValType::I32],
    results: vec![],
    locals: vec![ValType::I32, ValType::I32, ValType::F64, ValType::I32],
    instructions,
  }
}

fn push_box_lifted_enum_scalar_if_needed(
  instructions: &mut Vec<Instruction<'static>>,
  payload_type: &ComponentAbiType,
  codecs: &ComponentValueCodecs<'_>,
) {
  if let (Some(scalar_tag), Some(box_idx)) = (component_abi_scalar_tag(payload_type), codecs.box_scalar_by_tag_index) {
    instructions.extend([Instruction::I32Const(scalar_tag as i32), Instruction::Call(box_idx)]);
  }
}

fn push_unbox_lowered_enum_scalar_if_needed(
  instructions: &mut Vec<Instruction<'static>>,
  payload_type: &ComponentAbiType,
  value: u32,
  extracted: u32,
  codecs: &ComponentValueCodecs<'_>,
) {
  if let (Some(scalar_tag), Some(extract_idx)) = (component_abi_scalar_tag(payload_type), codecs.boxed_extract_scalar_by_tag_index) {
    instructions.extend([
      Instruction::LocalGet(value),
      Instruction::I32Const(scalar_tag as i32),
      Instruction::Call(extract_idx),
      Instruction::LocalSet(extracted),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(extracted),
      Instruction::LocalSet(value),
      Instruction::End,
    ]);
  }
}

fn push_variant_tag_and_payload(
  instructions: &mut Vec<Instruction<'static>>,
  enum_ptr: u32,
  src_addr: u32,
  payload_type: &ComponentAbiType,
  branch: (i32, u16, usize),
  bool_value: u32,
  codecs: &ComponentValueCodecs<'_>,
) {
  let (tag_id, layout_id, count) = branch;
  instructions.extend([
    Instruction::LocalGet(enum_ptr),
    Instruction::I32Const((i32::from(layout_id) << 16) | count as i32),
    Instruction::I32Store(mem_arg_i32(0)),
    Instruction::LocalGet(enum_ptr),
    Instruction::I32Const(tag_id),
    Instruction::I32Store(mem_arg_i32(4)),
  ]);
  if count != 0 {
    instructions.extend([Instruction::LocalGet(enum_ptr), Instruction::I32Const(8), Instruction::I32Add]);
    push_lift_element(instructions, payload_type, src_addr, bool_value, codecs);
    // Typed Option and Result constructors store the payload itself, even in layout zero.
    instructions.push(Instruction::F64Store(mem_arg_f64(0)));
  }
}

pub(super) fn build_component_variant_lift_fn(
  variant_type: &ComponentAbiType,
  tag_ids: [i32; 2],
  layout_ids: [u16; 2],
  enum_tag_id: i32,
  codecs: &ComponentValueCodecs<'_>,
) -> CompiledFn {
  let layout = component_memory_layout(variant_type);
  let payload_offset = component_variant_payload_offset(variant_type);
  let (left, right, left_count, right_count) = match variant_type {
    ComponentAbiType::Option(item) => (&ComponentAbiType::Unit, item.as_ref(), 0usize, 1usize),
    ComponentAbiType::Result(ok, error) => (ok.as_ref(), error.as_ref(), 1usize, 1usize),
    _ => unreachable!("Component variant lift helper requires Option or Result"),
  };
  // params: 0 = canonical variant address.
  // locals: 1 = discriminant, 2 = raw base, 3 = logical enum pointer,
  // 4 = payload source address, 5 = canonical Bool value.
  let discriminant = 1;
  let raw_base = 2;
  let enum_ptr = 3;
  let src_addr = 4;
  let bool_value = 5;
  let mut instructions = Vec::new();
  push_checked_alignment(&mut instructions, 0, layout.alignment);
  push_checked_memory_region_const(&mut instructions, 0, i64::from(layout.size));
  instructions.extend([
    Instruction::LocalGet(0),
    Instruction::I32Load8U(mem_arg_byte(0)),
    Instruction::LocalTee(discriminant),
    Instruction::I32Const(1),
    Instruction::I32GtU,
    Instruction::If(BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
    Instruction::LocalGet(0),
    Instruction::I32Const(payload_offset),
    Instruction::I32Add,
    Instruction::LocalSet(src_addr),
    Instruction::I32Const(24),
    Instruction::Call(codecs.arena_alloc_index),
    Instruction::LocalTee(raw_base),
    Instruction::I32Const(HEAP_MAGIC),
    Instruction::I32Store(mem_arg_i32(0)),
    Instruction::LocalGet(raw_base),
    Instruction::I32Const(enum_tag_id),
    Instruction::I32Store(mem_arg_i32(4)),
    Instruction::LocalGet(raw_base),
    Instruction::I32Const(8),
    Instruction::I32Add,
    Instruction::LocalSet(enum_ptr),
    Instruction::LocalGet(discriminant),
    Instruction::If(BlockType::Empty),
  ]);
  push_variant_tag_and_payload(
    &mut instructions,
    enum_ptr,
    src_addr,
    right,
    (tag_ids[1], layout_ids[1], right_count),
    bool_value,
    codecs,
  );
  instructions.push(Instruction::Else);
  push_variant_tag_and_payload(
    &mut instructions,
    enum_ptr,
    src_addr,
    left,
    (tag_ids[0], layout_ids[0], left_count),
    bool_value,
    codecs,
  );
  instructions.extend([Instruction::End, Instruction::LocalGet(enum_ptr), Instruction::F64ConvertI32U]);
  CompiledFn {
    export_name: None,
    params: vec![ValType::I32],
    results: vec![ValType::F64],
    locals: vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32, ValType::I32],
    instructions,
  }
}

fn push_validate_internal_variant_count(instructions: &mut Vec<Instruction<'static>>, enum_ptr: u32, expected: usize) {
  instructions.extend([
    Instruction::LocalGet(enum_ptr),
    Instruction::I32Load16U(mem_arg_i16(0)),
    Instruction::I32Const(expected as i32),
    Instruction::I32Ne,
    Instruction::If(BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
  ]);
}

fn push_lower_variant_payload(
  instructions: &mut Vec<Instruction<'static>>,
  (enum_ptr, dst_addr): (u32, u32),
  payload_type: &ComponentAbiType,
  value: u32,
  canonical_bool: u32,
  codecs: &ComponentValueCodecs<'_>,
) {
  instructions.extend([
    Instruction::LocalGet(enum_ptr),
    Instruction::I32Const(8),
    Instruction::I32Add,
    Instruction::LocalSet(value),
  ]);
  if !matches!(payload_type, ComponentAbiType::Unit) {
    instructions.extend([
      Instruction::LocalGet(value),
      Instruction::F64Load(mem_arg_f64(0)),
      Instruction::LocalSet(value + 1),
    ]);
  }
  push_lower_field_from_f64_local(instructions, payload_type, dst_addr, value + 1, canonical_bool, codecs);
}

pub(super) fn build_component_variant_lower_fn(
  variant_type: &ComponentAbiType,
  tag_ids: [i32; 2],
  codecs: &ComponentValueCodecs<'_>,
) -> CompiledFn {
  let layout = component_memory_layout(variant_type);
  let payload_offset = component_variant_payload_offset(variant_type);
  let (left, right, left_count, right_count) = match variant_type {
    ComponentAbiType::Option(item) => (&ComponentAbiType::Unit, item.as_ref(), 0usize, 1usize),
    ComponentAbiType::Result(ok, error) => (ok.as_ref(), error.as_ref(), 1usize, 1usize),
    _ => unreachable!("Component variant lower helper requires Option or Result"),
  };
  // params: 0 = internal enum value, 1 = canonical variant address.
  // locals: 2 = logical enum pointer, 3 = payload destination, 4 = internal payload address,
  // 5 = internal payload value, 6 = canonical Bool value.
  let enum_ptr = 2;
  let dst_addr = 3;
  let src_addr = 4;
  let canonical_bool = 6;
  let mut instructions = vec![
    Instruction::LocalGet(0),
    Instruction::I32TruncF64U,
    Instruction::LocalTee(enum_ptr),
    Instruction::F64ConvertI32U,
    Instruction::LocalGet(0),
    Instruction::F64Ne,
    Instruction::If(BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
  ];
  push_checked_alignment(&mut instructions, enum_ptr, 8);
  push_checked_memory_region_const(&mut instructions, enum_ptr, 8);
  push_checked_alignment(&mut instructions, 1, layout.alignment);
  push_checked_memory_region_const(&mut instructions, 1, i64::from(layout.size));
  instructions.extend([
    Instruction::LocalGet(1),
    Instruction::I32Const(payload_offset),
    Instruction::I32Add,
    Instruction::LocalSet(dst_addr),
    Instruction::LocalGet(enum_ptr),
    Instruction::I32Load(mem_arg_i32(4)),
    Instruction::I32Const(tag_ids[0]),
    Instruction::I32Eq,
    Instruction::If(BlockType::Empty),
  ]);
  push_validate_internal_variant_count(&mut instructions, enum_ptr, left_count);
  instructions.extend([
    Instruction::LocalGet(1),
    Instruction::I32Const(0),
    Instruction::I32Store8(mem_arg_byte(0)),
  ]);
  if left_count != 0 {
    push_checked_memory_region_const(&mut instructions, enum_ptr, 16);
    push_lower_variant_payload(&mut instructions, (enum_ptr, dst_addr), left, src_addr, canonical_bool, codecs);
  }
  instructions.extend([
    Instruction::Else,
    Instruction::LocalGet(enum_ptr),
    Instruction::I32Load(mem_arg_i32(4)),
    Instruction::I32Const(tag_ids[1]),
    Instruction::I32Ne,
    Instruction::If(BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
  ]);
  push_validate_internal_variant_count(&mut instructions, enum_ptr, right_count);
  instructions.extend([
    Instruction::LocalGet(1),
    Instruction::I32Const(1),
    Instruction::I32Store8(mem_arg_byte(0)),
  ]);
  if right_count != 0 {
    push_checked_memory_region_const(&mut instructions, enum_ptr, 16);
    push_lower_variant_payload(&mut instructions, (enum_ptr, dst_addr), right, src_addr, canonical_bool, codecs);
  }
  instructions.extend([Instruction::End]);
  CompiledFn {
    export_name: None,
    params: vec![ValType::F64, ValType::I32],
    results: vec![],
    locals: vec![ValType::I32, ValType::I32, ValType::I32, ValType::F64, ValType::I32],
    instructions,
  }
}

pub(super) fn build_component_enum_lift_fn(
  enum_type: &ComponentAbiType,
  tag_ids: &[i32],
  layouts: &[(u16, &StructLayout)],
  enum_tag_id: i32,
  codecs: &ComponentValueCodecs<'_>,
) -> CompiledFn {
  let ComponentAbiType::Enum(enum_type) = enum_type else {
    unreachable!("Component Enum lift helper requires an Enum type")
  };
  let (layout, payload_offset, payload_layouts) = component_enum_layout(enum_type);
  let discriminant_size = component_enum_discriminant_size(enum_type.variants.len());
  let max_payload = enum_type.variants.iter().map(|variant| variant.payload.len()).max().unwrap_or(0);
  let logical_allocation_size = ((max_payload + 2) * 8) as i32;
  let discriminant = 1;
  let raw_base = 2;
  let enum_ptr = 3;
  let src_addr = 4;
  let bool_value = 5;
  let mut instructions = Vec::new();
  push_checked_alignment(&mut instructions, 0, layout.alignment);
  push_checked_memory_region_const(&mut instructions, 0, i64::from(layout.size));
  push_load_enum_discriminant(&mut instructions, discriminant_size, 0, 0);
  instructions.extend([
    Instruction::LocalTee(discriminant),
    Instruction::I32Const(enum_type.variants.len() as i32),
    Instruction::I32GeU,
    Instruction::If(BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
    Instruction::I32Const(logical_allocation_size),
    Instruction::Call(codecs.arena_alloc_index),
    Instruction::LocalTee(raw_base),
    Instruction::I32Const(HEAP_MAGIC),
    Instruction::I32Store(mem_arg_i32(0)),
    Instruction::LocalGet(raw_base),
    Instruction::I32Const(enum_tag_id),
    Instruction::I32Store(mem_arg_i32(4)),
    Instruction::LocalGet(raw_base),
    Instruction::I32Const(8),
    Instruction::I32Add,
    Instruction::LocalSet(enum_ptr),
  ]);
  for (variant_index, (variant, (_, offsets))) in enum_type.variants.iter().zip(payload_layouts).enumerate() {
    instructions.extend([
      Instruction::LocalGet(discriminant),
      Instruction::I32Const(variant_index as i32),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(enum_ptr),
      Instruction::I32Const((i32::from(layouts.get(variant_index).map_or(0, |(id, _)| *id)) << 16) | variant.payload.len() as i32),
      Instruction::I32Store(mem_arg_i32(0)),
      Instruction::LocalGet(enum_ptr),
      Instruction::I32Const(tag_ids[variant_index]),
      Instruction::I32Store(mem_arg_i32(4)),
    ]);
    for (payload_index, (payload_type, field_offset)) in variant.payload.iter().zip(offsets).enumerate() {
      instructions.extend([
        Instruction::LocalGet(0),
        Instruction::I32Const(payload_offset + field_offset),
        Instruction::I32Add,
        Instruction::LocalSet(src_addr),
        Instruction::LocalGet(enum_ptr),
      ]);
      push_lift_element(&mut instructions, payload_type, src_addr, bool_value, codecs);
      if let Some((_, compact)) = layouts.get(variant_index) {
        let field = compact.fields[payload_index];
        if field.kind == StructFieldKind::OptionHeapPtrI32 {
          instructions.extend([
            Instruction::I32TruncF64U,
            Instruction::Call(codecs.option_to_niche_ptr_index),
            Instruction::I32Store(mem_arg_i32(u64::from(field.offset))),
          ]);
        } else {
          push_store_f64_into_compact_struct_field(&mut instructions, field);
        }
      } else {
        push_box_lifted_enum_scalar_if_needed(&mut instructions, payload_type, codecs);
        instructions.push(Instruction::F64Store(mem_arg_f64(((payload_index + 1) * 8) as u64)));
      }
    }
    instructions.push(Instruction::End);
  }
  instructions.extend([Instruction::LocalGet(enum_ptr), Instruction::F64ConvertI32U]);
  CompiledFn {
    export_name: None,
    params: vec![ValType::I32],
    results: vec![ValType::F64],
    locals: vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32, ValType::I32],
    instructions,
  }
}

pub(super) fn build_component_enum_lower_fn(
  enum_type: &ComponentAbiType,
  tag_ids: &[i32],
  codecs: &ComponentValueCodecs<'_>,
) -> CompiledFn {
  let ComponentAbiType::Enum(enum_type) = enum_type else {
    unreachable!("Component Enum lower helper requires an Enum type")
  };
  let (layout, payload_offset, payload_layouts) = component_enum_layout(enum_type);
  let discriminant_size = component_enum_discriminant_size(enum_type.variants.len());
  let enum_ptr = 2;
  let dst_addr = 3;
  let src_addr = 4;
  let value = 5;
  let canonical_bool = 6;
  let matched = 7;
  let layout_id = 8;
  let byte_len_i64 = 9;
  let extracted = 10;
  let mut instructions = vec![
    Instruction::LocalGet(0),
    Instruction::I32TruncF64U,
    Instruction::LocalTee(enum_ptr),
    Instruction::F64ConvertI32U,
    Instruction::LocalGet(0),
    Instruction::F64Ne,
    Instruction::If(BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
  ];
  push_checked_alignment(&mut instructions, enum_ptr, 8);
  push_checked_memory_region_const(&mut instructions, enum_ptr, 8);
  push_checked_alignment(&mut instructions, 1, layout.alignment);
  push_checked_memory_region_const(&mut instructions, 1, i64::from(layout.size));
  for (variant_index, (variant, (_, offsets))) in enum_type.variants.iter().zip(payload_layouts).enumerate() {
    instructions.extend([
      Instruction::LocalGet(enum_ptr),
      Instruction::I32Load(mem_arg_i32(4)),
      Instruction::I32Const(tag_ids[variant_index]),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
    ]);
    push_validate_internal_variant_count(&mut instructions, enum_ptr, variant.payload.len());
    if codecs.enum_layouts.max_layout_id == 0 || variant.payload.is_empty() {
      push_checked_memory_region_const(&mut instructions, enum_ptr, ((variant.payload.len() + 1) * 8) as i64);
    } else {
      instructions.extend([
        Instruction::LocalGet(enum_ptr),
        Instruction::I32Load16U(mem_arg_i16(2)),
        Instruction::LocalTee(layout_id),
        Instruction::I32Eqz,
        Instruction::If(BlockType::Result(ValType::I64)),
        Instruction::I64Const(((variant.payload.len() + 1) * 8) as i64),
        Instruction::Else,
        Instruction::LocalGet(layout_id),
        Instruction::I32Const(codecs.enum_layouts.max_layout_id as i32),
        Instruction::I32GtU,
        Instruction::If(BlockType::Empty),
        Instruction::Unreachable,
        Instruction::End,
        Instruction::I32Const(codecs.enum_layouts.desc_table_base),
        Instruction::LocalGet(layout_id),
        Instruction::I32Const(12),
        Instruction::I32Mul,
        Instruction::I32Add,
        Instruction::I32Load(mem_arg_i32(0)),
        Instruction::I64ExtendI32U,
        Instruction::End,
        Instruction::LocalSet(byte_len_i64),
      ]);
      push_checked_memory_region(&mut instructions, enum_ptr, byte_len_i64);
    }
    instructions.extend([Instruction::I32Const(1), Instruction::LocalSet(matched), Instruction::LocalGet(1)]);
    instructions.push(Instruction::I32Const(variant_index as i32));
    instructions.push(match discriminant_size {
      1 => Instruction::I32Store8(mem_arg_byte(0)),
      2 => Instruction::I32Store16(mem_arg_byte(0)),
      4 => Instruction::I32Store(mem_arg_i32(0)),
      _ => unreachable!("Component Enum discriminant size must be 1, 2, or 4"),
    });
    for (payload_index, (payload_type, field_offset)) in variant.payload.iter().zip(offsets).enumerate() {
      instructions.extend([
        Instruction::LocalGet(1),
        Instruction::I32Const(payload_offset + field_offset),
        Instruction::I32Add,
        Instruction::LocalSet(dst_addr),
      ]);
      if codecs.enum_layouts.max_layout_id > 0 {
        instructions.extend([
          Instruction::LocalGet(layout_id),
          Instruction::I32Eqz,
          Instruction::If(BlockType::Result(ValType::F64)),
          Instruction::LocalGet(enum_ptr),
          Instruction::F64Load(mem_arg_f64(((payload_index + 1) * 8) as u64)),
          Instruction::Else,
          Instruction::LocalGet(enum_ptr),
          Instruction::I32Const(payload_index as i32),
          Instruction::Call(codecs.enum_load_payload_index),
          Instruction::End,
          Instruction::LocalSet(value),
        ]);
        push_unbox_lowered_enum_scalar_if_needed(&mut instructions, payload_type, value, extracted, codecs);
        push_lower_field_from_f64_local(&mut instructions, payload_type, dst_addr, value, canonical_bool, codecs);
      } else {
        instructions.extend([
          Instruction::LocalGet(enum_ptr),
          Instruction::I32Const(((payload_index + 1) * 8) as i32),
          Instruction::I32Add,
          Instruction::LocalSet(src_addr),
        ]);
        if !matches!(payload_type, ComponentAbiType::Unit) {
          instructions.extend([
            Instruction::LocalGet(src_addr),
            Instruction::F64Load(mem_arg_f64(0)),
            Instruction::LocalSet(value),
          ]);
          push_unbox_lowered_enum_scalar_if_needed(&mut instructions, payload_type, value, extracted, codecs);
        }
        push_lower_field_from_f64_local(&mut instructions, payload_type, dst_addr, value, canonical_bool, codecs);
      }
    }
    instructions.push(Instruction::End);
  }
  instructions.extend([
    Instruction::LocalGet(matched),
    Instruction::I32Eqz,
    Instruction::If(BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
  ]);
  CompiledFn {
    export_name: None,
    params: vec![ValType::F64, ValType::I32],
    results: vec![],
    locals: vec![
      ValType::I32,
      ValType::I32,
      ValType::I32,
      ValType::F64,
      ValType::I32,
      ValType::I32,
      ValType::I32,
      ValType::I64,
      ValType::F64,
    ],
    instructions,
  }
}
