use super::*;

// ---------------------------------------------------------------------------
// Memory helpers
// ---------------------------------------------------------------------------

/// Look up the tag ID for a builtin type tag (e.g. "list", "map").
/// Panics if the tag is missing — builtin type tags are always pre-registered.
pub(super) fn get_type_tag(ctx: &WasmGenCtx, name: &str) -> f64 {
  *ctx
    .tag_index
    .get(name)
    .unwrap_or_else(|| panic!("builtin type tag not registered: {name}")) as f64
}

pub(super) fn emit_hash_proc(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  if args.len() != 1 {
    return Err("&hash expects 1 arg".into());
  }
  let ev = infer_wasm_evidence(ctx, &args[0]);
  let ty = expand_wasm_value_type(ev.scalar_origin.as_ref().unwrap_or(&ev.annotation));
  if let Some(kind) = proven_scalar_kind(&ty)
    && matches!(kind, "number" | "bool" | "tag" | "nil" | "unit")
  {
    emit_expr_as_repr(ctx, &args[0], NativeValRepr::F64)?;
    if ctx.has_boxed_json_scalars && !expr_is_guaranteed_unboxed_scalar(ctx, &args[0]) && matches!(kind, "bool" | "nil") {
      let val_local = ctx.alloc_local();
      ctx.emit(Instruction::LocalSet(val_local));
      match kind {
        "bool" => emit_unbox_scalar_if_tag(ctx, val_local, "bool", false),
        "nil" => emit_unbox_scalar_if_tag(ctx, val_local, "nil", true),
        _ => {}
      }
      ctx.emit(Instruction::LocalGet(val_local));
    }
    let scalar_hash_idx = *ctx.runtime_fn_index.get("__rt_hash_f64").expect("scalar hash");
    ctx.emit(Instruction::Call(scalar_hash_idx));
    ctx.emit(Instruction::F64ConvertI32U);
    return Ok(());
  }
  emit_expr(ctx, &args[0])?;
  let hash_idx = *ctx.runtime_fn_index.get("__rt_value_hash").expect("value hash");
  ctx.emit(Instruction::Call(hash_idx));
  ctx.emit(Instruction::F64ConvertI32U);
  Ok(())
}

/// Bump-allocator emitter with heap type header.
///
/// Allocates `byte_size + 8` bytes: first 8 bytes store the type tag (f64),
/// the remaining `byte_size` bytes are the logical payload. Returns the LOGICAL
/// pointer (= raw_base + 8) in `ptr_local`, so all existing offset math works
/// unchanged. `type-of` can recover the type by loading at `(ptr - 8)`.
///
/// WAT sketch:
/// ```wasm
/// global.get $heap_ptr
/// f64.const <type_tag>
/// f64.store offset=0
/// global.get $heap_ptr
/// i32.const 8
/// i32.add
/// local.tee $ptr_local
/// i32.const <byte_size>
/// i32.add
/// global.set $heap_ptr
/// ```
pub(super) fn emit_bump_alloc(ctx: &mut WasmGenCtx, byte_size: i32, ptr_local: u32, type_tag: &str) {
  let tag_val = get_type_tag(ctx, type_tag) as i32;
  emit_align_heap_ptr(ctx);
  let end = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::GlobalGet(HEAP_PTR_GLOBAL));
  ctx.emit(Instruction::I32Const(byte_size.checked_add(8).expect("fixed heap allocation size")));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalTee(end));
  ctx.emit(Instruction::GlobalGet(HEAP_PTR_GLOBAL));
  ctx.emit(Instruction::I32LtU);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Empty));
  ctx.emit(Instruction::Unreachable);
  ctx.emit(Instruction::End);
  emit_ensure_memory_covers(ctx, end);
  // Write magic at raw_base+0.
  ctx.emit(Instruction::GlobalGet(HEAP_PTR_GLOBAL));
  ctx.emit(Instruction::I32Const(HEAP_MAGIC));
  ctx.emit(Instruction::I32Store(mem_arg_i32(0)));
  // Write tag id at raw_base+4.
  ctx.emit(Instruction::GlobalGet(HEAP_PTR_GLOBAL));
  ctx.emit(Instruction::I32Const(tag_val));
  ctx.emit(Instruction::I32Store(mem_arg_i32(4)));
  // Compute logical ptr = base + 8 and save.
  ctx.emit(Instruction::GlobalGet(HEAP_PTR_GLOBAL));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalTee(ptr_local));
  // Bump by byte_size, yielding new heap_ptr = old_base + 8 + byte_size.
  ctx.emit(Instruction::I32Const(byte_size));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::GlobalSet(HEAP_PTR_GLOBAL));
}

/// Bump-allocator with dynamic size (i32 local) and heap type header.
pub(super) fn emit_bump_alloc_dynamic(ctx: &mut WasmGenCtx, size_local: u32, ptr_local: u32, type_tag: &str) {
  let tag_val = get_type_tag(ctx, type_tag) as i32;
  emit_align_heap_ptr(ctx);
  let end = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::GlobalGet(HEAP_PTR_GLOBAL));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalTee(ptr_local));
  ctx.emit(Instruction::GlobalGet(HEAP_PTR_GLOBAL));
  ctx.emit(Instruction::I32LtU);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Empty));
  ctx.emit(Instruction::Unreachable);
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::LocalGet(ptr_local));
  ctx.emit(Instruction::LocalGet(size_local));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalTee(end));
  ctx.emit(Instruction::LocalGet(ptr_local));
  ctx.emit(Instruction::I32LtU);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Empty));
  ctx.emit(Instruction::Unreachable);
  ctx.emit(Instruction::End);
  emit_ensure_memory_covers(ctx, end);
  ctx.emit(Instruction::GlobalGet(HEAP_PTR_GLOBAL));
  ctx.emit(Instruction::I32Const(HEAP_MAGIC));
  ctx.emit(Instruction::I32Store(mem_arg_i32(0)));
  ctx.emit(Instruction::GlobalGet(HEAP_PTR_GLOBAL));
  ctx.emit(Instruction::I32Const(tag_val));
  ctx.emit(Instruction::I32Store(mem_arg_i32(4)));
  ctx.emit(Instruction::LocalGet(end));
  ctx.emit(Instruction::GlobalSet(HEAP_PTR_GLOBAL));
}

/// Grow linear memory to contain every byte before writing an allocation header.
fn emit_ensure_memory_covers(ctx: &mut WasmGenCtx, end: u32) {
  let desired_pages = ctx.alloc_local_typed(ValType::I32);
  let current_pages = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(end));
  ctx.emit(Instruction::I64ExtendI32U);
  ctx.emit(Instruction::I64Const(65_535));
  ctx.emit(Instruction::I64Add);
  ctx.emit(Instruction::I64Const(16));
  ctx.emit(Instruction::I64ShrU);
  ctx.emit(Instruction::I32WrapI64);
  ctx.emit(Instruction::LocalSet(desired_pages));
  ctx.emit(Instruction::MemorySize(0));
  ctx.emit(Instruction::LocalTee(current_pages));
  ctx.emit(Instruction::LocalGet(desired_pages));
  ctx.emit(Instruction::I32LtU);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Empty));
  ctx.emit(Instruction::LocalGet(desired_pages));
  ctx.emit(Instruction::LocalGet(current_pages));
  ctx.emit(Instruction::I32Sub);
  ctx.emit(Instruction::MemoryGrow(0));
  ctx.emit(Instruction::I32Const(-1));
  ctx.emit(Instruction::I32Eq);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Empty));
  ctx.emit(Instruction::Unreachable);
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);
}

/// Restore the eight-byte alignment required by internal f64-backed objects.
/// Canonical ABI byte allocations may leave the shared bump pointer unaligned.
fn emit_align_heap_ptr(ctx: &mut WasmGenCtx) {
  ctx.emit(Instruction::GlobalGet(HEAP_PTR_GLOBAL));
  ctx.emit(Instruction::I32Const(7));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::I32Const(-8));
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::GlobalSet(HEAP_PTR_GLOBAL));
}

/// Allocate a nominal `Option` enum using the same memory layout as `%::`.
///
/// `payload_local = None` emits `Option :none`; `Some(local)` emits `Option :some local`.
/// Keeping this helper at the WASM boundary prevents optimized emitters from
/// leaking their internal nil / numeric sentinel representation.
pub(super) fn emit_option_enum(ctx: &mut WasmGenCtx, payload_local: Option<u32>) -> Result<(), String> {
  let tag_name = if payload_local.is_some() { "some" } else { "none" };
  emit_core_enum(ctx, "Option", tag_name, payload_local.as_slice())
}

/// Native primitives and source constructors share the same nominal identity.
pub(super) fn emit_core_enum(ctx: &mut WasmGenCtx, name: &'static str, tag_name: &str, values: &[u32]) -> Result<(), String> {
  let tag = *ctx
    .tag_index
    .get(tag_name)
    .ok_or_else(|| format!("missing core enum tag: {tag_name}"))?;
  let ptr = if ctx.enum_layouts.identity_table.is_some() {
    let nominal = crate::wasm::host::builtins::core_enum_def(name).map_err(|e| e.to_string())?;
    emit_alloc_nominal_enum_from_f64_locals(ctx, &nominal, tag_name, tag, values)?
  } else {
    emit_alloc_legacy_enum_from_f64_locals(ctx, tag, values)?
  };
  ctx.emit(Instruction::LocalGet(ptr));
  ctx.emit(Instruction::F64ConvertI32U);
  Ok(())
}

/// Allocate a one-payload Result enum using the same compact layout as `%::`.
pub(super) fn emit_result_enum(ctx: &mut WasmGenCtx, tag_name: &str, payload_local: u32) -> Result<(), String> {
  emit_core_enum(ctx, "Result", tag_name, &[payload_local])
}

// ===========================================================================
// Shared data-structure helpers
// ===========================================================================

/// Evaluate expression → i32 pointer, saved in a new local.
/// Emit `expr` as an i32 heap pointer. For literal tags, emit the interned string ptr
/// directly (tags are conceptually coercible to their name string in string operations).
pub(super) fn emit_ptr_to_i32(ctx: &mut WasmGenCtx, expr: &Calcit) -> Result<u32, String> {
  let local = ctx.alloc_local_typed(ValType::I32);
  // Special-case: a literal tag — use the interned string representation
  if let Calcit::Tag(t) = expr {
    let tag_name = t.to_string();
    let ptr = ctx
      .string_pool
      .get(&tag_name)
      .ok_or_else(|| format!("tag '{tag_name}' not found in string pool; it was not collected during build_string_pool"))?;
    ctx.emit(Instruction::I32Const(*ptr as i32));
    ctx.emit(Instruction::LocalSet(local));
    return Ok(local);
  }
  emit_expr_as_repr(ctx, expr, NativeValRepr::HeapPtrI32)?;
  ctx.emit(Instruction::LocalSet(local));
  Ok(local)
}

/// Load the compact header payload count (`u16 @ 0`) from an Enum pointer.
pub(super) fn emit_load_enum_count_i32(ctx: &mut WasmGenCtx, ptr_i32: u32) -> u32 {
  let count = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(ptr_i32));
  ctx.emit(Instruction::I32Load16U(mem_arg_i16(0)));
  ctx.emit(Instruction::LocalSet(count));
  count
}

/// Load the compact enum layout id (`u16 @ 2`) from an Enum pointer.
pub(super) fn emit_load_enum_layout_id_i32(ctx: &mut WasmGenCtx, ptr_i32: u32) -> u32 {
  let layout_id = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(ptr_i32));
  ctx.emit(Instruction::I32Load16U(mem_arg_i16(2)));
  ctx.emit(Instruction::LocalSet(layout_id));
  layout_id
}

/// Load the compact header tag id (`u32 @ 4`) from an Enum/Struct pointer.
pub(super) fn emit_load_enum_tag_i32(ctx: &mut WasmGenCtx, ptr_i32: u32) -> u32 {
  let tag = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(ptr_i32));
  ctx.emit(Instruction::I32Load(mem_arg_i32(4)));
  ctx.emit(Instruction::LocalSet(tag));
  tag
}

/// Load the length/count (first f64 slot) from a String or Buffer pointer, store as i32.
pub(super) fn emit_load_str_len_i32(ctx: &mut WasmGenCtx, ptr_i32: u32) -> u32 {
  let count = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(ptr_i32));
  ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::LocalSet(count));
  count
}

/// Element/entry slot classification stored in container headers (`List`, `Set`, `BufList`, `Map`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
pub(super) enum ContainerSlotKind {
  DynamicBoxed = 0,
  PureScalar = 1,
  ExactHeapPtr = 2,
  EmptyUntyped = 3,
}

/// Specific scalar kind encoded in upper header bits of `PureScalar` containers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
pub(super) enum ScalarKindTag {
  Unknown = 0,
  Nil = 1,
  Unit = 2,
  Bool = 3,
  Number = 4,
  Tag = 5,
  NilOrTag = 6,
}

impl ScalarKindTag {
  pub(super) fn from_type_annotation(ty: &Arc<CalcitTypeAnnotation>) -> Self {
    let expanded = expand_wasm_value_type(ty);
    match expanded.as_ref() {
      CalcitTypeAnnotation::Nil => Self::Nil,
      CalcitTypeAnnotation::Unit => Self::Unit,
      CalcitTypeAnnotation::Bool => Self::Bool,
      CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_) => Self::Number,
      CalcitTypeAnnotation::Tag => Self::Tag,
      CalcitTypeAnnotation::Nullable(inner, NullableOrigin::Inferred) => match expand_wasm_value_type(inner).as_ref() {
        CalcitTypeAnnotation::Tag => Self::NilOrTag,
        CalcitTypeAnnotation::Nil => Self::Nil,
        _ => Self::Unknown,
      },
      _ => Self::Unknown,
    }
  }

  pub(super) const fn from_u32(value: u32) -> Self {
    match value & SCALAR_TAG_MASK {
      1 => Self::Nil,
      2 => Self::Unit,
      3 => Self::Bool,
      4 => Self::Number,
      5 => Self::Tag,
      6 => Self::NilOrTag,
      _ => Self::Unknown,
    }
  }

  pub(super) const fn join(self, other: Self) -> Self {
    if self as u32 == other as u32 {
      return self;
    }
    match (self, other) {
      (Self::Nil, Self::Tag)
      | (Self::Tag, Self::Nil)
      | (Self::NilOrTag, Self::Nil | Self::Tag)
      | (Self::Nil | Self::Tag, Self::NilOrTag) => Self::NilOrTag,
      _ => Self::Unknown,
    }
  }
}

pub(super) const SLOT_KIND_MASK: u32 = 0x3;
pub(super) const ELEM_STRICT_BOXED_FLAG: u32 = 1 << 2;
pub(super) const ELEM_SCALAR_TAG_SHIFT: u32 = 3;
pub(super) const SCALAR_TAG_MASK: u32 = 0x7;

pub(super) const MAP_KEY_STRICT_BOXED_FLAG: u32 = 1 << 4;
pub(super) const MAP_VAL_STRICT_BOXED_FLAG: u32 = 1 << 5;
pub(super) const MAP_KEY_SCALAR_TAG_SHIFT: u32 = 6;
pub(super) const MAP_VAL_SCALAR_TAG_SHIFT: u32 = 9;

pub(super) const fn pack_slot_desc(slot_kind: ContainerSlotKind, strict_boxed: bool, scalar_tag: ScalarKindTag) -> u32 {
  let tag = match slot_kind {
    ContainerSlotKind::PureScalar => scalar_tag as u32 & SCALAR_TAG_MASK,
    _ => 0,
  };
  let strict = if strict_boxed && matches!(slot_kind, ContainerSlotKind::DynamicBoxed) {
    ELEM_STRICT_BOXED_FLAG
  } else {
    0
  };
  (slot_kind as u32 & SLOT_KIND_MASK) | strict | (tag << ELEM_SCALAR_TAG_SHIFT)
}

pub(super) const fn pack_map_kv_header(key_desc: u32, val_desc: u32) -> u32 {
  let k_kind = key_desc & SLOT_KIND_MASK;
  let v_kind = val_desc & SLOT_KIND_MASK;
  let k_strict = ((key_desc >> 2) & 0x1) << 4;
  let v_strict = ((val_desc >> 2) & 0x1) << 5;
  let k_tag = ((key_desc >> ELEM_SCALAR_TAG_SHIFT) & SCALAR_TAG_MASK) << MAP_KEY_SCALAR_TAG_SHIFT;
  let v_tag = ((val_desc >> ELEM_SCALAR_TAG_SHIFT) & SCALAR_TAG_MASK) << MAP_VAL_SCALAR_TAG_SHIFT;
  k_kind | (v_kind << 2) | k_strict | v_strict | k_tag | v_tag
}

pub(super) const fn slot_desc_is_strict_safe(desc: u32) -> bool {
  let k = desc & SLOT_KIND_MASK;
  k == ContainerSlotKind::ExactHeapPtr as u32
    || k == ContainerSlotKind::EmptyUntyped as u32
    || (desc & ELEM_STRICT_BOXED_FLAG) != 0
    || (k == ContainerSlotKind::PureScalar as u32 && ((desc >> ELEM_SCALAR_TAG_SHIFT) & SCALAR_TAG_MASK) != 0)
}

pub(super) const fn join_slot_desc_const(a_desc: u32, b_desc: u32) -> u32 {
  if a_desc == b_desc {
    return a_desc;
  }
  let ka = a_desc & SLOT_KIND_MASK;
  let kb = b_desc & SLOT_KIND_MASK;
  if ka == ContainerSlotKind::EmptyUntyped as u32 {
    return b_desc;
  }
  if kb == ContainerSlotKind::EmptyUntyped as u32 {
    return a_desc;
  }
  if ka == ContainerSlotKind::PureScalar as u32 && kb == ContainerSlotKind::PureScalar as u32 {
    let ta = ScalarKindTag::from_u32(a_desc >> ELEM_SCALAR_TAG_SHIFT);
    let tb = ScalarKindTag::from_u32(b_desc >> ELEM_SCALAR_TAG_SHIFT);
    let joined = ta.join(tb);
    if joined as u32 != 0 {
      return pack_slot_desc(ContainerSlotKind::PureScalar, false, joined);
    }
    let strict = (ta as u32 != 0) && (tb as u32 != 0);
    return pack_slot_desc(ContainerSlotKind::DynamicBoxed, strict, ScalarKindTag::Unknown);
  }
  pack_slot_desc(
    ContainerSlotKind::DynamicBoxed,
    slot_desc_is_strict_safe(a_desc) && slot_desc_is_strict_safe(b_desc),
    ScalarKindTag::Unknown,
  )
}

impl ContainerSlotKind {
  pub(super) const fn join(self, other: Self) -> Self {
    match (self, other) {
      (Self::EmptyUntyped, x) | (x, Self::EmptyUntyped) => x,
      (Self::PureScalar, Self::PureScalar) => Self::PureScalar,
      (Self::ExactHeapPtr, Self::ExactHeapPtr) => Self::ExactHeapPtr,
      _ => Self::DynamicBoxed,
    }
  }

  pub(super) const fn pack_kv(key: Self, val: Self) -> u32 {
    ((key as u32) & 0x3) | (((val as u32) & 0x3) << 2)
  }

  pub(super) fn from_type_annotation(ty: &Arc<CalcitTypeAnnotation>) -> Self {
    let expanded = expand_wasm_value_type(ty);
    match expanded.as_ref() {
      CalcitTypeAnnotation::Never => Self::EmptyUntyped,
      CalcitTypeAnnotation::Number
      | CalcitTypeAnnotation::Numeric(_)
      | CalcitTypeAnnotation::Bool
      | CalcitTypeAnnotation::Tag
      | CalcitTypeAnnotation::Unit
      | CalcitTypeAnnotation::Nil => Self::PureScalar,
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
      | CalcitTypeAnnotation::BufList
      | CalcitTypeAnnotation::Fn(_)
      | CalcitTypeAnnotation::Ref(_, _)
      | CalcitTypeAnnotation::DynFn
      | CalcitTypeAnnotation::DynTrait(_)
      | CalcitTypeAnnotation::Any => Self::ExactHeapPtr,
      CalcitTypeAnnotation::TypeRef(_, _) if expanded.resolve_to_struct().is_some() || expanded.resolve_to_enum().is_some() => {
        Self::ExactHeapPtr
      }
      CalcitTypeAnnotation::TypeRef(_, _) if expanded.resolve_to_union().is_some() => {
        let union_def = expanded.resolve_to_union().expect("checked above");
        if union_def.checked_members().is_ok_and(|members| {
          members
            .iter()
            .all(|member| Self::from_type_annotation(&member.annotation) == Self::ExactHeapPtr)
        }) {
          Self::ExactHeapPtr
        } else {
          Self::DynamicBoxed
        }
      }
      _ => Self::DynamicBoxed,
    }
  }

  pub(super) fn infer_expr_slot_kind(ctx: &WasmGenCtx, expr: &Calcit) -> Self {
    match expr {
      Calcit::Number(_) | Calcit::Bool(_) | Calcit::Tag(_) | Calcit::Nil | Calcit::Unit => Self::PureScalar,
      Calcit::Str(_) | Calcit::Buffer(_) => Self::ExactHeapPtr,
      _ => {
        let ev = infer_wasm_evidence(ctx, expr);
        let ty = ev.scalar_origin.as_ref().unwrap_or(&ev.annotation);
        let kind = Self::from_type_annotation(ty);
        if kind == Self::PureScalar && !super::expr_is_guaranteed_unboxed_scalar(ctx, expr) {
          Self::DynamicBoxed
        } else {
          kind
        }
      }
    }
  }

  pub(super) fn infer_expr_slot_desc(ctx: &WasmGenCtx, expr: &Calcit) -> u32 {
    match expr {
      Calcit::Number(_) => pack_slot_desc(Self::PureScalar, false, ScalarKindTag::Number),
      Calcit::Bool(_) => pack_slot_desc(Self::PureScalar, false, ScalarKindTag::Bool),
      Calcit::Tag(_) => pack_slot_desc(Self::PureScalar, false, ScalarKindTag::Tag),
      Calcit::Nil => pack_slot_desc(Self::PureScalar, false, ScalarKindTag::Nil),
      Calcit::Unit => pack_slot_desc(Self::PureScalar, false, ScalarKindTag::Unit),
      Calcit::Str(_) | Calcit::Buffer(_) => pack_slot_desc(Self::ExactHeapPtr, false, ScalarKindTag::Unknown),
      _ => {
        let ev = infer_wasm_evidence(ctx, expr);
        let ty = ev.scalar_origin.as_ref().unwrap_or(&ev.annotation);
        let kind = Self::from_type_annotation(ty);
        let scalar_tag = ScalarKindTag::from_type_annotation(ty);
        if kind == Self::PureScalar || scalar_tag == ScalarKindTag::NilOrTag {
          if super::expr_is_guaranteed_unboxed_scalar(ctx, expr) || ev.storage == OpenStorage::RawScalar {
            pack_slot_desc(Self::PureScalar, false, scalar_tag)
          } else {
            pack_slot_desc(Self::DynamicBoxed, ev.storage == OpenStorage::Boxed, ScalarKindTag::Unknown)
          }
        } else {
          pack_slot_desc(kind, ev.storage == OpenStorage::Boxed, ScalarKindTag::Unknown)
        }
      }
    }
  }
}

/// Unbox a JSON/enum-boxed scalar wrapper inside `local` when its static `ScalarKindTag` is known.
pub(super) fn emit_unbox_local_by_scalar_tag(ctx: &mut WasmGenCtx, local: u32, scalar_tag: ScalarKindTag) -> bool {
  match scalar_tag {
    ScalarKindTag::Number => super::equality::emit_unbox_scalar_if_tag(ctx, local, "number", false),
    ScalarKindTag::Bool => super::equality::emit_unbox_scalar_if_tag(ctx, local, "bool", false),
    ScalarKindTag::Tag => super::equality::emit_unbox_scalar_if_tag(ctx, local, "tag", false),
    ScalarKindTag::Nil => super::equality::emit_unbox_scalar_if_tag(ctx, local, "nil", true),
    ScalarKindTag::Unit => super::equality::emit_unbox_scalar_if_tag(ctx, local, "unit", true),
    ScalarKindTag::NilOrTag => {
      super::equality::emit_unbox_scalar_if_tag(ctx, local, "nil", true);
      super::equality::emit_unbox_scalar_if_tag(ctx, local, "tag", false);
    }
    ScalarKindTag::Unknown => return false,
  }
  true
}

/// Returns the `ScalarKindTag` for a `Boxed` closed-scalar value whose tag can be unboxed
/// via `emit_unbox_local_by_scalar_tag` when storing into an unboxed container slot.
pub(super) fn closed_scalar_tag_for_unboxed_container(ctx: &WasmGenCtx, ev: &WasmTypeEvidence) -> Option<ScalarKindTag> {
  if ev.storage != OpenStorage::Boxed {
    return None;
  }
  let ty = expand_wasm_value_type(ev.scalar_origin.as_ref().unwrap_or(&ev.annotation));
  let kind = proven_scalar_kind(&ty)?;
  let scalar_tag = ScalarKindTag::from_type_annotation(&ty);
  (scalar_tag != ScalarKindTag::Unknown && ctx.tag_index.contains_key(kind)).then_some(scalar_tag)
}

/// Unbox a `Boxed` closed-scalar `local` before storing into a non-strict-boxed container slot.
pub(super) fn emit_unbox_closed_scalar_slot(ctx: &mut WasmGenCtx, expr: &Calcit, local: u32) -> Option<u32> {
  let ev = infer_wasm_evidence(ctx, expr);
  let scalar_tag = closed_scalar_tag_for_unboxed_container(ctx, &ev)?;
  emit_unbox_local_by_scalar_tag(ctx, local, scalar_tag).then(|| pack_slot_desc(ContainerSlotKind::PureScalar, false, scalar_tag))
}

/// Normalize a proven scalar `local` that may hold a JSON-boxed wrapper in mixed modules
/// so lookup/assoc/set-find helpers can treat it as an unboxed `PureScalar(tag)` descriptor.
pub(super) fn emit_normalize_expr_slot_desc(ctx: &mut WasmGenCtx, expr: &Calcit, local: u32) -> u32 {
  let desc = ContainerSlotKind::infer_expr_slot_desc(ctx, expr);
  if (desc & SLOT_KIND_MASK) != ContainerSlotKind::DynamicBoxed as u32 || (desc & ELEM_STRICT_BOXED_FLAG) != 0 {
    return desc;
  }
  let ev = infer_wasm_evidence(ctx, expr);
  if ev.storage == OpenStorage::Boxed {
    return desc;
  }
  let ty = expand_wasm_value_type(ev.scalar_origin.as_ref().unwrap_or(&ev.annotation));
  let scalar_tag = ScalarKindTag::from_type_annotation(&ty);
  if emit_unbox_local_by_scalar_tag(ctx, local, scalar_tag) {
    pack_slot_desc(ContainerSlotKind::PureScalar, false, scalar_tag)
  } else {
    desc
  }
}

pub(super) fn emit_box_if_pure_scalar_with_desc(ctx: &mut WasmGenCtx, val_f64: u32, desc_i32: u32) {
  ctx.emit(Instruction::LocalGet(val_f64));
  ctx.emit(Instruction::LocalGet(desc_i32));
  ctx.call_rt("__rt_box_if_pure_scalar");
  ctx.emit(Instruction::LocalSet(val_f64));
}

pub(super) fn emit_box_list_elem_from_ptr(ctx: &mut WasmGenCtx, list_ptr_i32: u32, val_f64: u32) {
  let desc = emit_load_container_kind_i32(ctx, list_ptr_i32);
  emit_box_if_pure_scalar_with_desc(ctx, val_f64, desc);
}

pub(super) fn emit_box_map_value_from_ptr(ctx: &mut WasmGenCtx, map_ptr_i32: u32, val_f64: u32) {
  let kv_header = emit_load_container_kind_i32(ctx, map_ptr_i32);
  let v_desc = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(kv_header));
  ctx.emit(Instruction::I32Const(2));
  ctx.emit(Instruction::I32ShrU);
  ctx.emit(Instruction::I32Const(SLOT_KIND_MASK as i32));
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::LocalGet(kv_header));
  ctx.emit(Instruction::I32Const(MAP_VAL_STRICT_BOXED_FLAG as i32));
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::I32Const(3));
  ctx.emit(Instruction::I32ShrU);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::LocalGet(kv_header));
  ctx.emit(Instruction::I32Const((SCALAR_TAG_MASK << MAP_VAL_SCALAR_TAG_SHIFT) as i32));
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::I32Const(6));
  ctx.emit(Instruction::I32ShrU);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::LocalSet(v_desc));
  emit_box_if_pure_scalar_with_desc(ctx, val_f64, v_desc);
}

/// Load the exact `u32` element/entry count from offset 0 of a container (`List`, `Set`, `Map`, flat map buffer, or `BufList` cap).
pub(super) fn emit_load_container_count_i32(ctx: &mut WasmGenCtx, ptr_i32: u32) -> u32 {
  let count = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(ptr_i32));
  ctx.emit(Instruction::I32Load(mem_arg_i32(0)));
  ctx.emit(Instruction::LocalSet(count));
  count
}

/// Load the exact `u32` `elem_kind` or `kv_kind` from offset 4 of a container.
pub(super) fn emit_load_container_kind_i32(ctx: &mut WasmGenCtx, ptr_i32: u32) -> u32 {
  let kind = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(ptr_i32));
  ctx.emit(Instruction::I32Load(mem_arg_i32(4)));
  ctx.emit(Instruction::LocalSet(kind));
  kind
}

/// Mask a container header word to the low 2-bit `ContainerSlotKind`.
pub(super) fn emit_mask_slot_kind_i32(ctx: &mut WasmGenCtx, word_i32: u32) -> u32 {
  let kind = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(word_i32));
  ctx.emit(Instruction::I32Const(SLOT_KIND_MASK as i32));
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::LocalSet(kind));
  kind
}

/// Store `[count:u32 @ 0][kind:u32 @ 4]` into a container header.
pub(super) fn emit_store_container_header(ctx: &mut WasmGenCtx, ptr_i32: u32, count_i32: u32, kind_i32: u32) {
  ctx.emit(Instruction::LocalGet(ptr_i32));
  ctx.emit(Instruction::LocalGet(count_i32));
  ctx.emit(Instruction::I32Store(mem_arg_i32(0)));
  ctx.emit(Instruction::LocalGet(ptr_i32));
  ctx.emit(Instruction::LocalGet(kind_i32));
  ctx.emit(Instruction::I32Store(mem_arg_i32(4)));
}

/// Store `[count:u32 @ 0][kind:u32 @ 4]` with a constant `kind` into a container header.
pub(super) fn emit_store_container_header_const(ctx: &mut WasmGenCtx, ptr_i32: u32, count_i32: u32, kind: u32) {
  ctx.emit(Instruction::LocalGet(ptr_i32));
  ctx.emit(Instruction::LocalGet(count_i32));
  ctx.emit(Instruction::I32Store(mem_arg_i32(0)));
  ctx.emit(Instruction::LocalGet(ptr_i32));
  ctx.emit(Instruction::I32Const(kind as i32));
  ctx.emit(Instruction::I32Store(mem_arg_i32(4)));
}

fn emit_desc_is_strict_safe_stack(ctx: &mut WasmGenCtx, desc_i32: u32) {
  let k = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(desc_i32));
  ctx.emit(Instruction::I32Const(SLOT_KIND_MASK as i32));
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::LocalTee(k));
  ctx.emit(Instruction::I32Const(ContainerSlotKind::ExactHeapPtr as i32));
  ctx.emit(Instruction::I32Eq);
  ctx.emit(Instruction::LocalGet(k));
  ctx.emit(Instruction::I32Const(ContainerSlotKind::EmptyUntyped as i32));
  ctx.emit(Instruction::I32Eq);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::LocalGet(desc_i32));
  ctx.emit(Instruction::I32Const(ELEM_STRICT_BOXED_FLAG as i32));
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::I32Const(0));
  ctx.emit(Instruction::I32Ne);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::LocalGet(k));
  ctx.emit(Instruction::I32Const(ContainerSlotKind::PureScalar as i32));
  ctx.emit(Instruction::I32Eq);
  ctx.emit(Instruction::LocalGet(desc_i32));
  ctx.emit(Instruction::I32Const(ELEM_SCALAR_TAG_SHIFT as i32));
  ctx.emit(Instruction::I32ShrU);
  ctx.emit(Instruction::I32Const(SCALAR_TAG_MASK as i32));
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::I32Const(0));
  ctx.emit(Instruction::I32Ne);
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::I32Or);
}

/// Join two runtime 6-bit slot descriptors (`ContainerSlotKind | STRICT_BOXED | ScalarKindTag`).
pub(super) fn emit_join_slot_kind_i32(ctx: &mut WasmGenCtx, a_desc_i32: u32, b_desc_i32: u32) -> u32 {
  let ka = emit_mask_slot_kind_i32(ctx, a_desc_i32);
  let kb = emit_mask_slot_kind_i32(ctx, b_desc_i32);
  let ta = ctx.alloc_local_typed(ValType::I32);
  let tb = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(a_desc_i32));
  ctx.emit(Instruction::I32Const(ELEM_SCALAR_TAG_SHIFT as i32));
  ctx.emit(Instruction::I32ShrU);
  ctx.emit(Instruction::I32Const(SCALAR_TAG_MASK as i32));
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::LocalSet(ta));
  ctx.emit(Instruction::LocalGet(b_desc_i32));
  ctx.emit(Instruction::I32Const(ELEM_SCALAR_TAG_SHIFT as i32));
  ctx.emit(Instruction::I32ShrU);
  ctx.emit(Instruction::I32Const(SCALAR_TAG_MASK as i32));
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::LocalSet(tb));

  let out = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(a_desc_i32));
  ctx.emit(Instruction::LocalGet(b_desc_i32));
  ctx.emit(Instruction::I32Eq);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::I32)));
  ctx.emit(Instruction::LocalGet(a_desc_i32));
  ctx.emit(Instruction::Else);

  ctx.emit(Instruction::LocalGet(ka));
  ctx.emit(Instruction::I32Const(ContainerSlotKind::EmptyUntyped as i32));
  ctx.emit(Instruction::I32Eq);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::I32)));
  ctx.emit(Instruction::LocalGet(b_desc_i32));
  ctx.emit(Instruction::Else);

  ctx.emit(Instruction::LocalGet(kb));
  ctx.emit(Instruction::I32Const(ContainerSlotKind::EmptyUntyped as i32));
  ctx.emit(Instruction::I32Eq);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::I32)));
  ctx.emit(Instruction::LocalGet(a_desc_i32));
  ctx.emit(Instruction::Else);

  ctx.emit(Instruction::LocalGet(ka));
  ctx.emit(Instruction::I32Const(ContainerSlotKind::PureScalar as i32));
  ctx.emit(Instruction::I32Eq);
  ctx.emit(Instruction::LocalGet(kb));
  ctx.emit(Instruction::I32Const(ContainerSlotKind::PureScalar as i32));
  ctx.emit(Instruction::I32Eq);
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::I32)));
  let nil_tag = ScalarKindTag::Nil as i32;
  let tag_tag = ScalarKindTag::Tag as i32;
  let nil_or_tag = ScalarKindTag::NilOrTag as i32;
  ctx.emit(Instruction::LocalGet(ta));
  ctx.emit(Instruction::I32Const(nil_tag));
  ctx.emit(Instruction::I32Eq);
  ctx.emit(Instruction::LocalGet(ta));
  ctx.emit(Instruction::I32Const(tag_tag));
  ctx.emit(Instruction::I32Eq);
  ctx.emit(Instruction::LocalGet(ta));
  ctx.emit(Instruction::I32Const(nil_or_tag));
  ctx.emit(Instruction::I32Eq);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::LocalGet(tb));
  ctx.emit(Instruction::I32Const(nil_tag));
  ctx.emit(Instruction::I32Eq);
  ctx.emit(Instruction::LocalGet(tb));
  ctx.emit(Instruction::I32Const(tag_tag));
  ctx.emit(Instruction::I32Eq);
  ctx.emit(Instruction::LocalGet(tb));
  ctx.emit(Instruction::I32Const(nil_or_tag));
  ctx.emit(Instruction::I32Eq);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::I32)));
  ctx.emit(Instruction::I32Const(
    pack_slot_desc(ContainerSlotKind::PureScalar, false, ScalarKindTag::NilOrTag) as i32,
  ));
  ctx.emit(Instruction::Else);
  ctx.emit(Instruction::LocalGet(ta));
  ctx.emit(Instruction::LocalGet(tb));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::I32)));
  ctx.emit(Instruction::I32Const(
    pack_slot_desc(ContainerSlotKind::DynamicBoxed, true, ScalarKindTag::Unknown) as i32,
  ));
  ctx.emit(Instruction::Else);
  ctx.emit(Instruction::I32Const(ContainerSlotKind::DynamicBoxed as i32));
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::Else);

  emit_desc_is_strict_safe_stack(ctx, a_desc_i32);
  emit_desc_is_strict_safe_stack(ctx, b_desc_i32);
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::I32)));
  ctx.emit(Instruction::I32Const(
    pack_slot_desc(ContainerSlotKind::DynamicBoxed, true, ScalarKindTag::Unknown) as i32,
  ));
  ctx.emit(Instruction::Else);
  ctx.emit(Instruction::I32Const(ContainerSlotKind::DynamicBoxed as i32));
  ctx.emit(Instruction::End);

  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::LocalSet(out));
  out
}

/// Join a runtime 6-bit slot descriptor local with a static 6-bit descriptor constant.
pub(super) fn emit_join_slot_kind_with_const_i32(ctx: &mut WasmGenCtx, a_desc_i32: u32, b_desc: u32) -> u32 {
  if (b_desc & SLOT_KIND_MASK) == ContainerSlotKind::EmptyUntyped as u32 {
    return a_desc_i32;
  }
  let b_local = ctx.alloc_i32(b_desc as i32);
  emit_join_slot_kind_i32(ctx, a_desc_i32, b_local)
}

/// Box an `f64` scalar element in place when copying into a `STRICT_BOXED` container.
pub(super) fn emit_maybe_box_elem_for_target_desc(ctx: &mut WasmGenCtx, elem_f64: u32, src_desc_i32: u32, dst_desc_i32: u32) {
  let src_tag = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(dst_desc_i32));
  ctx.emit(Instruction::I32Const(ELEM_STRICT_BOXED_FLAG as i32));
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::I32Const(0));
  ctx.emit(Instruction::I32Ne);
  ctx.emit(Instruction::LocalGet(src_desc_i32));
  ctx.emit(Instruction::I32Const(SLOT_KIND_MASK as i32));
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::I32Const(ContainerSlotKind::PureScalar as i32));
  ctx.emit(Instruction::I32Eq);
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::LocalGet(src_desc_i32));
  ctx.emit(Instruction::I32Const(ELEM_SCALAR_TAG_SHIFT as i32));
  ctx.emit(Instruction::I32ShrU);
  ctx.emit(Instruction::I32Const(SCALAR_TAG_MASK as i32));
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::LocalTee(src_tag));
  ctx.emit(Instruction::I32Const(0));
  ctx.emit(Instruction::I32Ne);
  ctx.emit(Instruction::I32And);
  ctx.begin_block_if();
  ctx.emit(Instruction::LocalGet(elem_f64));
  ctx.emit(Instruction::LocalGet(src_tag));
  ctx.call_rt("__rt_box_scalar_by_tag");
  ctx.emit(Instruction::LocalSet(elem_f64));
  ctx.emit(Instruction::End);
}

/// Copy `count` `f64` slots from `src_base` to `dst_base`, boxing `PureScalar(tag)` slots when
/// `dst_desc_i32` widens to `STRICT_BOXED`.
pub(super) fn emit_copy_f64_or_box_elems(
  ctx: &mut WasmGenCtx,
  dst_base: u32,
  src_base: u32,
  count: u32,
  src_desc_i32: u32,
  dst_desc_i32: u32,
) {
  let src_tag = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(dst_desc_i32));
  ctx.emit(Instruction::I32Const(ELEM_STRICT_BOXED_FLAG as i32));
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::I32Const(0));
  ctx.emit(Instruction::I32Ne);
  ctx.emit(Instruction::LocalGet(src_desc_i32));
  ctx.emit(Instruction::I32Const(SLOT_KIND_MASK as i32));
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::I32Const(ContainerSlotKind::PureScalar as i32));
  ctx.emit(Instruction::I32Eq);
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::LocalGet(src_desc_i32));
  ctx.emit(Instruction::I32Const(ELEM_SCALAR_TAG_SHIFT as i32));
  ctx.emit(Instruction::I32ShrU);
  ctx.emit(Instruction::I32Const(SCALAR_TAG_MASK as i32));
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::LocalTee(src_tag));
  ctx.emit(Instruction::I32Const(0));
  ctx.emit(Instruction::I32Ne);
  ctx.emit(Instruction::I32And);
  ctx.begin_block_if();
  let i = ctx.alloc_i32(0);
  let byte_off = ctx.alloc_local_typed(ValType::I32);
  ctx.begin_block();
  ctx.begin_loop();
  ctx.loop_exit_if_ge(i, count);
  ctx.emit(Instruction::LocalGet(i));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::LocalSet(byte_off));
  ctx.emit(Instruction::LocalGet(dst_base));
  ctx.emit(Instruction::LocalGet(byte_off));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(src_base));
  ctx.emit(Instruction::LocalGet(byte_off));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
  ctx.emit(Instruction::LocalGet(src_tag));
  ctx.call_rt("__rt_box_scalar_by_tag");
  ctx.emit(Instruction::F64Store(mem_arg_f64(0)));
  ctx.i32_inc(i);
  ctx.emit(Instruction::Br(0));
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::Else);
  emit_copy_f64_loop(ctx, dst_base, src_base, count);
  ctx.emit(Instruction::End);
}

/// Compute `base_local + byte_offset` and store in a new i32 local.
pub(super) fn emit_addr_offset(ctx: &mut WasmGenCtx, base: u32, byte_offset: i32) -> u32 {
  let local = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(base));
  ctx.emit(Instruction::I32Const(byte_offset));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalSet(local));
  local
}

/// Copy `n` f64 slots from `src_base` to `dst_base` (both i32 locals).
pub(super) fn emit_copy_f64_loop(ctx: &mut WasmGenCtx, dst_base: u32, src_base: u32, n: u32) {
  let fn_idx = *ctx
    .runtime_fn_index
    .get("__rt_copy_f64_slots")
    .expect("runtime helper __rt_copy_f64_slots must exist");
  ctx.emit(Instruction::LocalGet(dst_base));
  ctx.emit(Instruction::LocalGet(src_base));
  ctx.emit(Instruction::LocalGet(n));
  ctx.emit(Instruction::Call(fn_idx));
}

/// Consume two f64 operands and push an i32 for scalar value equality:
/// like `f64.eq`, except that NaN equals NaN.
pub(super) fn emit_f64_value_eq(ctx: &mut WasmGenCtx) {
  let fn_idx = *ctx
    .runtime_fn_index
    .get("__rt_f64_value_eq")
    .unwrap_or_else(|| panic!("runtime helper missing: __rt_f64_value_eq"));
  ctx.emit(Instruction::Call(fn_idx));
}

pub(super) fn emit_runtime_lookup_i32_to_i32(ctx: &mut WasmGenCtx, helper: &str, ptr_local: u32) -> u32 {
  let result = ctx.alloc_local_typed(ValType::I32);
  let fn_idx = *ctx
    .runtime_fn_index
    .get(helper)
    .unwrap_or_else(|| panic!("runtime helper missing: {helper}"));
  ctx.emit(Instruction::LocalGet(ptr_local));
  ctx.emit(Instruction::Call(fn_idx));
  ctx.emit(Instruction::LocalSet(result));
  result
}

/// Generic count accessor — works for list, map, set (`count:u32` at offset 0).
pub(super) fn emit_ds_count(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  if args.len() != 1 {
    return Err("count expects 1 arg".into());
  }
  emit_expr(ctx, &args[0])?;
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::I32Load(mem_arg_i32(0)));
  ctx.emit(Instruction::F64ConvertI32U);
  Ok(())
}

/// Generic empty? check — `count == 0` (`count:u32` at offset 0).
pub(super) fn emit_ds_empty(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  if args.len() != 1 {
    return Err("empty? expects 1 arg".into());
  }
  ctx.emit(f64_const(1.0));
  ctx.emit(f64_const(0.0));
  emit_expr(ctx, &args[0])?;
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::I32Load(mem_arg_i32(0)));
  ctx.emit(Instruction::I32Eqz);
  ctx.emit(Instruction::Select);
  Ok(())
}

/// Allocate a container with `[count:u32 @ 0][kind:u32 @ 4]` header (`kind` constant).
pub(super) fn emit_alloc_typed_container(ctx: &mut WasmGenCtx, count_i32: u32, total_slots_i32: u32, type_tag: &str, kind: u32) -> u32 {
  let size = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(total_slots_i32));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::LocalSet(size));

  let ptr = ctx.alloc_local_typed(ValType::I32);
  emit_bump_alloc_dynamic(ctx, size, ptr, type_tag);
  emit_store_container_header_const(ctx, ptr, count_i32, kind);
  ptr
}

/// Allocate a container with `[count:u32 @ 0][kind:u32 @ 4]` header (`kind` in an i32 local).
pub(super) fn emit_alloc_typed_container_dyn(
  ctx: &mut WasmGenCtx,
  count_i32: u32,
  total_slots_i32: u32,
  type_tag: &str,
  kind_i32: u32,
) -> u32 {
  let size = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(total_slots_i32));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::LocalSet(size));

  let ptr = ctx.alloc_local_typed(ValType::I32);
  emit_bump_alloc_dynamic(ctx, size, ptr, type_tag);
  emit_store_container_header(ctx, ptr, count_i32, kind_i32);
  ptr
}

pub(super) fn emit_alloc_map_with_root_kind(ctx: &mut WasmGenCtx, count_i32: u32, root_i32: u32, kv_kind: u32) -> u32 {
  let ptr = ctx.alloc_local_typed(ValType::I32);
  emit_bump_alloc(ctx, 16, ptr, "map");
  emit_store_container_header_const(ctx, ptr, count_i32, kv_kind);
  ctx.emit(Instruction::LocalGet(ptr));
  ctx.emit(Instruction::LocalGet(root_i32));
  ctx.emit(Instruction::I32Store(mem_arg_i32(8)));
  ctx.emit(Instruction::LocalGet(ptr));
  ctx.emit(Instruction::I32Const(0));
  ctx.emit(Instruction::I32Store(mem_arg_i32(12)));
  ptr
}

// ===========================================================================
// High-level list allocation helpers
// ===========================================================================

/// Allocate a typed list with `count` (i32 local) elements and constant `ContainerSlotKind`.
pub(super) fn emit_alloc_typed_list(ctx: &mut WasmGenCtx, count: u32, elem_kind: ContainerSlotKind) -> u32 {
  let total_slots = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(count));
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalSet(total_slots));
  emit_alloc_typed_container(ctx, count, total_slots, "list", elem_kind as u32)
}

/// Allocate a typed list with `count` (i32 local) elements and dynamic `elem_kind` i32 local.
pub(super) fn emit_alloc_typed_list_dyn(ctx: &mut WasmGenCtx, count: u32, elem_kind_i32: u32) -> u32 {
  let total_slots = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(count));
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalSet(total_slots));
  emit_alloc_typed_container_dyn(ctx, count, total_slots, "list", elem_kind_i32)
}

/// Allocate a list with `count` (i32 local) elements (`DynamicBoxed` default).
pub(super) fn emit_alloc_list(ctx: &mut WasmGenCtx, count: u32) -> u32 {
  emit_alloc_typed_list(ctx, count, ContainerSlotKind::DynamicBoxed)
}

/// Load the f64 element at index `i` (i32 local) from a list pointer `list_ptr` (i32 local).
/// Pushes the f64 value on the WASM stack.
/// Memory layout: list_ptr[0] = count, list_ptr[8 + i*8] = elem[i].
/// i.e. address = list_ptr + (1 + i) * 8
pub(super) fn emit_list_load_elem(ctx: &mut WasmGenCtx, list_ptr: u32, i: u32) {
  ctx.emit(Instruction::LocalGet(list_ptr));
  ctx.emit(Instruction::LocalGet(i));
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
}

/// Compute the i32 address of list element at index `i` (both i32 locals).
/// Allocates a new i32 local, stores the address in it, and returns it.
/// address = list_ptr + (1 + i) * 8
#[allow(dead_code)]
pub(super) fn emit_list_elem_addr(ctx: &mut WasmGenCtx, list_ptr: u32, i: u32) -> u32 {
  let addr = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(list_ptr));
  ctx.emit(Instruction::LocalGet(i));
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalSet(addr));
  addr
}

/// Load list element at index `i` as an i32 pointer.
/// Allocates a new i32 local, stores the truncated pointer, returns it.
/// Equivalent to: `emit_list_load_elem(ctx, list_ptr, i) + I32TruncF64U + LocalSet(new)`.
pub(super) fn emit_list_load_ptr(ctx: &mut WasmGenCtx, list_ptr: u32, i: u32) -> u32 {
  let ptr = ctx.alloc_local_typed(ValType::I32);
  emit_list_load_elem(ctx, list_ptr, i);
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::LocalSet(ptr));
  ptr
}

/// Store f64 value `val` at list index `idx` inside `dst` (all i32 locals).
/// address = dst + 8 + idx * 8  (slot 0 is the count header)
/// Pattern: `LocalGet(dst) + I32Const(8) + I32Add + LocalGet(idx) + I32Const(8) + I32Mul + I32Add + LocalGet(val) + F64Store(0)`.
pub(super) fn emit_list_store_elem(ctx: &mut WasmGenCtx, dst: u32, idx: u32, val: u32) {
  ctx.emit(Instruction::LocalGet(dst));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(idx));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(val));
  ctx.emit(Instruction::F64Store(mem_arg_f64(0)));
}

// ===========================================================================
// HOF list-iteration skeleton
// ===========================================================================

/// Begin a standard indexed iteration loop over a list.
///
/// Emits: `i=0` init, `begin_block + begin_loop + loop_exit_if_ge(i, count)`,
/// loads `src_ptr[i]` into `elem`.
///
/// Returns `(i, elem)` locals.  Caller emits the loop body, then calls
/// `emit_list_iter_end(ctx, i)` to close the loop.
///
/// ```text
/// let (i, elem) = emit_list_iter_begin(ctx, src_ptr, count);
/// // … body using elem and i …
/// emit_list_iter_end(ctx, i);
/// ```
pub(super) fn emit_list_iter_begin(ctx: &mut WasmGenCtx, src_ptr: u32, count: u32) -> (u32, u32) {
  let i = ctx.alloc_i32(0);
  let elem = ctx.alloc_local();
  ctx.begin_block();
  ctx.begin_loop();
  ctx.loop_exit_if_ge(i, count);
  emit_list_load_elem(ctx, src_ptr, i);
  ctx.emit(Instruction::LocalSet(elem));
  (i, elem)
}

/// Close a loop opened by `emit_list_iter_begin`: `i++`, `br_loop`, `end_block_loop`.
pub(super) fn emit_list_iter_end(ctx: &mut WasmGenCtx, i: u32) {
  ctx.i32_inc(i);
  ctx.br_loop();
  ctx.end_block_loop();
}
