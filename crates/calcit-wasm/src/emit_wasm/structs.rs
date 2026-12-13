use super::*;
use std::collections::BTreeSet;

pub(super) fn component_struct_identity(record: &ComponentStructType) -> StructIdentity {
  let mut fields = vec![String::new(); record.fields.len()];
  for field in &record.fields {
    if let Some(slot) = fields.get_mut(field.internal_index) {
      slot.clone_from(&field.name);
    }
  }
  StructIdentity {
    name: record.tag.clone(),
    definition: (record.id != record.tag).then(|| record.id.clone()),
    fields,
  }
}

/// The same immutable identity components used by native Struct value equality.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct StructIdentity {
  pub name: String,
  pub definition: Option<String>,
  pub fields: Vec<String>,
}

impl From<&CalcitStructDef> for StructIdentity {
  fn from(definition: &CalcitStructDef) -> Self {
    Self {
      name: definition.name.ref_str().to_owned(),
      definition: definition.definition_ref.as_ref().map(ToString::to_string),
      fields: definition.fields.iter().map(|field| field.ref_str().to_owned()).collect(),
    }
  }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub(super) enum StructFieldKind {
  BoxedF64 = 0,
  BoolU8 = 1,
  TagU32 = 2,
  UnitZero = 3,
  Int8 = 4,
  UInt8 = 5,
  Int16 = 6,
  UInt16 = 7,
  Int32 = 8,
  UInt32 = 9,
  Int64 = 10,
  UInt64 = 11,
  HeapPtrI32 = 12,
  OptionHeapPtrI32 = 13,
  ScalarF64 = 14,
}

fn is_option_enum_def(enum_def: &CalcitEnumDef) -> bool {
  enum_def.definition_ref().is_some_and(|r| r.as_ref() == "calcit.core/Option")
}

fn is_non_null_heap_ptr_type(annotation: &Arc<CalcitTypeAnnotation>) -> bool {
  let expanded = expand_wasm_value_type(annotation);
  match expanded.as_ref() {
    CalcitTypeAnnotation::String
    | CalcitTypeAnnotation::Buffer
    | CalcitTypeAnnotation::List(_)
    | CalcitTypeAnnotation::Tuple(_)
    | CalcitTypeAnnotation::Set(_)
    | CalcitTypeAnnotation::Map(_, _)
    | CalcitTypeAnnotation::Struct(_, _)
    | CalcitTypeAnnotation::StructValue(_)
    | CalcitTypeAnnotation::AnonymousEnum
    | CalcitTypeAnnotation::Any
    | CalcitTypeAnnotation::DynTrait(_)
    | CalcitTypeAnnotation::Fn(_)
    | CalcitTypeAnnotation::DynFn
    | CalcitTypeAnnotation::BufList => true,
    CalcitTypeAnnotation::Enum(enum_def, _) | CalcitTypeAnnotation::EnumValue(enum_def) => !is_option_enum_def(enum_def),
    CalcitTypeAnnotation::TypeRef(_, _) => {
      if expanded.is_option_type() || expanded.resolve_to_union().is_some() {
        return false;
      }
      if expanded.resolve_to_struct().is_some() {
        return true;
      }
      expanded.resolve_to_enum().is_some_and(|enum_def| !is_option_enum_def(&enum_def))
    }
    _ => false,
  }
}

/// Extract inner `T` when `annotation` is `Option<T>` eligible for null-pointer niche optimization.
pub(super) fn option_niche_inner(annotation: &Arc<CalcitTypeAnnotation>) -> Option<Arc<CalcitTypeAnnotation>> {
  let expanded = expand_wasm_value_type(annotation);
  let inner = match expanded.as_ref() {
    CalcitTypeAnnotation::TypeRef(name, args) if args.len() == 1 => {
      let name = name.trim_start_matches('\'').trim_start_matches(':');
      matches!(name, "Option" | "calcit.core/Option").then(|| args[0].clone())
    }
    CalcitTypeAnnotation::Enum(enum_def, args) if args.len() == 1 && is_option_enum_def(enum_def) => Some(args[0].clone()),
    _ => None,
  }?;
  is_non_null_heap_ptr_type(&inner).then_some(inner)
}

pub(super) fn qualify_for_definition_ref(
  annotation: &Arc<CalcitTypeAnnotation>,
  definition_ref: Option<&str>,
) -> Arc<CalcitTypeAnnotation> {
  match definition_ref.and_then(|r| r.rsplit_once('/')) {
    Some((ns, _)) => calcit_core::calcit::type_refs::qualify_namespace_type_refs(annotation.clone(), ns),
    None => annotation.clone(),
  }
}

impl StructFieldKind {
  pub(super) fn byte_size(self) -> u32 {
    match self {
      Self::UnitZero => 0,
      Self::BoolU8 | Self::Int8 | Self::UInt8 => 1,
      Self::Int16 | Self::UInt16 => 2,
      Self::TagU32 | Self::Int32 | Self::UInt32 | Self::HeapPtrI32 | Self::OptionHeapPtrI32 => 4,
      Self::BoxedF64 | Self::ScalarF64 | Self::Int64 | Self::UInt64 => 8,
    }
  }

  pub(super) fn align(self) -> u32 {
    self.byte_size().max(1)
  }

  pub(super) fn from_type_annotation(annotation: &Arc<CalcitTypeAnnotation>) -> Self {
    if option_niche_inner(annotation).is_some() {
      return Self::OptionHeapPtrI32;
    }
    let expanded = expand_wasm_value_type(annotation);
    match expanded.as_ref() {
      CalcitTypeAnnotation::Number => Self::ScalarF64,
      CalcitTypeAnnotation::Bool => Self::BoolU8,
      CalcitTypeAnnotation::Tag => Self::TagU32,
      CalcitTypeAnnotation::Unit => Self::UnitZero,
      CalcitTypeAnnotation::Numeric(refinement) => match refinement {
        CalcitNumericRefinement::Int8 => Self::Int8,
        CalcitNumericRefinement::UInt8 => Self::UInt8,
        CalcitNumericRefinement::Int16 => Self::Int16,
        CalcitNumericRefinement::UInt16 => Self::UInt16,
        CalcitNumericRefinement::Int32 => Self::Int32,
        CalcitNumericRefinement::UInt32 | CalcitNumericRefinement::Char => Self::UInt32,
        CalcitNumericRefinement::Int64 => Self::Int64,
        CalcitNumericRefinement::UInt64 => Self::UInt64,
        CalcitNumericRefinement::Float32 | CalcitNumericRefinement::Float64 => Self::ScalarF64,
      },
      CalcitTypeAnnotation::String
      | CalcitTypeAnnotation::Buffer
      | CalcitTypeAnnotation::List(_)
      | CalcitTypeAnnotation::Tuple(_)
      | CalcitTypeAnnotation::Set(_)
      | CalcitTypeAnnotation::Map(_, _)
      | CalcitTypeAnnotation::Struct(_, _)
      | CalcitTypeAnnotation::StructValue(_)
      | CalcitTypeAnnotation::Enum(_, _)
      | CalcitTypeAnnotation::EnumValue(_)
      | CalcitTypeAnnotation::AnonymousEnum
      | CalcitTypeAnnotation::Any
      | CalcitTypeAnnotation::DynTrait(_)
      | CalcitTypeAnnotation::Fn(_)
      | CalcitTypeAnnotation::DynFn
      | CalcitTypeAnnotation::BufList => Self::HeapPtrI32,
      CalcitTypeAnnotation::TypeRef(_, _)
        if expanded.resolve_to_struct().is_some() || expanded.resolve_to_enum().is_some() || expanded.is_option_type() =>
      {
        Self::HeapPtrI32
      }
      _ => Self::BoxedF64,
    }
  }

  pub(super) fn from_component_type(value_type: &ComponentAbiType) -> Self {
    match value_type {
      ComponentAbiType::Unit => Self::UnitZero,
      ComponentAbiType::Bool => Self::BoolU8,
      ComponentAbiType::Char => Self::UInt32,
      ComponentAbiType::Number => Self::ScalarF64,
      ComponentAbiType::Numeric(refinement) => match refinement {
        CalcitNumericRefinement::Int8 => Self::Int8,
        CalcitNumericRefinement::UInt8 => Self::UInt8,
        CalcitNumericRefinement::Int16 => Self::Int16,
        CalcitNumericRefinement::UInt16 => Self::UInt16,
        CalcitNumericRefinement::Int32 => Self::Int32,
        CalcitNumericRefinement::UInt32 | CalcitNumericRefinement::Char => Self::UInt32,
        CalcitNumericRefinement::Int64 => Self::Int64,
        CalcitNumericRefinement::UInt64 => Self::UInt64,
        CalcitNumericRefinement::Float32 | CalcitNumericRefinement::Float64 => Self::ScalarF64,
      },
      ComponentAbiType::Option(inner)
        if matches!(
          inner.as_ref(),
          ComponentAbiType::Buffer
            | ComponentAbiType::String
            | ComponentAbiType::List(_)
            | ComponentAbiType::Tuple(_)
            | ComponentAbiType::Result(_, _)
            | ComponentAbiType::Struct(_)
            | ComponentAbiType::Enum(_)
        ) =>
      {
        Self::OptionHeapPtrI32
      }
      ComponentAbiType::Buffer
      | ComponentAbiType::String
      | ComponentAbiType::List(_)
      | ComponentAbiType::Tuple(_)
      | ComponentAbiType::Option(_)
      | ComponentAbiType::Result(_, _)
      | ComponentAbiType::Struct(_)
      | ComponentAbiType::Enum(_) => Self::HeapPtrI32,
    }
  }

  pub(super) fn native_repr(self) -> NativeValRepr {
    match self {
      Self::BoxedF64 | Self::OptionHeapPtrI32 | Self::ScalarF64 => NativeValRepr::F64,
      Self::BoolU8 => NativeValRepr::BoolI32,
      Self::TagU32 => NativeValRepr::TagI32,
      Self::UnitZero => NativeValRepr::UnitI32,
      Self::Int8 | Self::Int16 | Self::Int32 => NativeValRepr::Int32S,
      Self::UInt8 | Self::UInt16 | Self::UInt32 => NativeValRepr::UInt32,
      Self::Int64 => NativeValRepr::Int64S,
      Self::UInt64 => NativeValRepr::UInt64,
      Self::HeapPtrI32 => NativeValRepr::HeapPtrI32,
    }
  }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct StructFieldLayout {
  pub offset: u32,
  pub kind: StructFieldKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct StructLayout {
  pub payload_bytes: u32,
  pub fields: Vec<StructFieldLayout>,
}

impl StructLayout {
  /// Pack fields after the 8-byte `[count:u32 @ 0][layout_id:u32 @ 4]` header,
  /// ordered by descending natural alignment (tie-breaking on logical index)
  /// and padded up to an 8-byte allocation multiple.
  pub(super) fn compute(kinds: &[StructFieldKind]) -> Result<Self, String> {
    Self::compute_with_offset_limit(kinds, u32::from(u16::MAX))
  }

  fn compute_with_offset_limit(kinds: &[StructFieldKind], max_offset: u32) -> Result<Self, String> {
    let mut order: Vec<usize> = (0..kinds.len()).collect();
    order.sort_by(|&a, &b| kinds[b].align().cmp(&kinds[a].align()).then_with(|| a.cmp(&b)));
    let mut offsets = vec![0u32; kinds.len()];
    let mut cursor = 8u32;
    for idx in order {
      let kind = kinds[idx];
      let align = kind.align();
      let size = kind.byte_size();
      cursor = (cursor + align - 1) & !(align - 1);
      if size > 0 && cursor > max_offset {
        return Err("Struct layout offset exceeds metadata range".into());
      }
      offsets[idx] = if size == 0 { 0 } else { cursor };
      cursor = cursor
        .checked_add(size)
        .ok_or_else(|| "Struct layout size overflowed u32".to_owned())?;
    }
    let payload_bytes = cursor.max(8).checked_add(7).ok_or("Struct size overflowed u32")? & !7;
    let fields = kinds
      .iter()
      .zip(offsets)
      .map(|(&kind, offset)| StructFieldLayout { offset, kind })
      .collect();
    Ok(Self { payload_bytes, fields })
  }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BoxedF64Fallback {
  None,
  NilOnly,
  NilOrTag,
  NullableNumber,
}

impl BoxedF64Fallback {
  pub(super) fn from_type_annotation(annotation: &Arc<CalcitTypeAnnotation>) -> Self {
    let expanded = expand_wasm_value_type(annotation);
    match expanded.as_ref() {
      CalcitTypeAnnotation::Nil => Self::NilOnly,
      CalcitTypeAnnotation::Nullable(inner, _) => {
        let inner = expand_wasm_value_type(inner);
        match inner.as_ref() {
          CalcitTypeAnnotation::Nil => Self::NilOnly,
          CalcitTypeAnnotation::Tag => Self::NilOrTag,
          CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_) => Self::NullableNumber,
          _ if ContainerSlotKind::from_type_annotation(&inner) == ContainerSlotKind::ExactHeapPtr => Self::NilOnly,
          _ => Self::None,
        }
      }
      _ => Self::None,
    }
  }
}

#[derive(Clone, Default)]
pub(super) struct StructLayouts {
  pub ids: BTreeMap<StructIdentity, u32>,
  pub names: BTreeMap<u32, u32>,
  pub field_tags: HashMap<u32, Vec<u32>>,
  pub field_slot_kinds: HashMap<u32, Vec<ContainerSlotKind>>,
  pub field_boxed_fallbacks: HashMap<u32, Vec<BoxedF64Fallback>>,
  pub layouts: HashMap<u32, StructLayout>,
  pub desc_table_base: i32,
  pub max_layout_id: u32,
}

// A four-byte descriptor can address the full u16-count enum payload.
const OPEN_ENUM_FIELD_FLAG: u32 = 1 << 31;
pub(super) const STRUCT_FIELD_META_STRIDE: i32 = 4;
pub(super) const STRUCT_FIELD_OFFSET_MASK: i32 = 0x00FF_FFFF;
pub(super) const STRUCT_FIELD_KIND_SHIFT: i32 = 24;
pub(super) const STRUCT_FIELD_KIND_MASK: i32 = 0x7F;

pub(super) fn push_load_struct_field_meta(out: &mut Vec<Instruction<'static>>, meta_ptr_local: u32, index_local: u32) {
  out.extend([
    Instruction::LocalGet(meta_ptr_local),
    Instruction::LocalGet(index_local),
    Instruction::I32Const(STRUCT_FIELD_META_STRIDE),
    Instruction::I32Mul,
    Instruction::I32Add,
    Instruction::I32Load(mem_arg_i32(0)),
  ]);
}

pub(super) fn push_extract_struct_field_offset(out: &mut Vec<Instruction<'static>>, packed_local: u32) {
  out.extend([
    Instruction::LocalGet(packed_local),
    Instruction::I32Const(STRUCT_FIELD_OFFSET_MASK),
    Instruction::I32And,
  ]);
}

pub(super) fn push_extract_struct_field_kind(out: &mut Vec<Instruction<'static>>, packed_local: u32) {
  out.extend([
    Instruction::LocalGet(packed_local),
    Instruction::I32Const(STRUCT_FIELD_KIND_SHIFT),
    Instruction::I32ShrU,
    Instruction::I32Const(STRUCT_FIELD_KIND_MASK),
    Instruction::I32And,
  ]);
}

impl StructLayouts {
  pub fn id(&self, definition: &CalcitStructDef) -> Result<u32, String> {
    self.ids.get(&StructIdentity::from(definition)).copied().ok_or_else(|| {
      format!(
        "E_WASM_STRUCT_IDENTITY: unregistered Struct definition {:?}",
        definition.definition_ref
      )
    })
  }

  pub fn layout_by_id(&self, id: u32) -> Result<&StructLayout, String> {
    self
      .layouts
      .get(&id)
      .ok_or_else(|| format!("E_WASM_STRUCT_IDENTITY: missing Struct layout for id {id}"))
  }

  /// Serialize static Struct layout descriptors and per-field metadata into the
  /// read-only static data segment, maintaining 8-byte heap alignment at end.
  pub fn serialize_descriptor_table(&mut self, data_segment: &mut Vec<u8>, heap_start: &mut i32) {
    let max_id = self.ids.values().copied().max().unwrap_or(0);
    self.max_layout_id = max_id;
    self.desc_table_base = serialize_layout_descriptor_table(max_id, &self.layouts, None, data_segment, heap_start);
  }
}

fn serialize_layout_descriptor_table(
  max_id: u32,
  layouts: &HashMap<u32, StructLayout>,
  open_fields: Option<&HashSet<(u32, usize)>>,
  data_segment: &mut Vec<u8>,
  heap_start: &mut i32,
) -> i32 {
  if max_id == 0 {
    while !data_segment.len().is_multiple_of(8) {
      data_segment.push(0);
    }
    *heap_start = HEAP_BASE + data_segment.len() as i32;
    return 0;
  }
  let mut entries = Vec::with_capacity(max_id as usize + 1);
  entries.push((8u32, 0u32, 0u32));
  for id in 1..=max_id {
    let Some(layout) = layouts.get(&id) else {
      entries.push((8, 0, 0));
      continue;
    };
    if layout.fields.is_empty() {
      entries.push((layout.payload_bytes, 0, 0));
    } else {
      while !data_segment.len().is_multiple_of(4) {
        data_segment.push(0);
      }
      let meta_ptr = (HEAP_BASE + data_segment.len() as i32) as u32;
      for (index, field) in layout.fields.iter().enumerate() {
        let open = open_fields.is_some_and(|fields| fields.contains(&(id, index)));
        let packed = (u32::from(open) * OPEN_ENUM_FIELD_FLAG) | field.offset | (u32::from(field.kind as u8) << STRUCT_FIELD_KIND_SHIFT);
        data_segment.extend_from_slice(&packed.to_le_bytes());
      }
      entries.push((layout.payload_bytes, layout.fields.len() as u32, meta_ptr));
    }
  }
  while !data_segment.len().is_multiple_of(4) {
    data_segment.push(0);
  }
  let desc_table_base = HEAP_BASE + data_segment.len() as i32;
  for (payload_bytes, field_count, meta_ptr) in entries {
    data_segment.extend_from_slice(&payload_bytes.to_le_bytes());
    data_segment.extend_from_slice(&field_count.to_le_bytes());
    data_segment.extend_from_slice(&meta_ptr.to_le_bytes());
  }
  while !data_segment.len().is_multiple_of(8) {
    data_segment.push(0);
  }
  *heap_start = HEAP_BASE + data_segment.len() as i32;
  desc_table_base
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct EnumVariantIdentity {
  pub enum_identity: String,
  pub variant_tag: String,
  pub payload_count: usize,
}

#[derive(Clone, Default)]
pub(super) struct EnumLayouts {
  pub identity_table: Option<i32>,
  flat_ids: HashMap<u32, u32>,
  open_fields: HashSet<(u32, usize)>,
  pub ids: BTreeMap<EnumVariantIdentity, u32>,
  pub layouts: HashMap<u32, StructLayout>,
  pub desc_table_base: i32,
  pub max_layout_id: u32,
}

impl EnumLayouts {
  pub fn serialize_identities(&mut self, tags: &HashMap<String, u32>, data: &mut Vec<u8>, heap_start: &mut i32) -> Result<(), String> {
    let mut identities = vec![0u32; self.max_layout_id as usize + 1];
    for (key, id) in &self.ids {
      let identity = *tags
        .get(&key.enum_identity)
        .ok_or_else(|| format!("missing enum definition identity: {}", key.enum_identity))?;
      identities[*id as usize] = identity;
      if let Some(&flat) = self.flat_ids.get(id) {
        identities[flat as usize] = identity;
      }
    }
    self.identity_table = Some(HEAP_BASE + data.len() as i32);
    for (id, identity) in identities.into_iter().enumerate() {
      data.extend_from_slice(&identity.to_le_bytes());
      data.extend_from_slice(&self.flat_ids.get(&(id as u32)).copied().unwrap_or(id as u32).to_le_bytes());
    }
    data.resize(data.len().next_multiple_of(8), 0);
    *heap_start = HEAP_BASE + data.len() as i32;
    Ok(())
  }

  pub fn get_for_def(&self, enum_def: &CalcitEnumDef, variant_tag: &str, payload_count: usize) -> Option<(u16, &StructLayout)> {
    let key = EnumVariantIdentity {
      enum_identity: enum_identity_tag(enum_def),
      variant_tag: variant_tag.to_owned(),
      payload_count,
    };
    let &id = self.ids.get(&key)?;
    let layout = self.layouts.get(&id)?;
    u16::try_from(id).ok().map(|id_u16| (id_u16, layout))
  }

  /// Serialize static compact enum variant layout descriptors into the read-only
  /// data segment, maintaining 8-byte heap alignment at end.
  pub fn serialize_descriptor_table(&mut self, data_segment: &mut Vec<u8>, heap_start: &mut i32) {
    let max_id = self.layouts.keys().copied().max().unwrap_or(0);
    self.max_layout_id = max_id;
    self.desc_table_base = serialize_layout_descriptor_table(max_id, &self.layouts, Some(&self.open_fields), data_segment, heap_start);
  }
}

pub(super) fn collect_struct_layouts(
  program_data: &program::CompiledProgram,
  fn_defs: &[(String, String, CalcitFnArgs, Vec<Calcit>)],
  extra_exprs: &[Calcit],
  component_types: &[ComponentAbiType],
  tags: &HashMap<String, u32>,
  reachable_defs: Option<&HashSet<(String, String)>>,
) -> Result<StructLayouts, String> {
  type StructFieldEntries = (Vec<StructFieldKind>, Vec<ContainerSlotKind>, Vec<BoxedF64Fallback>);

  fn record_kinds(
    identity: StructIdentity,
    (kinds, slot_kinds, boxed_fallbacks): StructFieldEntries,
    field_kinds: &mut BTreeMap<StructIdentity, StructFieldEntries>,
  ) {
    match field_kinds.get_mut(&identity) {
      Some((existing_kinds, existing_slots, existing_fallbacks)) if existing_kinds.len() == kinds.len() => {
        for (((slot, candidate), (slot_kind, cand_slot_kind)), (fallback, cand_fallback)) in existing_kinds
          .iter_mut()
          .zip(kinds)
          .zip(existing_slots.iter_mut().zip(slot_kinds))
          .zip(existing_fallbacks.iter_mut().zip(boxed_fallbacks))
        {
          if *slot != candidate {
            *slot = StructFieldKind::BoxedF64;
            *slot_kind = ContainerSlotKind::DynamicBoxed;
            *fallback = BoxedF64Fallback::None;
          } else {
            *slot_kind = slot_kind.join(cand_slot_kind);
            if *fallback != cand_fallback {
              *fallback = BoxedF64Fallback::None;
            }
          }
        }
      }
      Some(_) => {}
      None => {
        field_kinds.insert(identity, (kinds, slot_kinds, boxed_fallbacks));
      }
    }
  }

  fn kinds_from_struct_def(definition: &CalcitStructDef) -> StructFieldEntries {
    if definition.field_types.len() == definition.fields.len() {
      let def_ref = definition.definition_ref.as_deref();
      let mut kinds = Vec::with_capacity(definition.fields.len());
      let mut slot_kinds = Vec::with_capacity(definition.fields.len());
      let mut boxed_fallbacks = Vec::with_capacity(definition.fields.len());
      for ty in definition.field_types.iter() {
        let qualified = qualify_for_definition_ref(ty, def_ref);
        let field_kind = StructFieldKind::from_type_annotation(&qualified);
        let slot_kind = match field_kind {
          StructFieldKind::HeapPtrI32 | StructFieldKind::OptionHeapPtrI32 => ContainerSlotKind::ExactHeapPtr,
          StructFieldKind::BoxedF64 => ContainerSlotKind::from_type_annotation(&qualified),
          _ => ContainerSlotKind::PureScalar,
        };
        let fallback = if field_kind == StructFieldKind::BoxedF64 {
          BoxedF64Fallback::from_type_annotation(&qualified)
        } else {
          BoxedF64Fallback::None
        };
        kinds.push(field_kind);
        slot_kinds.push(slot_kind);
        boxed_fallbacks.push(fallback);
      }
      (kinds, slot_kinds, boxed_fallbacks)
    } else {
      (
        vec![StructFieldKind::BoxedF64; definition.fields.len()],
        vec![ContainerSlotKind::DynamicBoxed; definition.fields.len()],
        vec![BoxedF64Fallback::None; definition.fields.len()],
      )
    }
  }

  fn visit(expression: &Calcit, field_kinds: &mut BTreeMap<StructIdentity, StructFieldEntries>) {
    if let Some(graph) = DataShapeGraph::from_calcit_handle(expression) {
      for node in &graph.nodes {
        if let DataShapeNode::Struct { nominal, .. } = node {
          record_kinds(StructIdentity::from(nominal.as_ref()), kinds_from_struct_def(nominal), field_kinds);
        }
      }
    }
    match expression {
      Calcit::StructDef(definition) => {
        record_kinds(
          StructIdentity::from(definition.as_ref()),
          kinds_from_struct_def(definition.as_ref()),
          field_kinds,
        );
      }
      Calcit::Import(_) => {
        if let Ok(definition) = resolve_struct_ref(expression) {
          record_kinds(StructIdentity::from(&definition), kinds_from_struct_def(&definition), field_kinds);
        }
      }
      Calcit::List(items) => {
        for item in items.iter() {
          visit(item, field_kinds);
        }
      }
      Calcit::Fn { info, .. } => {
        for item in &info.body {
          visit(item, field_kinds);
        }
      }
      _ => {}
    }
  }
  let mut field_kinds: BTreeMap<StructIdentity, StructFieldEntries> = BTreeMap::new();
  for (_, _, _, body) in fn_defs {
    for expression in body {
      visit(expression, &mut field_kinds);
    }
  }
  for expression in extra_exprs {
    visit(expression, &mut field_kinds);
  }
  for ns in super::deterministic_namespace_order(program_data, None) {
    let Some(file) = program_data.get(ns.as_str()) else {
      continue;
    };
    for (name, compiled) in super::deterministic_definition_order(file) {
      if let Some(reachable) = reachable_defs
        && !reachable.contains(&(ns.clone(), name.to_string()))
      {
        continue;
      }
      if let Some(Calcit::StructDef(definition)) = program::lookup_runtime_ready(&ns, name) {
        record_kinds(
          StructIdentity::from(definition.as_ref()),
          kinds_from_struct_def(definition.as_ref()),
          &mut field_kinds,
        );
      }
      for expression in [&compiled.preprocessed_code, &compiled.codegen_form] {
        visit(expression, &mut field_kinds);
      }
    }
  }
  // Register compiled `defstruct` declarations (such as `calcit.core/HttpRequest`) that are only
  // consumed through Component / WASI HTTP boundaries without a source constructor call.
  // Done with `or_insert_with` after `visit` so raw un-preprocessed declarations never widen compact structs.
  for ns in super::deterministic_namespace_order(program_data, None) {
    let Some(file) = program_data.get(ns.as_str()) else {
      continue;
    };
    for (name, compiled) in super::deterministic_definition_order(file) {
      if let Some(reachable) = reachable_defs
        && !reachable.contains(&(ns.clone(), name.to_string()))
      {
        continue;
      }
      for expression in [&compiled.preprocessed_code, &compiled.codegen_form] {
        let resolved = match expression {
          Calcit::StructDef(def) => Some(def.as_ref().clone()),
          _ => {
            try_parse_defrecord_form(expression).or_else(|| {
              match calcit_core::calcit::type_annotation::resolve_type_def_from_code(expression) {
                Some(Calcit::StructDef(def)) => Some(def.as_ref().clone()),
                _ => None,
              }
            })
          }
        };
        if let Some(definition) = resolved {
          let definition = if definition.definition_ref.is_some() {
            definition
          } else {
            definition.with_definition_ref(&ns, name)
          };
          field_kinds
            .entry(StructIdentity::from(&definition))
            .or_insert_with(|| kinds_from_struct_def(&definition));
        }
      }
    }
  }
  for ty in component_types {
    if let ComponentAbiType::Struct(record) = ty {
      let identity = component_struct_identity(record);
      field_kinds.entry(identity).or_insert_with(|| {
        let mut kinds = vec![StructFieldKind::BoxedF64; record.fields.len()];
        let mut slot_kinds = vec![ContainerSlotKind::DynamicBoxed; record.fields.len()];
        for field in &record.fields {
          let field_ty = &field.value_type;
          let field_kind = StructFieldKind::from_component_type(field_ty);
          let slot_kind = match field_ty {
            ComponentAbiType::Bool
            | ComponentAbiType::Char
            | ComponentAbiType::Unit
            | ComponentAbiType::Number
            | ComponentAbiType::Numeric(_) => ContainerSlotKind::PureScalar,
            _ => ContainerSlotKind::ExactHeapPtr,
          };
          kinds[field.internal_index] = field_kind;
          slot_kinds[field.internal_index] = slot_kind;
        }
        let boxed_fallbacks = vec![BoxedF64Fallback::None; kinds.len()];
        (kinds, slot_kinds, boxed_fallbacks)
      });
    }
  }
  let mut layouts = StructLayouts::default();
  for (index, (identity, (kinds, slot_kinds, boxed_fallbacks))) in field_kinds.into_iter().enumerate() {
    let id = (index + 1) as u32;
    let tag = *tags
      .get(&identity.name)
      .ok_or_else(|| format!("missing Struct name tag {}", identity.name))?;
    let fields = identity
      .fields
      .iter()
      .map(|field| tags.get(field).copied().ok_or_else(|| format!("missing Struct field tag {field}")))
      .collect::<Result<Vec<_>, _>>()?;
    let layout = StructLayout::compute(&kinds)?;
    layouts.names.insert(id, tag);
    layouts.field_tags.insert(id, fields);
    layouts.field_slot_kinds.insert(id, slot_kinds);
    layouts.field_boxed_fallbacks.insert(id, boxed_fallbacks);
    layouts.layouts.insert(id, layout);
    layouts.ids.insert(identity, id);
  }
  Ok(layouts)
}

pub(super) fn collect_enum_layouts(
  program_data: &program::CompiledProgram,
  fn_defs: &[(String, String, CalcitFnArgs, Vec<Calcit>)],
  extra_exprs: &[Calcit],
  reachable_defs: Option<&HashSet<(String, String)>>,
  reflect: bool,
) -> Result<EnumLayouts, String> {
  fn register_enum(
    enum_def: &CalcitEnumDef,
    variant_kinds: &mut BTreeMap<EnumVariantIdentity, Vec<(StructFieldKind, bool)>>,
    reflect: bool,
  ) {
    let enum_identity = enum_identity_tag(enum_def);
    let def_ref = enum_def.definition_ref().map(|r| r.as_ref());
    for variant in enum_def.variants() {
      let payloads = variant.payload_types();
      let has_bool_slot = payloads.iter().any(|ty| {
        matches!(
          expand_wasm_value_type(ty).as_ref(),
          CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Bool
        )
      });
      if !reflect
        && (payloads.is_empty()
          || (!has_bool_slot && (!enum_def.generics().is_empty() || payloads.iter().any(|t| t.contains_type_var()))))
      {
        continue;
      }
      let kinds: Vec<(StructFieldKind, bool)> = payloads
        .iter()
        .map(|ty| {
          let qualified = qualify_for_definition_ref(ty, def_ref);
          (
            StructFieldKind::from_type_annotation(&qualified),
            matches!(qualified.as_ref(), CalcitTypeAnnotation::Dynamic),
          )
        })
        .collect();
      let identity = EnumVariantIdentity {
        enum_identity: enum_identity.clone(),
        variant_tag: variant.tag.ref_str().to_owned(),
        payload_count: payloads.len(),
      };
      match variant_kinds.get_mut(&identity) {
        Some(existing) if existing.len() == kinds.len() => {
          for (slot, candidate) in existing.iter_mut().zip(kinds) {
            if *slot != candidate {
              *slot = (StructFieldKind::BoxedF64, slot.1 && candidate.1);
            }
          }
        }
        Some(_) => {}
        None => {
          variant_kinds.insert(identity, kinds);
        }
      }
    }
  }

  fn visit(expression: &Calcit, variant_kinds: &mut BTreeMap<EnumVariantIdentity, Vec<(StructFieldKind, bool)>>, reflect: bool) {
    if let Some(graph) = DataShapeGraph::from_calcit_handle(expression) {
      for node in &graph.nodes {
        if let DataShapeNode::Enum { nominal, .. } = node {
          register_enum(nominal, variant_kinds, reflect);
        }
      }
    }
    match expression {
      Calcit::EnumDef(enum_def) => register_enum(enum_def, variant_kinds, reflect),
      Calcit::Import(_) => {
        if let Ok(enum_def) = resolve_enum_ref(expression) {
          register_enum(&enum_def, variant_kinds, reflect);
        }
      }
      Calcit::List(items) => {
        for item in items.iter() {
          visit(item, variant_kinds, reflect);
        }
      }
      Calcit::Fn { info, .. } => {
        for item in &info.body {
          visit(item, variant_kinds, reflect);
        }
      }
      _ => {}
    }
  }

  let mut variant_kinds: BTreeMap<EnumVariantIdentity, Vec<(StructFieldKind, bool)>> = BTreeMap::new();
  for (_, _, _, body) in fn_defs {
    for expression in body {
      visit(expression, &mut variant_kinds, reflect);
    }
  }
  for expression in extra_exprs {
    visit(expression, &mut variant_kinds, reflect);
  }
  for ns in super::deterministic_namespace_order(program_data, None) {
    let Some(file) = program_data.get(ns.as_str()) else {
      continue;
    };
    for (name, compiled) in super::deterministic_definition_order(file) {
      if let Some(reachable) = reachable_defs
        && !reachable.contains(&(ns.clone(), name.to_string()))
      {
        continue;
      }
      if let Some(Calcit::EnumDef(enum_def)) = program::lookup_runtime_ready(&ns, name) {
        register_enum(enum_def.as_ref(), &mut variant_kinds, reflect);
      }
      for expression in [&compiled.preprocessed_code, &compiled.codegen_form] {
        visit(expression, &mut variant_kinds, reflect);
        if let Some(Calcit::EnumDef(enum_def)) = calcit_core::calcit::type_annotation::resolve_type_def_from_code(expression) {
          register_enum(enum_def.as_ref(), &mut variant_kinds, reflect);
        }
      }
    }
  }

  let mut layouts = EnumLayouts::default();
  let mut next_id = 1u32;
  for (identity, kinds) in variant_kinds {
    if kinds.len() > usize::from(u16::MAX) {
      return Err("Compact Enum variant payload count exceeds u16::MAX".into());
    }
    // Wide scalar-carrying variants need a descriptor even after their nominal
    // type is erased. Other wide variants retain their flat-layout fallback.
    let storage: Vec<_> = kinds.iter().map(|&(kind, _)| kind).collect();
    let needs_bool_identity = kinds.iter().any(|&(kind, open)| open || kind == StructFieldKind::BoolU8);
    let max_offset = if reflect || needs_bool_identity {
      STRUCT_FIELD_OFFSET_MASK as u32
    } else {
      u32::from(u16::MAX)
    };
    let Ok(layout) = StructLayout::compute_with_offset_limit(&storage, max_offset) else {
      continue;
    };
    if next_id > u32::from(u16::MAX) {
      return Err("Compact Enum variant layout count exceeds u16::MAX".into());
    }
    for (idx, &(_, open)) in kinds.iter().enumerate() {
      if open {
        layouts.open_fields.insert((next_id, idx));
      }
    }
    layouts.layouts.insert(next_id, layout);
    layouts.ids.insert(identity, next_id);
    next_id += 1;
  }
  if reflect {
    let mut flat_by_shape = BTreeMap::new();
    for (variant, &id) in &layouts.ids {
      let count = variant.payload_count;
      if layouts.layouts[&id]
        .fields
        .iter()
        .all(|field| field.kind == StructFieldKind::BoxedF64)
      {
        continue;
      }
      let shape = (&variant.enum_identity, count);
      let flat = match flat_by_shape.get(&shape) {
        Some(&flat) => flat,
        None => {
          let flat = next_id;
          u16::try_from(flat).map_err(|_| "too many reflected enum layouts")?;
          next_id += 1;
          let layout =
            StructLayout::compute_with_offset_limit(&vec![StructFieldKind::BoxedF64; count], STRUCT_FIELD_OFFSET_MASK as u32)?;
          layouts.layouts.insert(flat, layout);
          for index in 0..count {
            layouts.open_fields.insert((flat, index));
          }
          flat_by_shape.insert(shape, flat);
          flat
        }
      };
      layouts.flat_ids.insert(id, flat);
    }
  }
  Ok(layouts)
}

/// Store `[count:u32 @ 0][tag_or_layout:u32 @ 4]` into an 8-byte aligned heap object.
pub(super) fn emit_store_compact_header(ctx: &mut WasmGenCtx, ptr_local: u32, count: u32, second: u32) {
  let packed = ((second as u64) << 32) | (count as u64);
  ctx.emit(Instruction::LocalGet(ptr_local));
  ctx.emit(Instruction::I64Const(packed as i64));
  ctx.emit(Instruction::I64Store(mem_arg_i64(0)));
}

/// Store `[count:u16 @ 0][layout_id:u16 @ 2][tag_id:u32 @ 4]` into an 8-byte aligned heap Enum.
pub(super) fn emit_store_enum_header(ctx: &mut WasmGenCtx, ptr_local: u32, count: u16, layout_id: u16, tag_id: u32) {
  let packed = ((tag_id as u64) << 32) | ((layout_id as u64) << 16) | (count as u64);
  ctx.emit(Instruction::LocalGet(ptr_local));
  ctx.emit(Instruction::I64Const(packed as i64));
  ctx.emit(Instruction::I64Store(mem_arg_i64(0)));
}

/// Emit an Option<T> expression directly as a raw nullable `HeapPtrI32` (`0` = :none, non-zero = inner ptr).
pub(super) fn emit_option_expr_to_niche_i32(ctx: &mut WasmGenCtx, expr: &Calcit) -> Result<(), String> {
  if let Some((ptr_local, _inner_ty)) = try_emit_direct_niche_option_i32(ctx, expr)? {
    ctx.emit(Instruction::LocalGet(ptr_local));
    return Ok(());
  }
  match expr {
    Calcit::Import(CalcitImport { ns, def, .. }) if ns.as_ref() == "calcit.core" && def.as_ref() == "None" => {
      ctx.emit(Instruction::I32Const(0));
      return Ok(());
    }
    Calcit::List(items) if !items.is_empty() => {
      if let Calcit::Import(CalcitImport { ns, def, .. }) = &items[0]
        && ns.as_ref() == "calcit.core"
        && def.as_ref() == "Some"
        && items.len() == 2
      {
        return emit_expr_as_repr(ctx, &items[1], NativeValRepr::HeapPtrI32);
      }
      if matches!(&items[0], Calcit::Proc(CalcitProc::NativeNamedEnumNew))
        && items.len() >= 3
        && let Ok(enum_def) = resolve_enum_ref(&items[1])
        && is_option_enum_def(&enum_def)
        && let Calcit::Tag(tag) = &items[2]
      {
        match (tag.ref_str(), items.len()) {
          ("none", 3) => {
            ctx.emit(Instruction::I32Const(0));
            return Ok(());
          }
          ("some", 4) => {
            return emit_expr_as_repr(ctx, &items[3], NativeValRepr::HeapPtrI32);
          }
          _ => {}
        }
      }
      if matches!(&items[0], Calcit::Syntax(CalcitSyntax::If, _)) && (items.len() == 3 || items.len() == 4) {
        emit_expr_as_repr(ctx, &items[1], NativeValRepr::BoolI32)?;
        let after_cond_resets = ctx.reset_initialized_atoms.clone();
        ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::I32)));
        ctx.block_depth += 1;
        emit_option_expr_to_niche_i32(ctx, &items[2])?;
        let then_resets = std::mem::replace(&mut ctx.reset_initialized_atoms, after_cond_resets);
        ctx.emit(Instruction::Else);
        if items.len() == 4 {
          emit_option_expr_to_niche_i32(ctx, &items[3])?;
        } else {
          ctx.emit(Instruction::I32Const(0));
        }
        ctx.reset_initialized_atoms.retain(|k| then_resets.contains(k));
        ctx.block_depth -= 1;
        ctx.emit(Instruction::End);
        return Ok(());
      }
    }
    _ => {}
  }
  emit_expr_as_repr(ctx, expr, NativeValRepr::HeapPtrI32)?;
  ctx.call_rt("__rt_option_to_niche_ptr");
  Ok(())
}

fn emit_store_struct_field_instr(ctx: &mut WasmGenCtx, field: StructFieldLayout) {
  let offset = u64::from(field.offset);
  match field.kind {
    StructFieldKind::BoxedF64 | StructFieldKind::ScalarF64 => ctx.emit(Instruction::F64Store(mem_arg_f64(offset))),
    StructFieldKind::BoolU8 | StructFieldKind::Int8 | StructFieldKind::UInt8 => {
      ctx.emit(Instruction::I32Store8(mem_arg_byte(offset)));
    }
    StructFieldKind::Int16 | StructFieldKind::UInt16 => {
      ctx.emit(Instruction::I32Store16(mem_arg_i16(offset)));
    }
    StructFieldKind::TagU32
    | StructFieldKind::Int32
    | StructFieldKind::UInt32
    | StructFieldKind::HeapPtrI32
    | StructFieldKind::OptionHeapPtrI32 => {
      ctx.emit(Instruction::I32Store(mem_arg_i32(offset)));
    }
    StructFieldKind::Int64 | StructFieldKind::UInt64 => {
      ctx.emit(Instruction::I64Store(mem_arg_i64(offset)));
    }
    StructFieldKind::UnitZero => unreachable!("UnitZero fields occupy 0 bytes"),
  }
}

pub(super) fn emit_store_struct_field_expr(
  ctx: &mut WasmGenCtx,
  ptr_local: u32,
  field: StructFieldLayout,
  value_expr: &Calcit,
) -> Result<(), String> {
  if field.kind == StructFieldKind::UnitZero {
    emit_expr(ctx, value_expr)?;
    ctx.emit(Instruction::Drop);
    return Ok(());
  }
  if field.kind == StructFieldKind::OptionHeapPtrI32 {
    let val_local = ctx.alloc_local_typed(ValType::I32);
    emit_option_expr_to_niche_i32(ctx, value_expr)?;
    ctx.emit(Instruction::LocalSet(val_local));
    ctx.emit(Instruction::LocalGet(ptr_local));
    ctx.emit(Instruction::LocalGet(val_local));
    emit_store_struct_field_instr(ctx, field);
    return Ok(());
  }
  let repr = field.kind.native_repr();
  let val_local = ctx.alloc_local_typed(repr.val_type());
  emit_expr_as_repr(ctx, value_expr, repr)?;
  ctx.emit(Instruction::LocalSet(val_local));
  ctx.emit(Instruction::LocalGet(ptr_local));
  ctx.emit(Instruction::LocalGet(val_local));
  emit_store_struct_field_instr(ctx, field);
  Ok(())
}

pub(super) fn emit_store_struct_field_from_f64_local(
  ctx: &mut WasmGenCtx,
  ptr_local: u32,
  field: StructFieldLayout,
  value_f64_local: u32,
) {
  if field.kind == StructFieldKind::UnitZero {
    return;
  }
  ctx.emit(Instruction::LocalGet(ptr_local));
  if field.kind == StructFieldKind::OptionHeapPtrI32 {
    ctx.emit(Instruction::LocalGet(value_f64_local));
    ctx.emit(Instruction::I32TruncF64U);
    ctx.call_rt("__rt_option_to_niche_ptr");
    emit_store_struct_field_instr(ctx, field);
    return;
  }
  ctx.emit(Instruction::LocalGet(value_f64_local));
  emit_unbox_f64_to_repr(ctx, field.kind.native_repr());
  emit_store_struct_field_instr(ctx, field);
}

pub(super) fn emit_load_struct_field_as_repr(ctx: &mut WasmGenCtx, ptr_local: u32, field: StructFieldLayout, dst_repr: NativeValRepr) {
  let offset = u64::from(field.offset);
  if field.kind == StructFieldKind::UnitZero {
    match dst_repr {
      NativeValRepr::UnitI32 => ctx.emit(Instruction::I32Const(0)),
      _ => {
        ctx.emit(f64_const(0.0));
        emit_unbox_f64_to_repr(ctx, dst_repr);
      }
    }
    return;
  }
  if field.kind == StructFieldKind::OptionHeapPtrI32 {
    ctx.emit(Instruction::LocalGet(ptr_local));
    ctx.emit(Instruction::I32Load(mem_arg_i32(offset)));
    ctx.call_rt("__rt_option_from_niche_ptr");
    emit_convert_repr(ctx, NativeValRepr::HeapPtrI32, dst_repr);
    return;
  }
  ctx.emit(Instruction::LocalGet(ptr_local));
  match field.kind {
    StructFieldKind::BoxedF64 | StructFieldKind::ScalarF64 => ctx.emit(Instruction::F64Load(mem_arg_f64(offset))),
    StructFieldKind::BoolU8 | StructFieldKind::UInt8 => ctx.emit(Instruction::I32Load8U(mem_arg_byte(offset))),
    StructFieldKind::Int8 => ctx.emit(Instruction::I32Load8S(mem_arg_byte(offset))),
    StructFieldKind::UInt16 => ctx.emit(Instruction::I32Load16U(mem_arg_i16(offset))),
    StructFieldKind::Int16 => ctx.emit(Instruction::I32Load16S(mem_arg_i16(offset))),
    StructFieldKind::TagU32 | StructFieldKind::Int32 | StructFieldKind::UInt32 | StructFieldKind::HeapPtrI32 => {
      ctx.emit(Instruction::I32Load(mem_arg_i32(offset)));
    }
    StructFieldKind::Int64 | StructFieldKind::UInt64 => ctx.emit(Instruction::I64Load(mem_arg_i64(offset))),
    StructFieldKind::UnitZero | StructFieldKind::OptionHeapPtrI32 => unreachable!(),
  }
  emit_convert_repr(ctx, field.kind.native_repr(), dst_repr);
}

pub(super) fn emit_struct_new_raw_i32(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<u32, String> {
  if args.is_empty() {
    return Err("&%{} requires at least struct_ref argument".into());
  }
  let struct_def = resolve_struct_ref(&args[0])?;

  let field_count = struct_def.fields.len();

  // Remaining args are interleaved: :tag1, val1, :tag2, val2, ...
  let field_args = &args[1..];
  if field_args.len() != field_count * 2 {
    return Err(format!(
      "&%{{}}: expected {} tag-value pairs ({} args), got {}",
      field_count,
      field_count * 2,
      field_args.len()
    ));
  }
  // Validate the complete mapping before emitting allocation or payload code.
  // Source evaluation order is independent of the nominal storage layout.
  let mut seen = BTreeSet::new();
  let field_slots = field_args
    .as_chunks::<2>()
    .0
    .iter()
    .map(|pair| {
      let Calcit::Tag(tag) = &pair[0] else {
        return Err("&%{}: expected a literal field tag".to_owned());
      };
      let slot = struct_def
        .fields
        .iter()
        .position(|field| field == tag)
        .ok_or_else(|| format!("&%{{}}: unknown field :{tag}"))?;
      if !seen.insert(slot) {
        return Err(format!("&%{{}}: duplicate field :{tag}"));
      }
      Ok(slot)
    })
    .collect::<Result<Vec<_>, String>>()?;

  // Resolve the full definition identity and packed layout.
  let struct_tag_id = ctx.struct_layouts.id(&struct_def)?;
  let layout = ctx.struct_layouts.layout_by_id(struct_tag_id)?.clone();

  let ptr_local = ctx.alloc_local_typed(ValType::I32);
  emit_bump_alloc(ctx, layout.payload_bytes as i32, ptr_local, "struct");
  emit_store_compact_header(ctx, ptr_local, field_count as u32, struct_tag_id);

  // Evaluate in source order and store in each field's packed slot.
  for (i, slot) in field_slots.into_iter().enumerate() {
    let value_expr = &field_args[i * 2 + 1];
    emit_store_struct_field_expr(ctx, ptr_local, layout.fields[slot], value_expr)?;
  }
  Ok(ptr_local)
}

pub(super) fn emit_struct_new(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  let ptr_local = emit_struct_new_raw_i32(ctx, args)?;
  ctx.emit(Instruction::LocalGet(ptr_local));
  ctx.emit(Instruction::F64ConvertI32U);
  Ok(())
}

/// Resolve a struct reference (either inline Calcit::StructDef or Calcit::Import) to a CalcitStructDef.
pub(super) fn resolve_struct_ref(node: &Calcit) -> Result<CalcitStructDef, String> {
  match node {
    Calcit::StructDef(s) => Ok(s.as_ref().clone()),
    Calcit::Import(CalcitImport { ns, def, .. }) => {
      // Try runtime first
      if let Some(Calcit::StructDef(s)) = program::lookup_runtime_ready(ns, def) {
        return Ok(s.as_ref().clone());
      }
      // Try compiled def
      if let Some(compiled) = program::lookup_compiled_def(ns, def) {
        if let Calcit::StructDef(s) = &compiled.codegen_form {
          return Ok(s.as_ref().clone());
        }
        if let Calcit::StructDef(s) = &compiled.preprocessed_code {
          return Ok(s.as_ref().clone());
        }
        // Try to extract struct from defrecord form: (defrecord Name :field1 :field2 ...)
        if let Some(struct_def) = try_parse_defrecord_form(&compiled.codegen_form) {
          return Ok(struct_def.with_definition_ref(ns, def));
        }
        if let Some(struct_def) = try_parse_defrecord_form(&compiled.preprocessed_code) {
          return Ok(struct_def.with_definition_ref(ns, def));
        }
        return Err(format!("&%{{}}: compiled def {ns}/{def} is not a struct"));
      }
      // Try source code
      if let Some(source) = program::lookup_def_code(ns, def)
        && let Some(struct_def) = try_parse_defrecord_form(&source)
      {
        return Ok(struct_def.with_definition_ref(ns, def));
      }
      Err(format!("&%{{}}: cannot resolve struct reference {ns}/{def}"))
    }
    other => Err(format!("&%{{}}: expected struct reference, got: {other}")),
  }
}

/// Try to extract a CalcitStructDef from a `(defrecord Name :field1 :field2 ...)` form.
pub(super) fn try_parse_defrecord_form(code: &Calcit) -> Option<CalcitStructDef> {
  let Calcit::List(xs) = code else { return None };
  if xs.len() < 2 {
    return None;
  }
  // Check head is defrecord (Symbol)
  let is_defrecord = match &xs[0] {
    Calcit::Symbol { sym, .. } => sym.as_ref() == "defrecord" || sym.as_ref().ends_with("/defrecord"),
    _ => false,
  };
  if !is_defrecord {
    return None;
  }
  // Extract name
  let name = match &xs[1] {
    Calcit::Tag(t) => t.clone(),
    Calcit::Symbol { sym, .. } => {
      // ns/def format — extract just the def part
      let name_str = sym.as_ref().rsplit('/').next().unwrap_or_else(|| sym.as_ref());
      cirru_edn::EdnTag::from(name_str)
    }
    Calcit::Import(CalcitImport { def, .. }) => cirru_edn::EdnTag::from(def.as_ref()),
    _ => return None,
  };
  // Extract fields (remaining args that are Tags)
  let mut fields: Vec<cirru_edn::EdnTag> = Vec::new();
  for item in xs.iter().skip(2) {
    if let Calcit::Tag(t) = item {
      fields.push(t.clone());
    }
  }
  fields.sort();
  Some(CalcitStructDef {
    field_defaults: Default::default(),
    definition_ref: None,
    name,
    fields: std::sync::Arc::new(fields),
    declaration_fields: None,
    field_types: std::sync::Arc::new(vec![]),
    generics: std::sync::Arc::new(vec![]),
    where_bounds: std::sync::Arc::new(vec![]),
    impls: vec![],
  })
}

/// Copy a validated Struct allocation before updating a statically selected field.
pub(super) fn emit_struct_assoc_at(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(4, args, "&struct:assoc-at requires 4 args (struct, index, tag, value)")?;
  let (index, field) = static_struct_update_field(&args[1], &args[2])?;
  let receiver = ctx.alloc_local();
  emit_expr(ctx, &args[0])?;
  ctx.emit(Instruction::LocalSet(receiver));
  let value = ctx.alloc_local();
  emit_expr(ctx, &args[3])?;
  ctx.emit(Instruction::LocalSet(value));
  emit_struct_update_from_locals(ctx, receiver, value, index, &field)
}

fn static_struct_update_field(index: &Calcit, field: &Calcit) -> Result<(usize, String), String> {
  let (Calcit::Number(index), Calcit::Tag(field)) = (index, field) else {
    return Err("&struct:assoc-at requires a static field index and tag in WASM".into());
  };
  if !index.is_finite() || *index < 0.0 || index.fract() != 0.0 || *index > (u32::MAX / 8 - 2) as f64 {
    return Err("&struct:assoc-at field index is out of range".into());
  }
  Ok((*index as usize, field.ref_str().to_owned()))
}

/// Evaluate all update inputs before validating/copying, as native eager calls do.
pub(super) fn emit_struct_with_at(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  if args.is_empty() || !(args.len() - 1).is_multiple_of(3) {
    return Err("&struct:with-at requires (struct, index, tag, value, ...) triples".into());
  }
  let triples = args[1..].as_chunks::<3>().0;
  let fields = triples
    .iter()
    .map(|triple| static_struct_update_field(&triple[0], &triple[1]))
    .collect::<Result<Vec<_>, _>>()?;
  let receiver = ctx.alloc_local();
  emit_expr(ctx, &args[0])?;
  ctx.emit(Instruction::LocalSet(receiver));
  let mut updates = Vec::with_capacity(fields.len());
  for ((index, field), triple) in fields.into_iter().zip(triples) {
    let value = ctx.alloc_local();
    emit_expr(ctx, &triple[2])?;
    ctx.emit(Instruction::LocalSet(value));
    updates.push((index, field, value));
  }
  if updates.is_empty() {
    emit_type_of_local(ctx, receiver);
    ctx.emit(f64_const(get_type_tag(ctx, "struct")));
    ctx.emit(Instruction::F64Ne);
    ctx.emit(Instruction::If(wasm_encoder::BlockType::Empty));
    ctx.emit(Instruction::Unreachable);
    ctx.emit(Instruction::End);
  }
  for (index, field, value) in updates {
    emit_struct_update_from_locals(ctx, receiver, value, index, &field)?;
    ctx.emit(Instruction::LocalSet(receiver));
  }
  ctx.emit(Instruction::LocalGet(receiver));
  Ok(())
}

/// Checked non-throwing struct field update (`&struct:try-with` / `try-struct-assoc`)
/// returning `Result<S, String>` in legacy WASM codegen.
pub(super) fn emit_struct_try_with(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  if args.len() < 3 || !(args.len() - 1).is_multiple_of(2) {
    return Err("&struct:try-with requires a struct and one or more key/value pairs".into());
  }
  let str_local = |ctx: &mut WasmGenCtx, text: &str| -> Result<u32, String> {
    let ptr = ctx
      .string_pool
      .get(text)
      .copied()
      .ok_or_else(|| format!("&struct:try-with literal missing from string pool: {text:?}"))?;
    let local = ctx.alloc_local();
    ctx.emit(f64_const(ptr as f64));
    ctx.emit(Instruction::LocalSet(local));
    Ok(local)
  };

  let receiver = ctx.alloc_local();
  emit_expr(ctx, &args[0])?;
  ctx.emit(Instruction::LocalSet(receiver));

  let pair_count = (args.len() - 1) / 2;
  let mut pairs = Vec::with_capacity(pair_count);
  for j in 0..pair_count {
    let k_expr = &args[1 + j * 2];
    let v_expr = &args[2 + j * 2];
    let k_local = ctx.alloc_local();
    emit_expr(ctx, k_expr)?;
    ctx.emit(Instruction::LocalSet(k_local));
    let v_local = ctx.alloc_local();
    emit_expr(ctx, v_expr)?;
    ctx.emit(Instruction::LocalSet(v_local));
    let k_ev = infer_wasm_evidence(ctx, k_expr);
    let k_ty = expand_wasm_value_type(k_ev.scalar_origin.as_ref().unwrap_or(&k_ev.annotation));
    let v_ev = infer_wasm_evidence(ctx, v_expr);
    let v_ty = expand_wasm_value_type(v_ev.scalar_origin.as_ref().unwrap_or(&v_ev.annotation));
    pairs.push((k_local, k_ty, v_local, v_ty));
  }

  let err_proto = str_local(ctx, "&struct:try-with requires a struct value as prototype")?;
  let err_key = str_local(ctx, "&struct:try-with requires field in string/tag")?;
  let err_missing = str_local(ctx, "&struct:try-with unexpected field")?;
  let err_type = str_local(ctx, "&struct:try-with field type mismatch")?;

  let r_ev = infer_wasm_evidence(ctx, &args[0]);
  let r_ty = expand_wasm_value_type(r_ev.scalar_origin.as_ref().unwrap_or(&r_ev.annotation));
  let statically_non_struct = matches!(
    r_ty.as_ref(),
    CalcitTypeAnnotation::Number
      | CalcitTypeAnnotation::Numeric(_)
      | CalcitTypeAnnotation::Bool
      | CalcitTypeAnnotation::Tag
      | CalcitTypeAnnotation::Nil
      | CalcitTypeAnnotation::Unit
      | CalcitTypeAnnotation::String
      | CalcitTypeAnnotation::List(_)
      | CalcitTypeAnnotation::Map(_, _)
      | CalcitTypeAnnotation::Set(_)
      | CalcitTypeAnnotation::Enum(_, _)
      | CalcitTypeAnnotation::EnumValue(_)
  );
  if statically_non_struct {
    emit_result_enum(ctx, "err", err_proto)?;
    return Ok(());
  }

  emit_type_of_local(ctx, receiver);
  ctx.emit(f64_const(get_type_tag(ctx, "struct")));
  ctx.emit(Instruction::F64Ne);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  emit_result_enum(ctx, "err", err_proto)?;
  ctx.emit(Instruction::Else);

  let mut tag_id_to_name: HashMap<u32, String> = HashMap::new();
  for (name, &tid) in &ctx.tag_index {
    tag_id_to_name.insert(tid, name.clone());
  }
  let mut struct_entries: Vec<(u32, Vec<u32>, StructLayout)> = ctx
    .struct_layouts
    .field_tags
    .iter()
    .filter_map(|(&id, fields)| {
      let layout = ctx.struct_layouts.layouts.get(&id)?.clone();
      Some((id, fields.clone(), layout))
    })
    .collect();
  struct_entries.sort_by_key(|(id, ..)| *id);

  // err_code: 0 = ok, 1 = bad key, 2 = unexpected field, 3 = field type mismatch
  let err_code = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::I32Const(0));
  ctx.emit(Instruction::LocalSet(err_code));

  ctx.emit(Instruction::Block(wasm_encoder::BlockType::Empty));
  for (k_local, k_ty, v_local, v_ty) in &pairs {
    let key_mode = match k_ty.as_ref() {
      CalcitTypeAnnotation::Tag => 1u8,    // tag
      CalcitTypeAnnotation::String => 2u8, // string
      CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::TypeVar(_) => 3u8,
      _ => 0u8, // statically invalid key
    };
    if key_mode == 0 {
      ctx.emit(Instruction::I32Const(1));
      ctx.emit(Instruction::LocalSet(err_code));
      ctx.emit(Instruction::Br(0));
      continue;
    }

    let src = ctx.alloc_local_typed(ValType::I32);
    ctx.emit(Instruction::LocalGet(receiver));
    ctx.emit(Instruction::I32TruncF64U);
    ctx.emit(Instruction::LocalSet(src));
    let layout_local = ctx.alloc_local_typed(ValType::I32);
    ctx.emit(Instruction::LocalGet(src));
    ctx.emit(Instruction::I32Load(mem_arg_i32(4)));
    ctx.emit(Instruction::LocalSet(layout_local));

    let k_is_str = if key_mode == 3 {
      Some(emit_has_heap_tag(ctx, *k_local, "string"))
    } else {
      None
    };

    ctx.emit(Instruction::Block(wasm_encoder::BlockType::Empty));
    for (layout_id, field_tag_ids, layout) in &struct_entries {
      ctx.emit(Instruction::LocalGet(layout_local));
      ctx.emit(Instruction::I32Const(*layout_id as i32));
      ctx.emit(Instruction::I32Eq);
      ctx.emit(Instruction::If(wasm_encoder::BlockType::Empty));

      for (f_idx, &field_tag_id) in field_tag_ids.iter().enumerate() {
        let Some(&field_layout) = layout.fields.get(f_idx) else {
          continue;
        };
        let field_name = tag_id_to_name.get(&field_tag_id).cloned();
        let field_name_ptr = field_name.as_deref().and_then(|n| ctx.string_pool.get(n).copied());

        match key_mode {
          1 => {
            ctx.emit(Instruction::LocalGet(*k_local));
            ctx.emit(f64_const(field_tag_id as f64));
            ctx.emit(Instruction::F64Eq);
          }
          2 => {
            if let Some(ptr) = field_name_ptr {
              ctx.emit(Instruction::LocalGet(*k_local));
              ctx.emit(f64_const(ptr as f64));
              ctx.call_rt("__rt_value_equal");
            } else {
              ctx.emit(Instruction::I32Const(0));
            }
          }
          _ => {
            ctx.emit(Instruction::LocalGet(k_is_str.unwrap()));
            ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::I32)));
            if let Some(ptr) = field_name_ptr {
              ctx.emit(Instruction::LocalGet(*k_local));
              ctx.emit(f64_const(ptr as f64));
              ctx.call_rt("__rt_value_equal");
            } else {
              ctx.emit(Instruction::I32Const(0));
            }
            ctx.emit(Instruction::Else);
            ctx.emit(Instruction::LocalGet(*k_local));
            ctx.emit(f64_const(field_tag_id as f64));
            ctx.emit(Instruction::F64Eq);
            ctx.emit(Instruction::End);
          }
        }

        ctx.emit(Instruction::If(wasm_encoder::BlockType::Empty));
        // Validate value compatibility with field_layout.kind
        let emit_val_ok = |ctx: &mut WasmGenCtx| match field_layout.kind {
          StructFieldKind::BoxedF64 => {
            ctx.emit(Instruction::I32Const(1));
          }
          StructFieldKind::BoolU8 => match v_ty.as_ref() {
            CalcitTypeAnnotation::Bool => ctx.emit(Instruction::I32Const(1)),
            CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::TypeVar(_) => {
              emit_type_of_local(ctx, *v_local);
              ctx.emit(f64_const(get_type_tag(ctx, "bool")));
              ctx.emit(Instruction::F64Eq);
            }
            _ => ctx.emit(Instruction::I32Const(0)),
          },
          StructFieldKind::TagU32 => match v_ty.as_ref() {
            CalcitTypeAnnotation::Tag => ctx.emit(Instruction::I32Const(1)),
            CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::TypeVar(_) => {
              emit_type_of_local(ctx, *v_local);
              ctx.emit(f64_const(get_type_tag(ctx, "tag")));
              ctx.emit(Instruction::F64Eq);
            }
            _ => ctx.emit(Instruction::I32Const(0)),
          },
          StructFieldKind::UnitZero => match v_ty.as_ref() {
            CalcitTypeAnnotation::Unit => ctx.emit(Instruction::I32Const(1)),
            CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::TypeVar(_) => {
              emit_type_of_local(ctx, *v_local);
              ctx.emit(f64_const(get_type_tag(ctx, "unit")));
              ctx.emit(Instruction::F64Eq);
            }
            _ => ctx.emit(Instruction::I32Const(0)),
          },
          StructFieldKind::ScalarF64
          | StructFieldKind::Int8
          | StructFieldKind::UInt8
          | StructFieldKind::Int16
          | StructFieldKind::UInt16
          | StructFieldKind::Int32
          | StructFieldKind::UInt32
          | StructFieldKind::Int64
          | StructFieldKind::UInt64 => match v_ty.as_ref() {
            CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_) => ctx.emit(Instruction::I32Const(1)),
            CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::TypeVar(_) => {
              emit_type_of_local(ctx, *v_local);
              ctx.emit(f64_const(get_type_tag(ctx, "number")));
              ctx.emit(Instruction::F64Eq);
            }
            _ => ctx.emit(Instruction::I32Const(0)),
          },
          StructFieldKind::HeapPtrI32 => match v_ty.as_ref() {
            CalcitTypeAnnotation::Number
            | CalcitTypeAnnotation::Numeric(_)
            | CalcitTypeAnnotation::Bool
            | CalcitTypeAnnotation::Tag
            | CalcitTypeAnnotation::Nil
            | CalcitTypeAnnotation::Unit => ctx.emit(Instruction::I32Const(0)),
            _ => {
              let t_local = ctx.alloc_local();
              emit_type_of_local(ctx, *v_local);
              ctx.emit(Instruction::LocalSet(t_local));
              ctx.emit(Instruction::LocalGet(t_local));
              ctx.emit(f64_const(get_type_tag(ctx, "number")));
              ctx.emit(Instruction::F64Ne);
              ctx.emit(Instruction::LocalGet(t_local));
              ctx.emit(f64_const(get_type_tag(ctx, "bool")));
              ctx.emit(Instruction::F64Ne);
              ctx.emit(Instruction::I32And);
              ctx.emit(Instruction::LocalGet(t_local));
              ctx.emit(f64_const(get_type_tag(ctx, "tag")));
              ctx.emit(Instruction::F64Ne);
              ctx.emit(Instruction::I32And);
              ctx.emit(Instruction::LocalGet(t_local));
              ctx.emit(f64_const(get_type_tag(ctx, "nil")));
              ctx.emit(Instruction::F64Ne);
              ctx.emit(Instruction::I32And);
              ctx.emit(Instruction::LocalGet(t_local));
              ctx.emit(f64_const(get_type_tag(ctx, "unit")));
              ctx.emit(Instruction::F64Ne);
              ctx.emit(Instruction::I32And);
            }
          },
          StructFieldKind::OptionHeapPtrI32 => match v_ty.as_ref() {
            CalcitTypeAnnotation::Nil | CalcitTypeAnnotation::Enum(_, _) | CalcitTypeAnnotation::EnumValue(_) => {
              ctx.emit(Instruction::I32Const(1));
            }
            CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::TypeVar(_) => {
              let t_local = ctx.alloc_local();
              emit_type_of_local(ctx, *v_local);
              ctx.emit(Instruction::LocalSet(t_local));
              ctx.emit(Instruction::LocalGet(t_local));
              ctx.emit(f64_const(get_type_tag(ctx, "nil")));
              ctx.emit(Instruction::F64Eq);
              ctx.emit(Instruction::LocalGet(t_local));
              ctx.emit(f64_const(get_type_tag(ctx, "enum")));
              ctx.emit(Instruction::F64Eq);
              ctx.emit(Instruction::I32Or);
            }
            _ => ctx.emit(Instruction::I32Const(0)),
          },
        };

        emit_val_ok(ctx);
        ctx.emit(Instruction::If(wasm_encoder::BlockType::Empty));
        let payload_i32 = i32::try_from(layout.payload_bytes).map_err(|_| "Struct layout is too large for WASM allocation")?;
        let payload_bytes_local = ctx.alloc_local_typed(ValType::I32);
        ctx.emit(Instruction::I32Const(payload_i32));
        ctx.emit(Instruction::LocalSet(payload_bytes_local));
        let dst = ctx.alloc_local_typed(ValType::I32);
        emit_bump_alloc_dynamic(ctx, payload_bytes_local, dst, "struct");
        ctx.emit(Instruction::LocalGet(dst));
        ctx.emit(Instruction::LocalGet(src));
        ctx.emit(Instruction::LocalGet(payload_bytes_local));
        ctx.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
        emit_store_struct_field_from_f64_local(ctx, dst, field_layout, *v_local);
        ctx.emit(Instruction::LocalGet(dst));
        ctx.emit(Instruction::F64ConvertI32U);
        ctx.emit(Instruction::LocalSet(receiver));
        // Break out of inner pair block (depths: 0=if(val_ok), 1=if(field_match), 2=if(layout_match), 3=pair_block)
        ctx.emit(Instruction::Br(3));
        ctx.emit(Instruction::Else);
        ctx.emit(Instruction::I32Const(3));
        ctx.emit(Instruction::LocalSet(err_code));
        // Break out of outer block (depth 4)
        ctx.emit(Instruction::Br(4));
        ctx.emit(Instruction::End);

        ctx.emit(Instruction::End);
      }

      ctx.emit(Instruction::End);
    }
    // No field matched -> unexpected field
    ctx.emit(Instruction::I32Const(2));
    ctx.emit(Instruction::LocalSet(err_code));
    ctx.emit(Instruction::Br(1));
    ctx.emit(Instruction::End);
  }
  ctx.emit(Instruction::End);

  ctx.emit(Instruction::LocalGet(err_code));
  ctx.emit(Instruction::I32Eqz);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  emit_result_enum(ctx, "ok", receiver)?;
  ctx.emit(Instruction::Else);
  ctx.emit(Instruction::LocalGet(err_code));
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::I32Eq);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  emit_result_enum(ctx, "err", err_key)?;
  ctx.emit(Instruction::Else);
  ctx.emit(Instruction::LocalGet(err_code));
  ctx.emit(Instruction::I32Const(2));
  ctx.emit(Instruction::I32Eq);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  emit_result_enum(ctx, "err", err_missing)?;
  ctx.emit(Instruction::Else);
  emit_result_enum(ctx, "err", err_type)?;
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);

  ctx.emit(Instruction::End);
  Ok(())
}

pub(super) fn emit_struct_update_from_locals(
  ctx: &mut WasmGenCtx,
  receiver: u32,
  value: u32,
  index: usize,
  field: &str,
) -> Result<(), String> {
  let field_id = ctx.tag_index.get(field).copied().ok_or("unknown Struct field tag")?;
  let mut layouts = ctx
    .struct_layouts
    .field_tags
    .iter()
    .filter_map(|(id, fields)| {
      if fields.get(index) != Some(&field_id) {
        return None;
      }
      let layout = ctx.struct_layouts.layouts.get(id)?;
      let field_layout = *layout.fields.get(index)?;
      Some((*id, fields.len(), layout.payload_bytes, field_layout))
    })
    .collect::<Vec<_>>();
  layouts.sort_by_key(|(id, ..)| *id);

  // Reuse heap range, magic and allocation-kind validation. A matching payload
  // layout slot in a List must not manufacture nominal Struct authority.
  emit_type_of_local(ctx, receiver);
  ctx.emit(f64_const(get_type_tag(ctx, "struct")));
  ctx.emit(Instruction::F64Ne);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Empty));
  ctx.emit(Instruction::Unreachable);
  ctx.emit(Instruction::End);
  let src = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(receiver));
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::LocalSet(src));
  ctx.emit(Instruction::LocalGet(src));
  ctx.emit(Instruction::I32Const(7));
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Empty));
  ctx.emit(Instruction::Unreachable);
  ctx.emit(Instruction::End);
  // The 8-byte compact header `[count:u32 @ 0][layout_id:u32 @ 4]` must exist inside the heap.
  ctx.emit(Instruction::LocalGet(src));
  ctx.emit(Instruction::I64ExtendI32U);
  ctx.emit(Instruction::I64Const(8));
  ctx.emit(Instruction::I64Add);
  ctx.emit(Instruction::GlobalGet(HEAP_PTR_GLOBAL));
  ctx.emit(Instruction::I64ExtendI32U);
  ctx.emit(Instruction::I64GtU);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Empty));
  ctx.emit(Instruction::Unreachable);
  ctx.emit(Instruction::End);

  let count = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(src));
  ctx.emit(Instruction::I32Load(mem_arg_i32(0)));
  ctx.emit(Instruction::LocalSet(count));
  let layout_local = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(src));
  ctx.emit(Instruction::I32Load(mem_arg_i32(4)));
  ctx.emit(Instruction::LocalSet(layout_local));

  let payload_bytes_local = ctx.alloc_local_typed(ValType::I32);
  let field_offset_local = ctx.alloc_local_typed(ValType::I32);
  let field_kind_local = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::I32Const(0));
  ctx.emit(Instruction::LocalSet(payload_bytes_local));

  let mut unique_field: Option<StructFieldLayout> = None;
  let mut all_same_field = !layouts.is_empty();
  for &(layout_id, field_count, payload_bytes, field_layout) in &layouts {
    let payload_i32 = i32::try_from(payload_bytes).map_err(|_| "Struct layout is too large for WASM allocation")?;
    let field_count_i32 = i32::try_from(field_count).map_err(|_| "Struct field count is too large for WASM")?;
    match unique_field {
      None => unique_field = Some(field_layout),
      Some(prev) if prev != field_layout => all_same_field = false,
      _ => {}
    }
    ctx.emit(Instruction::LocalGet(layout_local));
    ctx.emit(Instruction::I32Const(layout_id as i32));
    ctx.emit(Instruction::I32Eq);
    ctx.emit(Instruction::LocalGet(count));
    ctx.emit(Instruction::I32Const(field_count_i32));
    ctx.emit(Instruction::I32Eq);
    ctx.emit(Instruction::I32And);
    ctx.emit(Instruction::If(wasm_encoder::BlockType::Empty));
    ctx.emit(Instruction::I32Const(payload_i32));
    ctx.emit(Instruction::LocalSet(payload_bytes_local));
    ctx.emit(Instruction::I32Const(field_layout.offset as i32));
    ctx.emit(Instruction::LocalSet(field_offset_local));
    ctx.emit(Instruction::I32Const(field_layout.kind as i32));
    ctx.emit(Instruction::LocalSet(field_kind_local));
    ctx.emit(Instruction::End);
  }
  ctx.emit(Instruction::LocalGet(payload_bytes_local));
  ctx.emit(Instruction::I32Eqz);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Empty));
  ctx.emit(Instruction::Unreachable);
  ctx.emit(Instruction::End);

  // Copy size comes from the validated registered layout, never receiver count.
  ctx.emit(Instruction::LocalGet(src));
  ctx.emit(Instruction::I64ExtendI32U);
  ctx.emit(Instruction::LocalGet(payload_bytes_local));
  ctx.emit(Instruction::I64ExtendI32U);
  ctx.emit(Instruction::I64Add);
  ctx.emit(Instruction::GlobalGet(HEAP_PTR_GLOBAL));
  ctx.emit(Instruction::I64ExtendI32U);
  ctx.emit(Instruction::I64GtU);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Empty));
  ctx.emit(Instruction::Unreachable);
  ctx.emit(Instruction::End);
  let dst = ctx.alloc_local_typed(ValType::I32);
  emit_bump_alloc_dynamic(ctx, payload_bytes_local, dst, "struct");
  ctx.emit(Instruction::LocalGet(dst));
  ctx.emit(Instruction::LocalGet(src));
  ctx.emit(Instruction::LocalGet(payload_bytes_local));
  ctx.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
  if all_same_field && let Some(field_layout) = unique_field {
    emit_store_struct_field_from_f64_local(ctx, dst, field_layout, value);
  } else {
    ctx.emit(Instruction::LocalGet(dst));
    ctx.emit(Instruction::LocalGet(field_offset_local));
    ctx.emit(Instruction::LocalGet(field_kind_local));
    ctx.emit(Instruction::LocalGet(value));
    ctx.call_rt("__rt_struct_store_field");
  }
  ctx.emit(Instruction::LocalGet(dst));
  ctx.emit(Instruction::F64ConvertI32U);
  Ok(())
}

/// Read field `idx_local` from `ptr_local` via the static Struct descriptor table.
fn emit_dynamic_struct_field_load_as_f64(ctx: &mut WasmGenCtx, ptr_local: u32, idx_local: u32) {
  if ctx.struct_layouts.max_layout_id == 0 {
    ctx.emit(Instruction::Unreachable);
    return;
  }
  let layout_id = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(ptr_local));
  ctx.emit(Instruction::I32Load(mem_arg_i32(4)));
  ctx.emit(Instruction::LocalTee(layout_id));
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::I32LtU);
  ctx.emit(Instruction::LocalGet(layout_id));
  ctx.emit(Instruction::I32Const(ctx.struct_layouts.max_layout_id as i32));
  ctx.emit(Instruction::I32GtU);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Empty));
  ctx.emit(Instruction::Unreachable);
  ctx.emit(Instruction::End);

  let desc_ptr = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::I32Const(ctx.struct_layouts.desc_table_base));
  ctx.emit(Instruction::LocalGet(layout_id));
  ctx.emit(Instruction::I32Const(12));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalTee(desc_ptr));
  ctx.emit(Instruction::I32Load(mem_arg_i32(4))); // field_count
  ctx.emit(Instruction::LocalGet(idx_local));
  ctx.emit(Instruction::I32LeU); // idx >= field_count (field_count <= idx)
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Empty));
  ctx.emit(Instruction::Unreachable);
  ctx.emit(Instruction::End);

  let packed = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(desc_ptr));
  ctx.emit(Instruction::I32Load(mem_arg_i32(8))); // fields_meta_ptr
  let meta_ptr = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalSet(meta_ptr));
  push_load_struct_field_meta(&mut ctx.instructions, meta_ptr, idx_local);
  ctx.emit(Instruction::LocalSet(packed));

  ctx.emit(Instruction::LocalGet(ptr_local));
  push_extract_struct_field_offset(&mut ctx.instructions, packed);
  push_extract_struct_field_kind(&mut ctx.instructions, packed);
  ctx.call_rt("__rt_struct_load_field");
}

pub(super) fn emit_struct_nth_as_repr(ctx: &mut WasmGenCtx, args: &[Calcit], dst_repr: NativeValRepr) -> Result<(), String> {
  if args.len() < 2 {
    return Err("&struct:nth requires at least 2 args (struct_value, index)".into());
  }
  if let Calcit::Number(n) = &args[1]
    && n.is_finite()
    && *n >= 0.0
    && n.fract() == 0.0
    && let Some(struct_def) = infer_wasm_static_type(ctx, &args[0]).and_then(|ty| ty.resolve_to_struct())
    && let Ok(layout_id) = ctx.struct_layouts.id(&struct_def)
    && let Ok(layout) = ctx.struct_layouts.layout_by_id(layout_id).cloned()
    && let Some(&field_layout) = layout.fields.get(*n as usize)
  {
    let ptr_local = emit_ptr_to_i32(ctx, &args[0])?;
    emit_load_struct_field_as_repr(ctx, ptr_local, field_layout, dst_repr);
    return Ok(());
  }
  let ptr_local = emit_ptr_to_i32(ctx, &args[0])?;
  let idx_local = ctx.alloc_local_typed(ValType::I32);
  emit_expr(ctx, &args[1])?;
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::LocalSet(idx_local));
  emit_dynamic_struct_field_load_as_f64(ctx, ptr_local, idx_local);
  emit_unbox_f64_to_repr(ctx, dst_repr);
  Ok(())
}

pub(super) fn emit_struct_nth(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  emit_struct_nth_as_repr(ctx, args, NativeValRepr::F64)
}

/// Emit `&struct:get struct_value :field_tag` — dynamic field access by tag name.
fn emit_box_loaded_boxed_f64_field(ctx: &mut WasmGenCtx, fallback: BoxedF64Fallback) {
  match fallback {
    BoxedF64Fallback::None => {}
    BoxedF64Fallback::NilOnly => {
      if !ctx.tag_index.contains_key("nil") {
        return;
      }
      let raw = ctx.alloc_local();
      ctx.emit(Instruction::LocalSet(raw));
      let is_heap = equality::emit_is_heap_value(ctx, raw);
      ctx.emit(Instruction::LocalGet(is_heap));
      ctx.emit(Instruction::I32Eqz);
      ctx.emit(Instruction::LocalGet(raw));
      ctx.emit(f64_const(0.0));
      ctx.emit(Instruction::F64Eq);
      ctx.emit(Instruction::I32And);
      ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
      lists::box_open_scalar(ctx, raw, "nil");
      ctx.emit(Instruction::Else);
      ctx.emit(Instruction::LocalGet(raw));
      ctx.emit(Instruction::End);
    }
    BoxedF64Fallback::NilOrTag => {
      let raw = ctx.alloc_local();
      ctx.emit(Instruction::LocalSet(raw));
      let is_heap = equality::emit_is_heap_value(ctx, raw);
      ctx.emit(Instruction::LocalGet(is_heap));
      ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
      ctx.emit(Instruction::LocalGet(raw));
      ctx.emit(Instruction::Else);
      if ctx.tag_index.contains_key("nil") {
        ctx.emit(Instruction::LocalGet(raw));
        ctx.emit(f64_const(0.0));
        ctx.emit(Instruction::F64Eq);
        ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
        lists::box_open_scalar(ctx, raw, "nil");
        ctx.emit(Instruction::Else);
        if ctx.tag_index.contains_key("tag") {
          lists::box_open_scalar(ctx, raw, "tag");
        } else {
          ctx.emit(Instruction::LocalGet(raw));
        }
        ctx.emit(Instruction::End);
      } else if ctx.tag_index.contains_key("tag") {
        lists::box_open_scalar(ctx, raw, "tag");
      } else {
        ctx.emit(Instruction::LocalGet(raw));
      }
      ctx.emit(Instruction::End);
    }
    BoxedF64Fallback::NullableNumber => {
      if !ctx.tag_index.contains_key("number") {
        return;
      }
      let raw = ctx.alloc_local();
      ctx.emit(Instruction::LocalSet(raw));
      let is_heap = equality::emit_is_heap_value(ctx, raw);
      ctx.emit(Instruction::LocalGet(is_heap));
      ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
      ctx.emit(Instruction::LocalGet(raw));
      ctx.emit(Instruction::Else);
      ctx.emit(Instruction::LocalGet(raw));
      ctx.emit(f64_const(0.0));
      ctx.emit(Instruction::F64Ne);
      ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
      lists::box_open_scalar(ctx, raw, "number");
      ctx.emit(Instruction::Else);
      ctx.emit(Instruction::LocalGet(raw));
      ctx.emit(Instruction::End);
      ctx.emit(Instruction::End);
    }
  }
}

pub(super) fn emit_struct_get(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(2, args, "&struct:get requires 2 args (struct_value, tag)")?;

  let box_scalar_result = infer_wasm_evidence(ctx, &args[0]).storage == OpenStorage::Boxed;
  let record_ptr = emit_ptr_to_i32(ctx, &args[0])?;

  let struct_tag_local = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(record_ptr));
  ctx.emit(Instruction::I32Load(mem_arg_i32(4)));
  ctx.emit(Instruction::LocalSet(struct_tag_local));

  let key_tag_local = ctx.alloc_local_typed(ValType::I32);
  emit_expr_as_repr(ctx, &args[1], NativeValRepr::TagI32)?;
  ctx.emit(Instruction::LocalSet(key_tag_local));

  let mut struct_entries = ctx
    .struct_layouts
    .field_tags
    .iter()
    .map(|(tag, fields)| (*tag, fields.clone()))
    .collect::<Vec<_>>();
  struct_entries.sort_by_key(|(tag, _)| *tag);

  for (struct_tag_id, field_tag_ids) in &struct_entries {
    let layout = ctx.struct_layouts.layout_by_id(*struct_tag_id)?.clone();
    ctx.emit(Instruction::LocalGet(struct_tag_local));
    ctx.emit(Instruction::I32Const(*struct_tag_id as i32));
    ctx.emit(Instruction::I32Eq);
    ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));

    for (field_idx, field_tag_id) in field_tag_ids.iter().enumerate() {
      ctx.emit(Instruction::LocalGet(key_tag_local));
      ctx.emit(Instruction::I32Const(*field_tag_id as i32));
      ctx.emit(Instruction::I32Eq);
      ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
      let field = layout.fields[field_idx];
      emit_load_struct_field_as_repr(ctx, record_ptr, field, NativeValRepr::F64);
      if box_scalar_result {
        let scalar_kind = match field.kind {
          StructFieldKind::BoolU8 => Some("bool"),
          StructFieldKind::TagU32 => Some("tag"),
          StructFieldKind::UnitZero => Some("unit"),
          StructFieldKind::ScalarF64
          | StructFieldKind::Int8
          | StructFieldKind::UInt8
          | StructFieldKind::Int16
          | StructFieldKind::UInt16
          | StructFieldKind::Int32
          | StructFieldKind::UInt32
          | StructFieldKind::Int64
          | StructFieldKind::UInt64 => Some("number"),
          StructFieldKind::BoxedF64 | StructFieldKind::HeapPtrI32 | StructFieldKind::OptionHeapPtrI32 => None,
        };
        if let Some(kind) = scalar_kind {
          let raw = ctx.alloc_local();
          ctx.emit(Instruction::LocalSet(raw));
          lists::box_open_scalar(ctx, raw, kind);
        } else if field.kind == StructFieldKind::BoxedF64 {
          let fallback = ctx
            .struct_layouts
            .field_boxed_fallbacks
            .get(struct_tag_id)
            .and_then(|fallbacks| fallbacks.get(field_idx))
            .copied()
            .unwrap_or(BoxedF64Fallback::None);
          emit_box_loaded_boxed_f64_field(ctx, fallback);
        }
      }
      ctx.emit(Instruction::Else);
    }
    ctx.emit(Instruction::Unreachable);
    for _ in field_tag_ids {
      ctx.emit(Instruction::End);
    }

    ctx.emit(Instruction::Else);
  }

  ctx.emit(Instruction::Unreachable);
  for _ in &struct_entries {
    ctx.emit(Instruction::End);
  }
  Ok(())
}

/// Emit `&struct:count struct_value` — returns the number of fields (`[ptr + 0]: u32`).
pub(super) fn emit_struct_count(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  if args.is_empty() {
    return Err("&struct:count requires 1 arg (struct)".into());
  }
  let ptr = emit_ptr_to_i32(ctx, &args[0])?;
  ctx.emit(Instruction::LocalGet(ptr));
  ctx.emit(Instruction::I32Load(mem_arg_i32(0)));
  ctx.emit(Instruction::F64ConvertI32U);
  Ok(())
}

pub(super) fn emit_struct_field_tag(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(2, args, "&struct:field-tag requires 2 args (struct, index)")?;

  let ptr_local = emit_ptr_to_i32(ctx, &args[0])?;

  emit_expr(ctx, &args[1])?;
  ctx.emit(Instruction::I32TruncF64U);
  let idx_local = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalSet(idx_local));

  let struct_tag_local = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(ptr_local));
  ctx.emit(Instruction::I32Load(mem_arg_i32(4)));
  ctx.emit(Instruction::LocalSet(struct_tag_local));

  let mut struct_entries = ctx
    .struct_layouts
    .field_tags
    .iter()
    .map(|(tag, fields)| (*tag, fields.clone()))
    .collect::<Vec<_>>();
  struct_entries.sort_by_key(|(tag, _)| *tag);

  if struct_entries.is_empty() {
    ctx.emit(f64_const(0.0));
    return Ok(());
  }

  for (struct_tag_id, field_tag_ids) in &struct_entries {
    ctx.emit(Instruction::LocalGet(struct_tag_local));
    ctx.emit(Instruction::I32Const(*struct_tag_id as i32));
    ctx.emit(Instruction::I32Eq);
    ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));

    if field_tag_ids.is_empty() {
      ctx.emit(f64_const(0.0));
    } else {
      for (field_idx, field_tag_id) in field_tag_ids.iter().enumerate() {
        ctx.emit(Instruction::LocalGet(idx_local));
        ctx.emit(Instruction::I32Const(field_idx as i32));
        ctx.emit(Instruction::I32Eq);
        ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
        ctx.emit(f64_const(*field_tag_id as f64));
        ctx.emit(Instruction::Else);
      }

      ctx.emit(f64_const(0.0));
      for _ in 0..field_tag_ids.len() {
        ctx.emit(Instruction::End);
      }
    }

    ctx.emit(Instruction::Else);
  }

  ctx.emit(f64_const(0.0));
  for _ in 0..struct_entries.len() {
    ctx.emit(Instruction::End);
  }
  Ok(())
}

pub(super) fn emit_struct_get_name(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(1, args, "&struct:get-name requires 1 arg (struct)")?;

  let ptr = emit_ptr_to_i32(ctx, &args[0])?;
  let identity = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(ptr));
  ctx.emit(Instruction::I32Load(mem_arg_i32(4)));
  ctx.emit(Instruction::LocalSet(identity));
  let names = ctx.struct_layouts.names.clone();
  for (id, tag) in &names {
    ctx.emit(Instruction::LocalGet(identity));
    ctx.emit(Instruction::I32Const(*id as i32));
    ctx.emit(Instruction::I32Eq);
    ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
    ctx.emit(f64_const(*tag as f64));
    ctx.emit(Instruction::Else);
  }
  ctx.emit(Instruction::Unreachable);
  for _ in names {
    ctx.emit(Instruction::End);
  }
  Ok(())
}

// Native and JS return `Option :none` for anonymous structs. Anonymous structs come from
// `&loose-struct`, which WASM codegen rejects, so every struct value reaching this
// emitter has a definition and the result is always `Option :some`.
pub(super) fn emit_struct_def(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(1, args, "&struct:definition requires 1 arg (struct)")?;

  let ptr = emit_ptr_to_i32(ctx, &args[0])?;
  let definition = ctx.alloc_local();
  ctx.emit(Instruction::LocalGet(ptr));
  ctx.emit(Instruction::I32Load(mem_arg_i32(4)));
  ctx.emit(Instruction::F64ConvertI32U);
  ctx.emit(Instruction::LocalSet(definition));
  emit_option_enum(ctx, Some(definition))?;
  Ok(())
}

pub(super) fn emit_struct_to_map(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(1, args, "&struct:to-map requires 1 arg (struct)")?;

  let record_ptr = emit_ptr_to_i32(ctx, &args[0])?;
  let struct_tag_local = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(record_ptr));
  ctx.emit(Instruction::I32Load(mem_arg_i32(4)));
  ctx.emit(Instruction::LocalSet(struct_tag_local));

  emit_map_new(ctx, &[])?;
  let map_ptr = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::LocalSet(map_ptr));

  let assoc_fn_idx = *ctx
    .runtime_fn_index
    .get("__rt_map_assoc")
    .expect("runtime helper __rt_map_assoc must exist");

  let receiver = infer_wasm_evidence(ctx, &args[0]);
  let boxed_struct = receiver.storage == OpenStorage::Boxed;
  let known_layout = expand_wasm_value_type(&receiver.annotation)
    .resolve_to_struct()
    .map(|def| ctx.struct_layouts.id(&def))
    .transpose()?;
  let boxed_fields = type_evidence::resolved_struct_fields_for_annotation(&receiver.annotation)
    .filter(|fields| boxed_struct || type_evidence::needs_boxed_struct_map(fields));
  let boxed_values = boxed_struct || boxed_fields.is_some();
  let mut struct_entries = ctx
    .struct_layouts
    .field_tags
    .iter()
    .filter(|(tag, _)| known_layout.is_none_or(|id| id == **tag))
    .map(|(tag, fields)| (*tag, fields.clone()))
    .collect::<Vec<_>>();
  struct_entries.sort_by_key(|(tag, _)| *tag);

  for (struct_tag_id, field_tag_ids) in &struct_entries {
    let layout = ctx.struct_layouts.layout_by_id(*struct_tag_id)?.clone();
    ctx.emit(Instruction::LocalGet(struct_tag_local));
    ctx.emit(Instruction::I32Const(*struct_tag_id as i32));
    ctx.emit(Instruction::I32Eq);
    ctx.begin_block_if();

    for (field_idx, field_tag_id) in field_tag_ids.iter().enumerate() {
      let val_slot_desc = if boxed_values {
        heap::pack_slot_desc(ContainerSlotKind::DynamicBoxed, true, heap::ScalarKindTag::Unknown)
      } else {
        let k = ctx
          .struct_layouts
          .field_slot_kinds
          .get(struct_tag_id)
          .and_then(|slots| slots.get(field_idx))
          .copied()
          .unwrap_or_else(|| match layout.fields[field_idx].kind {
            StructFieldKind::HeapPtrI32 | StructFieldKind::OptionHeapPtrI32 => ContainerSlotKind::ExactHeapPtr,
            StructFieldKind::BoxedF64 => ContainerSlotKind::DynamicBoxed,
            _ => ContainerSlotKind::PureScalar,
          });
        let scalar_tag = if k == ContainerSlotKind::PureScalar {
          match layout.fields[field_idx].kind {
            StructFieldKind::BoolU8 => heap::ScalarKindTag::Bool,
            StructFieldKind::TagU32 => heap::ScalarKindTag::Tag,
            StructFieldKind::UnitZero => heap::ScalarKindTag::Unit,
            StructFieldKind::ScalarF64
            | StructFieldKind::Int8
            | StructFieldKind::UInt8
            | StructFieldKind::Int16
            | StructFieldKind::UInt16
            | StructFieldKind::Int32
            | StructFieldKind::UInt32
            | StructFieldKind::Int64
            | StructFieldKind::UInt64 => heap::ScalarKindTag::Number,
            _ => heap::ScalarKindTag::Unknown,
          }
        } else {
          heap::ScalarKindTag::Unknown
        };
        heap::pack_slot_desc(k, false, scalar_tag)
      };
      let add_kv_kind = heap::pack_map_kv_header(
        heap::pack_slot_desc(ContainerSlotKind::PureScalar, false, heap::ScalarKindTag::Tag),
        val_slot_desc,
      );
      ctx.emit(Instruction::LocalGet(map_ptr));
      ctx.emit(f64_const(*field_tag_id as f64));
      emit_load_struct_field_as_repr(ctx, record_ptr, layout.fields[field_idx], NativeValRepr::F64);
      let scalar_kind = boxed_fields
        .as_ref()
        .and_then(|fields| fields.get(field_idx))
        .and_then(|(_, ty)| proven_scalar_kind(&expand_wasm_value_type(ty)))
        .or_else(|| {
          boxed_struct.then_some(match layout.fields[field_idx].kind {
            StructFieldKind::BoolU8 => Some("bool"),
            StructFieldKind::TagU32 => Some("tag"),
            StructFieldKind::UnitZero => Some("unit"),
            StructFieldKind::ScalarF64
            | StructFieldKind::Int8
            | StructFieldKind::UInt8
            | StructFieldKind::Int16
            | StructFieldKind::UInt16
            | StructFieldKind::Int32
            | StructFieldKind::UInt32
            | StructFieldKind::Int64
            | StructFieldKind::UInt64 => Some("number"),
            _ => None,
          })?
        });
      if let Some(kind) = scalar_kind {
        let raw = ctx.alloc_local();
        ctx.emit(Instruction::LocalSet(raw));
        lists::box_open_scalar(ctx, raw, kind);
      }
      ctx.emit(Instruction::I32Const(add_kv_kind as i32));
      ctx.emit(Instruction::Call(assoc_fn_idx));
      ctx.emit(Instruction::LocalSet(map_ptr));
    }

    ctx.emit(Instruction::End);
  }

  ctx.emit(Instruction::LocalGet(map_ptr));
  ctx.emit(Instruction::F64ConvertI32U);
  Ok(())
}

/// Match an instance against a definition ID or another instance's definition ID.
pub(super) fn emit_struct_matches(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(2, args, "&struct:matches? expects 2 args")?;
  enum MatchTargetMode {
    Definition,
    Instance,
    BoxedDynamic,
  }
  let target_ev = infer_wasm_evidence(ctx, &args[1]);
  let target_mode = if resolve_struct_ref(&args[1]).is_ok() {
    MatchTargetMode::Definition
  } else if let Some(annotation) = infer_wasm_static_type(ctx, &args[1]) {
    match annotation.as_ref() {
      CalcitTypeAnnotation::StructDef(_) => MatchTargetMode::Definition,
      CalcitTypeAnnotation::Struct(_, _) | CalcitTypeAnnotation::StructValue(_) => MatchTargetMode::Instance,
      CalcitTypeAnnotation::Custom(value) if **value == Calcit::tag("struct-def") => MatchTargetMode::Definition,
      CalcitTypeAnnotation::Custom(value) if **value == Calcit::tag("struct") => MatchTargetMode::Instance,
      _ if annotation.resolve_to_struct().is_some() => MatchTargetMode::Instance,
      _ if target_ev.storage == OpenStorage::Boxed => MatchTargetMode::BoxedDynamic,
      _ => return Err("E_WASM_STRUCT_IDENTITY: &struct:matches? needs a proven Struct or StructDef target representation".into()),
    }
  } else if target_ev.storage == OpenStorage::Boxed {
    MatchTargetMode::BoxedDynamic
  } else {
    return Err("E_WASM_STRUCT_IDENTITY: &struct:matches? needs a proven Struct or StructDef target representation".into());
  };

  // Evaluate both operands once in source order. Definitions already are IDs;
  // instances carry `[count:u32 @ 0][layout_id:u32 @ 4]`.
  let instance_ptr = emit_ptr_to_i32(ctx, &args[0])?;
  let instance_id = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(instance_ptr));
  ctx.emit(Instruction::I32Load(mem_arg_i32(4)));
  ctx.emit(Instruction::LocalSet(instance_id));

  let target_id = ctx.alloc_local_typed(ValType::I32);
  match target_mode {
    MatchTargetMode::Definition => {
      emit_expr(ctx, &args[1])?;
      ctx.emit(Instruction::I32TruncF64U);
    }
    MatchTargetMode::Instance => {
      let target_ptr = emit_ptr_to_i32(ctx, &args[1])?;
      ctx.emit(Instruction::LocalGet(target_ptr));
      ctx.emit(Instruction::I32Load(mem_arg_i32(4)));
    }
    MatchTargetMode::BoxedDynamic => {
      let target_ptr = emit_ptr_to_i32(ctx, &args[1])?;
      let target_tag = ctx.alloc_local_typed(ValType::I32);
      ctx.emit(Instruction::LocalGet(target_ptr));
      ctx.emit(Instruction::I32Const(4));
      ctx.emit(Instruction::I32Sub);
      ctx.emit(Instruction::I32Load(mem_arg_i32(0)));
      ctx.emit(Instruction::LocalTee(target_tag));
      ctx.emit(Instruction::I32Const(get_type_tag(ctx, "struct-def") as i32));
      ctx.emit(Instruction::I32Eq);
      ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::I32)));
      ctx.emit(Instruction::LocalGet(target_ptr));
      ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
      ctx.emit(Instruction::I32TruncF64U);
      ctx.emit(Instruction::Else);
      ctx.emit(Instruction::LocalGet(target_tag));
      ctx.emit(Instruction::I32Const(get_type_tag(ctx, "struct") as i32));
      ctx.emit(Instruction::I32Eq);
      ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::I32)));
      ctx.emit(Instruction::LocalGet(target_ptr));
      ctx.emit(Instruction::I32Load(mem_arg_i32(4)));
      ctx.emit(Instruction::Else);
      ctx.emit(Instruction::Unreachable);
      ctx.emit(Instruction::End);
      ctx.emit(Instruction::End);
    }
  }
  ctx.emit(Instruction::LocalSet(target_id));

  ctx.emit(Instruction::LocalGet(instance_id));
  ctx.emit(Instruction::LocalGet(target_id));
  ctx.emit(Instruction::I32Eq);

  // Ownerless targets retain structural matching; named targets require their
  // exact module-local identity. Dynamically creating definitions is unsupported.
  let structural_pairs = ctx
    .struct_layouts
    .ids
    .iter()
    .filter(|(target, _)| target.definition.is_none())
    .flat_map(|(target, target_id)| {
      ctx.struct_layouts.ids.iter().filter_map(move |(instance, instance_id)| {
        (instance_id != target_id && instance.name == target.name && instance.fields == target.fields)
          .then_some((*instance_id, *target_id))
      })
    })
    .collect::<Vec<_>>();
  for (instance, target) in structural_pairs {
    ctx.emit(Instruction::LocalGet(instance_id));
    ctx.emit(Instruction::I32Const(instance as i32));
    ctx.emit(Instruction::I32Eq);
    ctx.emit(Instruction::LocalGet(target_id));
    ctx.emit(Instruction::I32Const(target as i32));
    ctx.emit(Instruction::I32Eq);
    ctx.emit(Instruction::I32And);
    ctx.emit(Instruction::I32Or);
  }
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  ctx.block_depth += 1;
  ctx.emit(f64_const(1.0));
  ctx.emit(Instruction::Else);
  ctx.emit(f64_const(0.0));
  ctx.block_depth -= 1;
  ctx.emit(Instruction::End);
  Ok(())
}

/// Emit `&struct:contains? struct_value key_tag` — check if a field tag exists in a struct value.
pub(super) fn emit_struct_contains(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(2, args, "&struct:contains? requires 2 args (struct_value, key_tag)")?;
  let record_ptr = emit_ptr_to_i32(ctx, &args[0])?;

  let struct_tag_local = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(record_ptr));
  ctx.emit(Instruction::I32Load(mem_arg_i32(4)));
  ctx.emit(Instruction::LocalSet(struct_tag_local));

  let key_tag_local = ctx.alloc_local_typed(ValType::I32);
  emit_expr_as_repr(ctx, &args[1], NativeValRepr::TagI32)?;
  ctx.emit(Instruction::LocalSet(key_tag_local));

  let mut struct_entries = ctx
    .struct_layouts
    .field_tags
    .iter()
    .map(|(tag, fields)| (*tag, fields.clone()))
    .collect::<Vec<_>>();
  struct_entries.sort_by_key(|(tag, _)| *tag);

  for (struct_tag_id, field_tag_ids) in &struct_entries {
    ctx.emit(Instruction::LocalGet(struct_tag_local));
    ctx.emit(Instruction::I32Const(*struct_tag_id as i32));
    ctx.emit(Instruction::I32Eq);
    ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));

    for field_tag_id in field_tag_ids {
      ctx.emit(Instruction::LocalGet(key_tag_local));
      ctx.emit(Instruction::I32Const(*field_tag_id as i32));
      ctx.emit(Instruction::I32Eq);
      ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
      ctx.emit(f64_const(1.0));
      ctx.emit(Instruction::Else);
    }
    ctx.emit(f64_const(0.0));
    for _ in field_tag_ids {
      ctx.emit(Instruction::End);
    }

    ctx.emit(Instruction::Else);
  }

  ctx.emit(f64_const(0.0));
  for _ in &struct_entries {
    ctx.emit(Instruction::End);
  }
  Ok(())
}

// ---------------------------------------------------------------------------
// Enum operations
// ---------------------------------------------------------------------------

/// Emit `:: tag val0 val1 ...` — allocate an enum value in linear memory.
///
/// Compact layout: `[count:u32 @ 0][tag_id:u32 @ 4][payload_0:f64 @ 8]...`
/// `count` = number of payloads (excludes the tag itself).
pub(super) fn emit_enum_new_raw_i32(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<u32, String> {
  if args.is_empty() {
    return Err(":: requires at least a tag argument".into());
  }

  let static_tag_or_repr = match &args[0] {
    Calcit::Tag(t) => {
      let tag_str = t.to_string();
      let tag_id = *ctx
        .tag_index
        .get(&tag_str)
        .ok_or_else(|| format!("unknown tag in enum constructor: {tag_str}"))?;
      Ok(tag_id)
    }
    Calcit::Bool(b) => Ok(u32::from(*b)),
    other => match infer_wasm_static_type(ctx, other).map(|ty| CalcitTypeAnnotation::expand_schema_alias(&ty)) {
      Some(ty) if matches!(ty.as_ref(), CalcitTypeAnnotation::Bool) => Err(NativeValRepr::BoolI32),
      Some(ty) if matches!(ty.as_ref(), CalcitTypeAnnotation::Tag) => Err(NativeValRepr::TagI32),
      _ => return Err(format!("::: expected tag as first arg, got: {other}")),
    },
  };

  let payload = &args[1..];
  let payload_u16 = u16::try_from(payload.len()).map_err(|_| ":: enum payload count exceeds u16::MAX".to_owned())?;
  let total_size = ((1 + payload.len()) * 8) as i32;

  let ptr_local = ctx.alloc_local_typed(ValType::I32);
  emit_bump_alloc(ctx, total_size, ptr_local, "enum");

  match static_tag_or_repr {
    Ok(tag_id) => {
      emit_store_enum_header(ctx, ptr_local, payload_u16, 0, tag_id);
    }
    Err(tag_repr) => {
      ctx.emit(Instruction::LocalGet(ptr_local));
      ctx.emit(Instruction::I32Const(i32::from(payload_u16)));
      ctx.emit(Instruction::I32Store(mem_arg_i32(0)));

      let tag_local = ctx.alloc_local_typed(ValType::I32);
      emit_expr_as_repr(ctx, &args[0], tag_repr)?;
      ctx.emit(Instruction::LocalSet(tag_local));
      ctx.emit(Instruction::LocalGet(ptr_local));
      ctx.emit(Instruction::LocalGet(tag_local));
      ctx.emit(Instruction::I32Store(mem_arg_i32(4)));
    }
  }

  for (i, val) in payload.iter().enumerate() {
    let val_tmp = ctx.alloc_local();
    emit_storage_value(ctx, val, NativeValRepr::F64, &OpenStorage::Boxed)?;
    ctx.emit(Instruction::LocalSet(val_tmp));
    ctx.emit(Instruction::LocalGet(ptr_local));
    ctx.emit(Instruction::LocalGet(val_tmp));
    ctx.emit(Instruction::F64Store(mem_arg_f64(((1 + i) * 8) as u64)));
  }

  Ok(ptr_local)
}

pub(super) fn emit_enum_new(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  let ptr_local = emit_enum_new_raw_i32(ctx, args)?;
  ctx.emit(Instruction::LocalGet(ptr_local));
  ctx.emit(Instruction::F64ConvertI32U);
  Ok(())
}

fn emit_open_bool(ctx: &mut WasmGenCtx, expr: &Calcit) -> Result<(), String> {
  // A guard can prove Bool even when the incoming f64 still holds a box.
  let value = ctx.alloc_local_typed(ValType::I32);
  emit_expr_as_repr(ctx, expr, NativeValRepr::BoolI32)?;
  ctx.emit(Instruction::LocalSet(value));
  emit_box_bool_local(ctx, value);
  Ok(())
}

fn emit_box_bool_local(ctx: &mut WasmGenCtx, value: u32) {
  let boxed = ctx.alloc_local_typed(ValType::I32);
  emit_bump_alloc(ctx, 8, boxed, "bool");
  ctx.emit(Instruction::LocalGet(boxed));
  ctx.emit(Instruction::LocalGet(value));
  ctx.emit(Instruction::F64ConvertI32U);
  ctx.emit(Instruction::F64Store(mem_arg_f64(0)));
  ctx.emit(Instruction::LocalGet(boxed));
  ctx.emit(Instruction::F64ConvertI32U);
}

/// Emit `%:: enum_class tag payload...` — enum variant constructor.
///
/// Closed nominal enum variants with non-empty payloads receive a compact `layout_id >= 1`
/// from `EnumLayouts`. Generic variants with explicit Dynamic or Bool fields also need a descriptor
/// so erased updates can preserve scalar identity.
pub(super) fn emit_named_enum_new_raw_i32(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<u32, String> {
  if args.len() < 2 {
    return Err("%:: requires at least (enum_class tag) arguments".into());
  }

  let Calcit::Tag(tag) = &args[1] else {
    return Err(format!("%:: expected tag as second arg, got: {}", args[1]));
  };
  let tag_id = *ctx
    .tag_index
    .get(tag.ref_str())
    .ok_or_else(|| format!("unknown tag in enum constructor: {tag}"))?;
  let payload = &args[2..];
  let payload_u16 = u16::try_from(payload.len()).map_err(|_| "%:: enum payload count exceeds u16::MAX".to_owned())?;
  let definition = resolve_enum_ref(&args[0]).ok();
  let variant = definition.as_ref().and_then(|def| def.find_variant(tag));
  let compact = definition.as_ref().and_then(|def| {
    ctx
      .enum_layouts
      .get_for_def(def, tag.ref_str(), payload.len())
      .map(|(id, layout)| (id, layout.clone()))
  });
  let (layout_id, total_size) = match compact.as_ref() {
    Some((id, layout)) => (
      *id,
      i32::try_from(layout.payload_bytes).map_err(|_| "Compact Enum layout exceeds i32 size".to_owned())?,
    ),
    None => (0, (1 + i32::from(payload_u16)) * 8),
  };
  let ptr_local = ctx.alloc_local_typed(ValType::I32);
  emit_bump_alloc(ctx, total_size, ptr_local, "enum");
  emit_store_enum_header(ctx, ptr_local, payload_u16, layout_id, tag_id);
  for (i, val) in payload.iter().enumerate() {
    let field = compact.as_ref().map(|(_, layout)| layout.fields[i]);
    let is_dynamic = variant
      .and_then(|v| v.payload_types().get(i))
      .is_some_and(|ty| matches!(ty.as_ref(), CalcitTypeAnnotation::Dynamic));
    let box_bool = is_dynamic && enum_value_is_bool(ctx, val);
    if let Some(field) = field
      && !is_dynamic
    {
      emit_store_struct_field_expr(ctx, ptr_local, field, val)?;
      continue;
    }
    let value = ctx.alloc_local();
    if box_bool {
      emit_open_bool(ctx, val)?;
    } else if is_dynamic {
      emit_storage_value(ctx, val, NativeValRepr::F64, &OpenStorage::Boxed)?;
    } else {
      emit_expr(ctx, val)?;
    }
    ctx.emit(Instruction::LocalSet(value));
    ctx.emit(Instruction::LocalGet(ptr_local));
    ctx.emit(Instruction::LocalGet(value));
    let offset = field.map_or(((1 + i) * 8) as u64, |f| u64::from(f.offset));
    ctx.emit(Instruction::F64Store(mem_arg_f64(offset)));
  }
  Ok(ptr_local)
}

pub(super) fn emit_named_enum_new(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  let ptr_local = emit_named_enum_new_raw_i32(ctx, args)?;
  ctx.emit(Instruction::LocalGet(ptr_local));
  ctx.emit(Instruction::F64ConvertI32U);
  Ok(())
}

/// Load 0-based enum payload slot as boxed `f64`, handling both legacy (`layout_id == 0`)
/// and compact (`layout_id >= 1`) enums.
pub(super) fn emit_load_enum_payload_as_f64(ctx: &mut WasmGenCtx, enum_ptr: u32, payload_index: usize) {
  if ctx.enum_layouts.max_layout_id > 0 {
    ctx.emit(Instruction::LocalGet(enum_ptr));
    ctx.emit(Instruction::I32Const(payload_index as i32));
    ctx.call_rt("__rt_enum_load_payload");
  } else {
    ctx.emit(Instruction::LocalGet(enum_ptr));
    ctx.emit(Instruction::F64Load(mem_arg_f64(((1 + payload_index) * 8) as u64)));
  }
}

/// Allocate a legacy (`layout_id == 0`) enum from already-evaluated `f64` payload locals.
pub(super) fn emit_alloc_legacy_enum_from_f64_locals(ctx: &mut WasmGenCtx, tag_id: u32, values: &[u32]) -> Result<u32, String> {
  let payload_u16 = u16::try_from(values.len()).map_err(|_| "Enum payload count exceeds u16::MAX".to_owned())?;
  let enum_ptr = ctx.alloc_local_typed(ValType::I32);
  emit_bump_alloc(ctx, ((1 + values.len()) * 8) as i32, enum_ptr, "enum");
  emit_store_enum_header(ctx, enum_ptr, payload_u16, 0, tag_id);
  for (payload_index, value) in values.iter().enumerate() {
    ctx.emit(Instruction::LocalGet(enum_ptr));
    ctx.emit(Instruction::LocalGet(*value));
    ctx.emit(Instruction::F64Store(mem_arg_f64(((1 + payload_index) * 8) as u64)));
  }
  Ok(enum_ptr)
}

/// Allocate a nominal enum variant from already-evaluated `f64` payload locals, using compact
/// `EnumLayouts` when registered and falling back to `layout_id == 0` otherwise.
pub(super) fn emit_alloc_nominal_enum_from_f64_locals(
  ctx: &mut WasmGenCtx,
  nominal: &CalcitEnumDef,
  variant_tag: &str,
  tag_id: u32,
  values: &[u32],
) -> Result<u32, String> {
  let payload_u16 = u16::try_from(values.len()).map_err(|_| "Enum payload count exceeds u16::MAX".to_owned())?;
  if let Some((layout_id, layout)) = ctx
    .enum_layouts
    .get_for_def(nominal, variant_tag, values.len())
    .map(|(id, l)| (id, l.clone()))
  {
    let enum_ptr = ctx.alloc_local_typed(ValType::I32);
    let total_size = i32::try_from(layout.payload_bytes).map_err(|_| "Compact Enum layout exceeds i32 size".to_owned())?;
    emit_bump_alloc(ctx, total_size, enum_ptr, "enum");
    emit_store_enum_header(ctx, enum_ptr, payload_u16, layout_id, tag_id);
    for (field, value_local) in layout.fields.iter().zip(values) {
      emit_store_struct_field_from_f64_local(ctx, enum_ptr, *field, *value_local);
    }
    Ok(enum_ptr)
  } else {
    emit_alloc_legacy_enum_from_f64_locals(ctx, tag_id, values)
  }
}

// Load the descriptor for a one-based field index. Layout zero, the tag,
// and out-of-range indices have no field metadata.
fn emit_enum_field_metadata(ctx: &mut WasmGenCtx, src: u32, idx: u32) {
  let desc = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(src));
  ctx.emit(Instruction::I32Load16U(mem_arg_i16(2)));
  ctx.emit(Instruction::I32Const(12));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Const(ctx.enum_layouts.desc_table_base));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalSet(desc));
  ctx.emit(Instruction::LocalGet(idx));
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::I32Sub);
  ctx.emit(Instruction::LocalGet(desc));
  ctx.emit(Instruction::I32Load(mem_arg_i32(4)));
  ctx.emit(Instruction::I32LtU);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::I32)));
  ctx.emit(Instruction::LocalGet(desc));
  ctx.emit(Instruction::I32Load(mem_arg_i32(8)));
  ctx.emit(Instruction::LocalGet(idx));
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::I32Sub);
  ctx.emit(Instruction::I32Const(STRUCT_FIELD_META_STRIDE));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::I32Load(mem_arg_i32(0)));
  ctx.emit(Instruction::Else);
  ctx.emit(Instruction::I32Const(0));
  ctx.emit(Instruction::End);
}

fn emit_box_erased_bool_field(ctx: &mut WasmGenCtx, ptr: u32, index: u32) {
  let raw = ctx.alloc_local();
  ctx.emit(Instruction::LocalSet(raw));
  emit_enum_field_metadata(ctx, ptr, index);
  ctx.emit(Instruction::I32Const(STRUCT_FIELD_KIND_SHIFT));
  ctx.emit(Instruction::I32ShrU);
  ctx.emit(Instruction::I32Const(STRUCT_FIELD_KIND_MASK));
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::I32Const(StructFieldKind::BoolU8 as i32));
  ctx.emit(Instruction::I32Eq);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  let value = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(raw));
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::LocalSet(value));
  emit_box_bool_local(ctx, value);
  ctx.emit(Instruction::Else);
  ctx.emit(Instruction::LocalGet(raw));
  ctx.emit(Instruction::End);
}

fn emit_enum_head(ctx: &mut WasmGenCtx, ptr: u32, erased: bool, boxed_tag: bool, repr: NativeValRepr) {
  ctx.emit(Instruction::LocalGet(ptr));
  ctx.emit(Instruction::I32Load(mem_arg_i32(4)));
  if erased || boxed_tag {
    let head = ctx.alloc_local_typed(ValType::I32);
    ctx.emit(Instruction::LocalTee(head));
    ctx.emit(Instruction::I32Const(1));
    ctx.emit(Instruction::I32LeU);
    ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
    emit_box_bool_local(ctx, head);
    ctx.emit(Instruction::Else);
    if boxed_tag {
      let raw = ctx.alloc_local();
      ctx.emit(Instruction::LocalGet(head));
      ctx.emit(Instruction::F64ConvertI32U);
      ctx.emit(Instruction::LocalSet(raw));
      lists::box_open_scalar(ctx, raw, "tag");
    } else {
      ctx.emit(Instruction::LocalGet(head));
      ctx.emit(Instruction::F64ConvertI32U);
    }
    ctx.emit(Instruction::End);
    if boxed_tag && repr != NativeValRepr::F64 {
      emit_unbox_f64_to_repr(ctx, repr);
    }
  } else {
    emit_convert_repr(ctx, NativeValRepr::TagI32, repr);
  }
}

/// Reject NaN, negative, fractional, or out-of-range (> payload count) enum indices.
fn emit_validate_enum_index_f64(ctx: &mut WasmGenCtx, ptr: u32, idx_f64: u32) {
  ctx.emit(Instruction::LocalGet(idx_f64));
  ctx.emit(f64_const(0.0));
  ctx.emit(Instruction::F64Ge);
  ctx.emit(Instruction::LocalGet(idx_f64));
  ctx.emit(Instruction::LocalGet(idx_f64));
  ctx.emit(Instruction::F64Trunc);
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::LocalGet(idx_f64));
  ctx.emit(Instruction::LocalGet(ptr));
  ctx.emit(Instruction::I32Load16U(mem_arg_i16(0)));
  ctx.emit(Instruction::F64ConvertI32U);
  ctx.emit(Instruction::F64Le);
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::I32Eqz);
  ctx.begin_block_if();
  ctx.emit(Instruction::Unreachable);
  ctx.emit(Instruction::End);
}

/// Emit `&enum:nth enum_value idx` in the requested representation.
///
/// Header layout: `[count:u16 @ 0][layout_id:u16 @ 2][tag:u32 @ 4]`.
/// `idx == 0` returns tag (`I32Load(4)`), `1 <= idx <= count` returns
/// `payload[idx - 1]`, and out-of-range/invalid indices trap.
pub(super) fn emit_enum_nth_as_repr(ctx: &mut WasmGenCtx, args: &[Calcit], dst_repr: NativeValRepr) -> Result<(), String> {
  expect_arity(2, args, "&enum:nth requires 2 args (enum_value, index)")?;
  let arg0_ev = infer_wasm_evidence(ctx, &args[0]);
  let synth = Calcit::List(Arc::new(calcit_core::calcit::CalcitList::from(&[
    Calcit::Proc(CalcitProc::NativeEnumNth),
    args[0].clone(),
    args[1].clone(),
  ])));
  let result_ev = infer_wasm_evidence(ctx, &synth);
  let erased = dst_repr == NativeValRepr::F64 && matches!(arg0_ev.annotation.as_ref(), CalcitTypeAnnotation::AnonymousEnum);
  let boxed_head = arg0_ev.storage == OpenStorage::Boxed
    && !arg0_ev.has_nominal_enum_type()
    && !arg0_ev
      .enum_slots
      .as_ref()
      .and_then(|shape| shape.fixed_slots()?.first())
      .is_some_and(|head| matches!(head.ty.as_ref(), CalcitTypeAnnotation::Tag));
  let use_boxed_payload_load = dst_repr == NativeValRepr::F64
    && (arg0_ev.storage == OpenStorage::Boxed
      || result_ev.storage == OpenStorage::Boxed
      || matches!(
        expand_wasm_value_type(&arg0_ev.annotation).as_ref(),
        CalcitTypeAnnotation::AnonymousEnum | CalcitTypeAnnotation::Dynamic
      )
      || matches!(
        expand_wasm_value_type(&result_ev.annotation).as_ref(),
        CalcitTypeAnnotation::Dynamic
      ));
  if let Calcit::Number(n) = &args[1] {
    let ptr = emit_ptr_to_i32(ctx, &args[0])?;
    if n.is_finite()
      && *n >= 0.0
      && n.fract() == 0.0
      && *n <= (u32::MAX / 8) as f64
      && let Some(byte_offset) = (*n as usize).checked_mul(8)
    {
      let idx = *n as usize;
      if idx == 0 {
        emit_enum_head(ctx, ptr, erased, boxed_head, dst_repr);
      } else {
        ctx.emit(Instruction::LocalGet(ptr));
        ctx.emit(Instruction::I32Load16U(mem_arg_i16(0)));
        ctx.emit(Instruction::I32Const(idx as i32));
        ctx.emit(Instruction::I32LtU);
        ctx.begin_block_if();
        ctx.emit(Instruction::Unreachable);
        ctx.emit(Instruction::End);
        if use_boxed_payload_load {
          ctx.emit(Instruction::LocalGet(ptr));
          ctx.emit(Instruction::I32Const((idx - 1) as i32));
          ctx.call_rt("__rt_enum_load_payload_boxed");
        } else if ctx.enum_layouts.max_layout_id > 0 {
          ctx.emit(Instruction::LocalGet(ptr));
          ctx.emit(Instruction::I32Const((idx - 1) as i32));
          ctx.call_rt("__rt_enum_load_payload");
        } else {
          ctx.emit(Instruction::LocalGet(ptr));
          ctx.emit(Instruction::F64Load(mem_arg_f64(byte_offset as u64)));
        }
        if erased && !use_boxed_payload_load && ctx.enum_layouts.max_layout_id > 0 {
          let index = ctx.alloc_i32(idx as i32);
          emit_box_erased_bool_field(ctx, ptr, index);
        }
        emit_unbox_f64_to_repr(ctx, dst_repr);
      }
    } else {
      ctx.emit(Instruction::Unreachable);
    }
    return Ok(());
  }

  let ptr = emit_ptr_to_i32(ctx, &args[0])?;
  let idx_f64 = ctx.alloc_local();
  equality::emit_number_expr_unboxed(ctx, &args[1])?;
  ctx.emit(Instruction::LocalSet(idx_f64));

  emit_validate_enum_index_f64(ctx, ptr, idx_f64);

  let idx_local = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(idx_f64));
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::LocalSet(idx_local));

  ctx.emit(Instruction::LocalGet(idx_local));
  ctx.emit(Instruction::I32Eqz);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  emit_enum_head(ctx, ptr, erased, boxed_head, NativeValRepr::F64);
  ctx.emit(Instruction::Else);
  if use_boxed_payload_load {
    ctx.emit(Instruction::LocalGet(ptr));
    ctx.emit(Instruction::LocalGet(idx_local));
    ctx.emit(Instruction::I32Const(1));
    ctx.emit(Instruction::I32Sub);
    ctx.call_rt("__rt_enum_load_payload_boxed");
  } else if ctx.enum_layouts.max_layout_id > 0 {
    ctx.emit(Instruction::LocalGet(ptr));
    ctx.emit(Instruction::LocalGet(idx_local));
    ctx.emit(Instruction::I32Const(1));
    ctx.emit(Instruction::I32Sub);
    ctx.call_rt("__rt_enum_load_payload");
  } else {
    ctx.emit(Instruction::LocalGet(ptr));
    ctx.emit(Instruction::LocalGet(idx_local));
    ctx.emit(Instruction::I32Const(8));
    ctx.emit(Instruction::I32Mul);
    ctx.emit(Instruction::I32Add);
    ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
  }
  ctx.emit(Instruction::End);
  if erased && !use_boxed_payload_load && ctx.enum_layouts.max_layout_id > 0 {
    emit_box_erased_bool_field(ctx, ptr, idx_local);
  }
  emit_unbox_f64_to_repr(ctx, dst_repr);
  Ok(())
}

pub(super) fn emit_enum_nth(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  emit_enum_nth_as_repr(ctx, args, NativeValRepr::F64)?;
  if args.len() == 2 {
    let synth = Calcit::List(Arc::new(calcit_core::calcit::CalcitList::from(&[
      Calcit::Proc(CalcitProc::NativeEnumNth),
      args[0].clone(),
      args[1].clone(),
    ])));
    let ev = infer_wasm_evidence(ctx, &synth);
    if ev.storage != OpenStorage::Boxed {
      let ty = expand_wasm_value_type(ev.scalar_origin.as_ref().unwrap_or(&ev.annotation));
      let tag = heap::ScalarKindTag::from_type_annotation(&ty);
      if tag != heap::ScalarKindTag::Unknown {
        let local = ctx.alloc_local();
        ctx.emit(Instruction::LocalSet(local));
        heap::emit_unbox_local_by_scalar_tag(ctx, local, tag);
        ctx.emit(Instruction::LocalGet(local));
      }
    }
  }
  Ok(())
}

pub(super) fn emit_enum_params(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(1, args, "&enum:params expects 1 arg")?;
  let receiver = infer_wasm_evidence(ctx, &args[0]);
  let Some((list_ty, slot_kind)) = receiver.projected_enum_list() else {
    if receiver.storage == OpenStorage::Boxed {
      let src = emit_ptr_to_i32(ctx, &args[0])?;
      ctx.emit(Instruction::LocalGet(src));
      ctx.call_rt("__rt_enum_params_boxed");
      return Ok(());
    }
    return Err("E_WASM_NIL_TYPE_EVIDENCE: &enum:params requires a known homogeneous enum payload".into());
  };
  let elem_desc = match list_ty.as_ref() {
    CalcitTypeAnnotation::List(elem) if slot_kind == ContainerSlotKind::PureScalar => {
      let stag = heap::ScalarKindTag::from_type_annotation(&expand_wasm_value_type(elem));
      heap::pack_slot_desc(ContainerSlotKind::PureScalar, false, stag)
    }
    _ => slot_kind as u32,
  };
  let src = emit_ptr_to_i32(ctx, &args[0])?;
  if ctx.enum_layouts.max_layout_id > 0
    || receiver.has_nominal_enum_type()
    || receiver.enum_slots.as_ref().is_some_and(EnumConstructorShape::has_boxed_scalar)
  {
    // Nominal constructors may pack fields at sub-f64 offsets, and anonymous
    // constructors box scalar payloads. Use the runtime layout and slot evidence.
    let mut fields = Vec::new();
    for (index, slot) in receiver
      .enum_slots
      .as_ref()
      .and_then(EnumConstructorShape::fixed_slots)
      .unwrap_or_default()
      .iter()
      .skip(1)
      .enumerate()
    {
      let value = ctx.alloc_local();
      emit_load_enum_payload_as_f64(ctx, src, index);
      ctx.emit(Instruction::LocalSet(value));
      let expanded_slot = expand_wasm_value_type(&slot.ty);
      let is_scalar_slot = proven_scalar_kind(&expanded_slot).is_some()
        || matches!(
          expanded_slot.as_ref(),
          CalcitTypeAnnotation::Nullable(inner, NullableOrigin::Inferred)
            if matches!(expand_wasm_value_type(inner).as_ref(), CalcitTypeAnnotation::Tag)
        );
      if slot.boxed_by_constructor && is_scalar_slot {
        // The constructor proves this is a box. Never inspect an unboxed Number as an address.
        ctx.emit(Instruction::LocalGet(value));
        ctx.emit(Instruction::I32TruncF64U);
        ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
        ctx.emit(Instruction::LocalSet(value));
      } else if proven_scalar_kind(&expanded_slot) == Some("bool") {
        emit_unbox_scalar_if_tag(ctx, value, "bool", false);
      }
      fields.push(value);
    }
    let list = lists::emit_list_from_locals_desc(ctx, &fields, elem_desc);
    ctx.emit(Instruction::LocalGet(list));
    return Ok(());
  }
  let count = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(src));
  ctx.emit(Instruction::I32Load16U(mem_arg_i16(0)));
  ctx.emit(Instruction::LocalSet(count));
  let elem_desc_local = ctx.alloc_i32(elem_desc as i32);
  let dst = emit_alloc_typed_list_dyn(ctx, count, elem_desc_local);
  // Proven anonymous constructors use layout zero: an eight-byte header followed by f64 slots.
  let src_payload = emit_addr_offset(ctx, src, 8);
  let dst_elements = emit_addr_offset(ctx, dst, 8);
  emit_copy_f64_loop(ctx, dst_elements, src_payload, count);
  ctx.ptr_to_f64(dst);
  Ok(())
}

/// Emit `&enum:count enum_value` — returns payload count + 1 (tag counts as element 0).
pub(super) fn emit_enum_count(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(1, args, "&enum:count expects 1 arg")?;
  let ptr = emit_ptr_to_i32(ctx, &args[0])?;
  ctx.emit(Instruction::LocalGet(ptr));
  ctx.emit(Instruction::I32Load16U(mem_arg_i16(0)));
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::F64ConvertI32U);
  Ok(())
}

fn enum_value_is_bool(ctx: &WasmGenCtx, value: &Calcit) -> bool {
  infer_wasm_value_evidence(ctx, value).is_some_and(|ev| {
    matches!(
      expand_wasm_value_type(ev.scalar_origin.as_ref().unwrap_or(&ev.annotation)).as_ref(),
      CalcitTypeAnnotation::Bool
    )
  })
}

pub(super) fn emit_enum_assoc(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(3, args, "&enum:assoc expects 3 args")?;
  let src = emit_ptr_to_i32(ctx, &args[0])?;
  let idx_f64 = ctx.alloc_local();
  equality::emit_number_expr_unboxed(ctx, &args[1])?;
  ctx.emit(Instruction::LocalSet(idx_f64));
  emit_validate_enum_index_f64(ctx, src, idx_f64);
  let idx = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(idx_f64));
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::LocalSet(idx));
  let val = ctx.alloc_local();
  let value_ev = infer_wasm_evidence(ctx, &args[2]);
  let value_ty = expand_wasm_value_type(value_ev.scalar_origin.as_ref().unwrap_or(&value_ev.annotation));
  if let Some(kind) = proven_scalar_kind(&value_ty)
    && value_ev.storage != OpenStorage::Boxed
  {
    let raw = ctx.alloc_local();
    if kind == "bool" {
      emit_expr_as_repr(ctx, &args[2], NativeValRepr::BoolI32)?;
      ctx.emit(Instruction::F64ConvertI32U);
    } else {
      emit_expr(ctx, &args[2])?;
    }
    ctx.emit(Instruction::LocalSet(raw));
    let should_box = ctx.alloc_local_typed(ValType::I32);
    ctx.emit(Instruction::LocalGet(idx));
    if ctx.enum_layouts.max_layout_id > 0 {
      ctx.emit(Instruction::I32Const(0));
      ctx.emit(Instruction::I32Ne);
      ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::I32)));
      let layout_id = emit_load_enum_layout_id_i32(ctx, src);
      ctx.emit(Instruction::LocalGet(layout_id));
      ctx.emit(Instruction::I32Eqz);
      if !ctx.enum_layouts.open_fields.is_empty() {
        ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::I32)));
        ctx.emit(Instruction::I32Const(1));
        ctx.emit(Instruction::Else);
        emit_enum_field_metadata(ctx, src, idx);
        ctx.emit(Instruction::I32Const(OPEN_ENUM_FIELD_FLAG as i32));
        ctx.emit(Instruction::I32And);
        ctx.emit(Instruction::End);
      }
      ctx.emit(Instruction::Else);
      ctx.emit(Instruction::I32Const(0));
      ctx.emit(Instruction::End);
    }
    ctx.emit(Instruction::LocalSet(should_box));
    ctx.emit(Instruction::LocalGet(should_box));
    ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
    lists::box_open_scalar(ctx, raw, kind);
    ctx.emit(Instruction::Else);
    ctx.emit(Instruction::LocalGet(raw));
    ctx.emit(Instruction::End);
  } else {
    emit_expr(ctx, &args[2])?;
  }
  ctx.emit(Instruction::LocalSet(val));

  ctx.emit(Instruction::LocalGet(src));
  ctx.emit(Instruction::LocalGet(idx));
  ctx.emit(Instruction::LocalGet(val));
  ctx.call_rt("__rt_enum_assoc");
  ctx.emit(Instruction::F64ConvertI32U);
  Ok(())
}

pub(super) fn enum_identity_tag(enum_def: &CalcitEnumDef) -> String {
  let def_ref = match enum_def.definition_ref() {
    Some(r) => format!("1:{r}"),
    None => "0:".to_owned(),
  };
  let generics = enum_def.generics().iter().map(|g| g.as_ref()).collect::<Vec<_>>().join(",");
  let bounds = enum_def
    .where_bounds()
    .iter()
    .map(|b| {
      let traits = b.traits.iter().map(|t| t.name.ref_str()).collect::<Vec<_>>().join("+");
      format!("{}:{traits}", b.name)
    })
    .collect::<Vec<_>>()
    .join(",");
  let variants = enum_def
    .variants()
    .iter()
    .map(|v| {
      let payloads = v
        .payload_types()
        .iter()
        .map(|t| format!("{}", t.to_type_edn()))
        .collect::<Vec<_>>()
        .join(",");
      format!("{}:{:08}:[{}]", v.tag, v.payload_types().len(), payloads)
    })
    .collect::<Vec<_>>()
    .join(";");
  format!(
    "__enum_def__:{}:{}:{:08}:<{}>:{:08}:<{}>:{:08}:{{{}}}",
    def_ref,
    enum_def.name(),
    enum_def.generics().len(),
    generics,
    enum_def.where_bounds().len(),
    bounds,
    enum_def.variants().len(),
    variants
  )
}

pub(super) fn resolve_enum_ref(node: &Calcit) -> Result<CalcitEnumDef, String> {
  match node {
    Calcit::EnumDef(e) => Ok(e.as_ref().clone()),
    Calcit::Import(CalcitImport { ns, def, .. }) => {
      if let Some(Calcit::EnumDef(e)) = program::lookup_runtime_ready(ns, def) {
        return Ok(e.as_ref().clone());
      }
      if let Some(compiled) = program::lookup_compiled_def(ns, def) {
        if let Calcit::EnumDef(e) = &compiled.codegen_form {
          return Ok(e.as_ref().clone());
        }
        if let Calcit::EnumDef(e) = &compiled.preprocessed_code {
          return Ok(e.as_ref().clone());
        }
      }
      Err(format!("cannot resolve enum reference {ns}/{def}"))
    }
    other => Err(format!("expected enum reference, got: {other}")),
  }
}

pub(super) fn emit_enum_definition(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(1, args, "&enum:definition expects 1 arg")?;
  let value_type = infer_wasm_static_type(ctx, &args[0]).map(|ty| expand_wasm_value_type(&ty));
  if let Some(enum_def) = value_type.as_deref().and_then(|ty| ty.resolve_to_enum()) {
    emit_expr(ctx, &args[0])?;
    ctx.emit(Instruction::Drop);
    let enum_key = enum_identity_tag(&enum_def);
    let tag_id = *ctx
      .tag_index
      .get(&enum_key)
      .ok_or_else(|| format!("unknown enum definition tag in WASM: {}", enum_def.name()))?;
    let def_local = ctx.alloc_local();
    ctx.emit(f64_const(tag_id as f64));
    ctx.emit(Instruction::LocalSet(def_local));
    return emit_option_enum(ctx, Some(def_local));
  }
  let value_ev = infer_wasm_evidence(ctx, &args[0]);
  if matches!(value_type.as_deref(), Some(CalcitTypeAnnotation::AnonymousEnum)) || value_ev.storage == OpenStorage::Boxed {
    let value = if matches!(value_type.as_deref(), Some(CalcitTypeAnnotation::AnonymousEnum)) {
      let value = ctx.alloc_local_typed(ValType::I32);
      emit_expr_as_repr(ctx, &args[0], NativeValRepr::HeapPtrI32)?;
      ctx.emit(Instruction::LocalSet(value));
      value
    } else {
      let raw = ctx.alloc_local();
      emit_expr(ctx, &args[0])?;
      ctx.emit(Instruction::LocalSet(raw));
      let is_heap = emit_is_heap_value(ctx, raw);
      ctx.emit(Instruction::LocalGet(is_heap));
      ctx.emit(Instruction::I32Eqz);
      ctx.begin_block_if();
      ctx.emit(Instruction::Unreachable);
      ctx.emit(Instruction::End);
      let ptr = ctx.alloc_local_typed(ValType::I32);
      ctx.emit(Instruction::LocalGet(raw));
      ctx.emit(Instruction::I32TruncF64U);
      ctx.emit(Instruction::LocalTee(ptr));
      ctx.emit(Instruction::I32Const(4));
      ctx.emit(Instruction::I32Sub);
      ctx.emit(Instruction::I32Load(mem_arg_i32(0)));
      ctx.emit(Instruction::I32Const(get_type_tag(ctx, "enum") as i32));
      ctx.emit(Instruction::I32Ne);
      ctx.begin_block_if();
      ctx.emit(Instruction::Unreachable);
      ctx.emit(Instruction::End);
      ptr
    };
    let layout = emit_load_enum_layout_id_i32(ctx, value);
    let identity = ctx.alloc_local();
    let table = ctx
      .enum_layouts
      .identity_table
      .ok_or("missing enum identity table for reflection")?;
    ctx.emit(Instruction::LocalGet(layout));
    ctx.emit(Instruction::I32Const(8));
    ctx.emit(Instruction::I32Mul);
    ctx.emit(Instruction::I32Load(mem_arg_i32(table as u64)));
    ctx.emit(Instruction::F64ConvertI32U);
    ctx.emit(Instruction::LocalSet(identity));
    ctx.emit(Instruction::LocalGet(identity));
    ctx.emit(f64_const(0.0));
    ctx.emit(Instruction::F64Ne);
    ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
    emit_option_enum(ctx, Some(identity))?;
    ctx.emit(Instruction::Else);
    emit_option_enum(ctx, None)?;
    ctx.emit(Instruction::End);
    return Ok(());
  }
  Err("Enum operation &enum:definition not yet supported in WASM codegen".into())
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn struct_layout_packs_fields_by_descending_alignment_with_unit_zero() {
    let kinds = [
      StructFieldKind::UnitZero,
      StructFieldKind::BoolU8,
      StructFieldKind::Int16,
      StructFieldKind::BoxedF64,
      StructFieldKind::Int32,
      StructFieldKind::TagU32,
      StructFieldKind::Int8,
      StructFieldKind::HeapPtrI32,
      StructFieldKind::UInt64,
    ];
    let layout = StructLayout::compute(&kinds).expect("layout should compute");
    assert_eq!(layout.payload_bytes, 40);
    assert_eq!(
      layout.fields[0],
      StructFieldLayout {
        offset: 0,
        kind: StructFieldKind::UnitZero
      }
    );
    assert_eq!(
      layout.fields[3],
      StructFieldLayout {
        offset: 8,
        kind: StructFieldKind::BoxedF64
      }
    );
    assert_eq!(
      layout.fields[8],
      StructFieldLayout {
        offset: 16,
        kind: StructFieldKind::UInt64
      }
    );
    assert_eq!(
      layout.fields[4],
      StructFieldLayout {
        offset: 24,
        kind: StructFieldKind::Int32
      }
    );
    assert_eq!(
      layout.fields[5],
      StructFieldLayout {
        offset: 28,
        kind: StructFieldKind::TagU32
      }
    );
    assert_eq!(
      layout.fields[7],
      StructFieldLayout {
        offset: 32,
        kind: StructFieldKind::HeapPtrI32
      }
    );
    assert_eq!(
      layout.fields[2],
      StructFieldLayout {
        offset: 36,
        kind: StructFieldKind::Int16
      }
    );
    assert_eq!(
      layout.fields[1],
      StructFieldLayout {
        offset: 38,
        kind: StructFieldKind::BoolU8
      }
    );
    assert_eq!(
      layout.fields[6],
      StructFieldLayout {
        offset: 39,
        kind: StructFieldKind::Int8
      }
    );
  }

  #[test]
  fn struct_layout_pads_small_and_empty_structs_to_eight_byte_multiples() {
    let empty = StructLayout::compute(&[]).expect("empty struct");
    assert_eq!(empty.payload_bytes, 8);
    assert!(empty.fields.is_empty());

    let unit_only = StructLayout::compute(&[StructFieldKind::UnitZero]).expect("unit-only struct");
    assert_eq!(unit_only.payload_bytes, 8);
    assert_eq!(unit_only.fields[0].offset, 0);

    let single_bool = StructLayout::compute(&[StructFieldKind::BoolU8]).expect("single bool");
    assert_eq!(single_bool.payload_bytes, 16);
    assert_eq!(single_bool.fields[0].offset, 8);

    let packed_16 = StructLayout::compute(&[
      StructFieldKind::BoolU8,
      StructFieldKind::UInt8,
      StructFieldKind::Int16,
      StructFieldKind::TagU32,
    ])
    .expect("packed 16-byte struct");
    assert_eq!(packed_16.payload_bytes, 16);
    assert_eq!(packed_16.fields[3].offset, 8);
    assert_eq!(packed_16.fields[2].offset, 12);
    assert_eq!(packed_16.fields[0].offset, 14);
    assert_eq!(packed_16.fields[1].offset, 15);
  }

  #[test]
  fn struct_layouts_serialize_descriptor_table_aligns_heap_start_and_packs_metadata() {
    let mut layouts = StructLayouts::default();
    let id1 = StructIdentity {
      name: "Empty".into(),
      definition: Some("app/Empty".into()),
      fields: vec![],
    };
    let id2 = StructIdentity {
      name: "Packed".into(),
      definition: Some("app/Packed".into()),
      fields: vec!["flag".into(), "tag".into(), "unit".into()],
    };
    layouts.ids.insert(id1, 1);
    layouts.ids.insert(id2, 2);
    layouts.layouts.insert(1, StructLayout::compute(&[]).unwrap());
    let layout2 = StructLayout::compute(&[StructFieldKind::BoolU8, StructFieldKind::TagU32, StructFieldKind::UnitZero]).unwrap();
    layouts.layouts.insert(2, layout2.clone());

    let mut data_segment = vec![0xAAu8; 3];
    let mut heap_start = HEAP_BASE + 3;
    layouts.serialize_descriptor_table(&mut data_segment, &mut heap_start);

    assert_eq!(layouts.max_layout_id, 2);
    assert_eq!(layouts.desc_table_base % 4, 0);
    assert_eq!(heap_start % 8, 0);
    assert_eq!(heap_start, HEAP_BASE + data_segment.len() as i32);

    let read_u32 = |addr: i32| -> u32 {
      let off = (addr - HEAP_BASE) as usize;
      u32::from_le_bytes(data_segment[off..off + 4].try_into().unwrap())
    };
    assert_eq!(read_u32(layouts.desc_table_base + 12), 8);
    assert_eq!(read_u32(layouts.desc_table_base + 16), 0);
    assert_eq!(read_u32(layouts.desc_table_base + 20), 0);

    let meta_ptr = read_u32(layouts.desc_table_base + 32) as i32;
    assert_eq!(read_u32(layouts.desc_table_base + 24), layout2.payload_bytes);
    assert_eq!(read_u32(layouts.desc_table_base + 28), 3);
    assert_ne!(meta_ptr, 0);

    for (idx, field) in layout2.fields.iter().enumerate() {
      let packed = read_u32(meta_ptr + (idx as i32) * STRUCT_FIELD_META_STRIDE) as i32;
      assert_eq!((packed & STRUCT_FIELD_OFFSET_MASK) as u32, field.offset);
      assert_eq!(
        ((packed >> STRUCT_FIELD_KIND_SHIFT) & STRUCT_FIELD_KIND_MASK) as u8,
        field.kind as u8
      );
    }
  }

  #[test]
  fn collect_struct_layouts_includes_reachable_extra_exprs() {
    use cirru_edn::EdnTag;

    let anonymous_struct = Arc::new(CalcitStructDef::from_fields(EdnTag::new("MethodBox"), vec![EdnTag::new("value")]));
    let extra_exprs = vec![Calcit::StructDef(anonymous_struct.clone())];
    let tags = HashMap::from([("MethodBox".to_owned(), 101u32), ("value".to_owned(), 102u32)]);
    let empty_program = HashMap::new();
    let empty_reachable = HashSet::new();

    let layouts = collect_struct_layouts(&empty_program, &[], &extra_exprs, &[], &tags, Some(&empty_reachable))
      .expect("struct literal inside reached extra_exprs must register a layout");
    let identity = StructIdentity::from(anonymous_struct.as_ref());
    assert!(layouts.ids.contains_key(&identity), "expected struct layout id for {identity:?}");
  }

  #[test]
  fn struct_layouts_serialize_descriptor_table_skips_empty_table_when_no_structs() {
    let mut empty_layouts = StructLayouts::default();
    let mut empty_data = Vec::new();
    let mut empty_heap_start = HEAP_BASE;
    empty_layouts.serialize_descriptor_table(&mut empty_data, &mut empty_heap_start);
    assert_eq!(empty_layouts.max_layout_id, 0);
    assert_eq!(empty_layouts.desc_table_base, 0);
    assert!(empty_data.is_empty());
    assert_eq!(empty_heap_start, HEAP_BASE);

    let mut padded_layouts = StructLayouts::default();
    let mut padded_data = vec![0xAAu8; 3];
    let mut padded_heap_start = HEAP_BASE + 3;
    padded_layouts.serialize_descriptor_table(&mut padded_data, &mut padded_heap_start);
    assert_eq!(padded_layouts.max_layout_id, 0);
    assert_eq!(padded_layouts.desc_table_base, 0);
    assert_eq!(padded_data.len(), 8);
    assert_eq!(padded_heap_start, HEAP_BASE + 8);
  }

  #[test]
  fn option_niche_accepts_non_null_heap_ptrs_and_rejects_nested_and_scalars() {
    let str_opt = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Option"),
      Arc::new(vec![Arc::new(CalcitTypeAnnotation::String)]),
    ));
    assert_eq!(StructFieldKind::from_type_annotation(&str_opt), StructFieldKind::OptionHeapPtrI32);

    let nested_opt = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Option"),
      Arc::new(vec![str_opt]),
    ));
    assert_eq!(StructFieldKind::from_type_annotation(&nested_opt), StructFieldKind::HeapPtrI32);

    for scalar in [
      CalcitTypeAnnotation::Number,
      CalcitTypeAnnotation::Bool,
      CalcitTypeAnnotation::Tag,
      CalcitTypeAnnotation::Unit,
      CalcitTypeAnnotation::Dynamic,
    ] {
      let scalar_opt = Arc::new(CalcitTypeAnnotation::TypeRef(
        Arc::from("calcit.core/Option"),
        Arc::new(vec![Arc::new(scalar)]),
      ));
      assert_eq!(StructFieldKind::from_type_annotation(&scalar_opt), StructFieldKind::HeapPtrI32);
    }

    let unresolved_opt = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("MaybeUnionOrUnknown"), Arc::new(vec![])));
    assert_eq!(
      StructFieldKind::from_type_annotation(&Arc::new(CalcitTypeAnnotation::TypeRef(
        Arc::from("calcit.core/Option"),
        Arc::new(vec![unresolved_opt]),
      ))),
      StructFieldKind::HeapPtrI32
    );

    let dyn_trait = Arc::new(CalcitTypeAnnotation::DynTrait(Arc::new(
      calcit_core::calcit::CalcitTrait::new_reference("test.main/Show"),
    )));
    let fn_ty = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(calcit_core::calcit::CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![Arc::new(CalcitTypeAnnotation::Number)],
      return_type: Arc::new(CalcitTypeAnnotation::Number),
      fn_kind: calcit_core::calcit::SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(Default::default()),
      runtime_arity: None,
    })));
    let dyn_fn = Arc::new(CalcitTypeAnnotation::DynFn);
    let buf_list = Arc::new(CalcitTypeAnnotation::BufList);
    for heap_ty in [dyn_trait, fn_ty, dyn_fn, buf_list] {
      assert_eq!(
        StructFieldKind::from_type_annotation(&heap_ty),
        StructFieldKind::HeapPtrI32,
        "expected HeapPtrI32 for {heap_ty:?}"
      );
      let opt_heap_ty = Arc::new(CalcitTypeAnnotation::TypeRef(
        Arc::from("calcit.core/Option"),
        Arc::new(vec![heap_ty.clone()]),
      ));
      assert_eq!(
        StructFieldKind::from_type_annotation(&opt_heap_ty),
        StructFieldKind::OptionHeapPtrI32,
        "expected OptionHeapPtrI32 for Option<{heap_ty:?}>"
      );
    }
  }

  #[test]
  fn wide_enum_layout_preserves_open_field_metadata_and_flat_numeric_fallback() {
    use calcit_core::calcit::{CalcitList, CalcitStructValue};
    use cirru_edn::EdnTag;

    let huge_proto = CalcitStructValue::from_values(
      Arc::new(CalcitStructDef::from_fields(
        EdnTag::new("HugeEnum"),
        vec![EdnTag::new("Small"), EdnTag::new("Wide"), EdnTag::new("WideOpen")],
      )),
      vec![
        Calcit::List(Arc::new(CalcitList::Vector(vec![Calcit::tag("bool")]))),
        Calcit::List(Arc::new(CalcitList::Vector(vec![Calcit::tag("number"); 8192]))),
        Calcit::List(Arc::new(CalcitList::Vector(
          [vec![Calcit::tag("number"); 8191], vec![Calcit::tag("dynamic")]].concat(),
        ))),
      ],
    );
    let enum_rc = Arc::new(
      CalcitEnumDef::from_struct(huge_proto)
        .expect("valid huge enum")
        .with_definition_ref("test.main", "HugeEnum"),
    );
    let expr = Calcit::List(Arc::new(CalcitList::Vector(vec![Calcit::EnumDef(enum_rc.clone())])));
    let fn_defs = vec![("test.main".to_owned(), "make".to_owned(), CalcitFnArgs::Args(vec![]), vec![expr])];
    let mut layouts = collect_enum_layouts(&HashMap::new(), &fn_defs, &[], None, false).expect("wide variant skips gracefully");
    assert!(layouts.get_for_def(&enum_rc, "Small", 1).is_some());
    assert!(layouts.get_for_def(&enum_rc, "Wide", 8192).is_none());

    let (id, wide) = layouts
      .get_for_def(&enum_rc, "WideOpen", 8192)
      .expect("wide open slot needs metadata");
    assert_eq!(wide.fields[8191].offset, 65536);
    let mut data = Vec::new();
    let mut heap_start = HEAP_BASE;
    layouts.serialize_descriptor_table(&mut data, &mut heap_start);
    let read = |addr: usize| u32::from_le_bytes(data[addr..addr + 4].try_into().unwrap());
    let descriptor = (layouts.desc_table_base - HEAP_BASE) as usize + usize::from(id) * 12;
    let field_table = read(descriptor + 8) as usize - HEAP_BASE as usize;
    let packed = read(field_table + 8191 * STRUCT_FIELD_META_STRIDE as usize);
    assert_eq!(packed & STRUCT_FIELD_OFFSET_MASK as u32, 65536);
    assert_ne!(packed & OPEN_ENUM_FIELD_FLAG, 0);

    let overflow_proto = CalcitStructValue::from_values(
      Arc::new(CalcitStructDef::from_fields(EdnTag::new("TooMany"), vec![EdnTag::new("Overflow")])),
      vec![Calcit::List(Arc::new(CalcitList::Vector(vec![
        Calcit::tag("unit");
        usize::from(u16::MAX) + 1
      ])))],
    );
    let too_many = Arc::new(
      CalcitEnumDef::from_struct(overflow_proto)
        .expect("valid overflow enum def")
        .with_definition_ref("test.main", "TooMany"),
    );
    let overflow_fn = vec![(
      "test.main".to_owned(),
      "bad".to_owned(),
      CalcitFnArgs::Args(vec![]),
      vec![Calcit::EnumDef(too_many)],
    )];
    let err = collect_enum_layouts(&HashMap::new(), &overflow_fn, &[], None, false)
      .err()
      .expect("payload count > u16::MAX must still fail");
    assert!(err.contains("u16::MAX"), "unexpected error: {err}");
  }
}
