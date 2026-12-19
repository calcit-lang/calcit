//! Lifting Canonical ABI linear-memory values into Perceus heap/scalar representations.

use calcit_core::calcit::{CalcitNumericRefinement, CalcitTypeAnnotation};
use cirru_edn::EdnTag;
use wasm_encoder::{BlockType, Instruction, ValType};

use crate::perceus_codegen::{
  CompileEnv, DESC_LIST_HEAP, DESC_LIST_SCALAR, FN_ALLOC, FREE_LIST_MAX_BYTES, LARGE_BLOCK_SIZE_TAG, MIN_ALLOC_BYTES,
  PerceusCodegenError, classify_ownership, compute_header_size_tag, extract_list_elem_type, mem_f64, mem_i32, mem_u8,
  unwrap_schema_alias, wasm_val_type,
};

use super::super::cabi_types::{
  CabiType, cabi_enum_discrim_size, cabi_fields_layout, cabi_memory_layout, cabi_variant_cases_layout, subst_enum_variants,
  subst_struct_fields,
};
use super::super::{ComponentModulePlan, RawFnBuilder, mem_f32, mem_i16, mem_i64};

impl ComponentModulePlan {
  /// Lift a Canonical ABI value from memory `src_addr + src_off` into a Perceus WASM local,
  /// freeing transferred CABI-owned buffers (`free_cabi == true`) via `$cabi_free`.
  #[allow(clippy::too_many_arguments)]
  pub(super) fn emit_lift_cabi_from_mem(
    &self,
    owner: &str,
    b: &mut RawFnBuilder,
    env: &CompileEnv<'_>,
    cabi_ty: &CabiType,
    perceus_ty: &CalcitTypeAnnotation,
    src_addr: u32,
    src_off: i32,
    free_cabi: bool,
  ) -> Result<u32, PerceusCodegenError> {
    let free_idx = self.fn_cabi_free.expect("cabi_free");
    let utf8_idx = self.fn_utf8_valid.expect("utf8_valid");
    let str_copy_idx = self.fn_str_from_cabi.expect("str_from_cabi");
    let buf_copy_idx = self.fn_buf_from_cabi.expect("buf_from_cabi");

    let target_vt = wasm_val_type(perceus_ty);
    let out = b.local(target_vt);

    match cabi_ty {
      CabiType::Unit => {
        b.extend([Instruction::I32Const(0), Instruction::LocalSet(out)]);
      }
      CabiType::Bool => {
        let raw = b.i32();
        b.extend([
          Instruction::LocalGet(src_addr),
          Instruction::I32Load8U(mem_u8(src_off as u64)),
          Instruction::LocalTee(raw),
          Instruction::I32Const(1),
          Instruction::I32GtU,
          Instruction::If(BlockType::Empty),
          Instruction::Unreachable,
          Instruction::End,
          Instruction::LocalGet(raw),
          Instruction::LocalSet(out),
        ]);
      }
      CabiType::Char => {
        let cp = b.i32();
        b.extend([
          Instruction::LocalGet(src_addr),
          Instruction::I32Load(mem_i32(src_off as u64)),
          Instruction::LocalTee(cp),
          Instruction::I32Const(0x10_FFFF),
          Instruction::I32GtU,
          Instruction::LocalGet(cp),
          Instruction::I32Const(-0x800),
          Instruction::I32And,
          Instruction::I32Const(0xD800),
          Instruction::I32Eq,
          Instruction::I32Or,
          Instruction::If(BlockType::Empty),
          Instruction::Unreachable,
          Instruction::End,
        ]);
        if target_vt == ValType::F64 {
          b.extend([Instruction::LocalGet(cp), Instruction::F64ConvertI32U, Instruction::LocalSet(out)]);
        } else {
          b.extend([Instruction::LocalGet(cp), Instruction::LocalSet(out)]);
        }
      }
      CabiType::Number => {
        b.extend([
          Instruction::LocalGet(src_addr),
          Instruction::F64Load(mem_f64(src_off as u64)),
          Instruction::LocalSet(out),
        ]);
      }
      CabiType::Resource { desc_id, owned, .. } => {
        let layout = env
          .registry
          .lookup_struct_spec(None, perceus_ty, None)
          .ok_or_else(|| PerceusCodegenError::new(owner, format!("missing StructLayout for WIT resource desc_id={desc_id}")))?;
        let handle = b.i32();
        let cell = b.i32();
        b.extend([
          Instruction::LocalGet(src_addr),
          Instruction::I32Load(mem_i32(src_off as u64)),
          Instruction::LocalSet(handle),
          Instruction::I32Const(layout.total_bytes),
          Instruction::Call(env.import_offset + FN_ALLOC),
          Instruction::LocalSet(cell),
          Instruction::LocalGet(cell),
          Instruction::I32Const(1),
          Instruction::I32Store(mem_i32(0)),
          Instruction::LocalGet(cell),
          Instruction::I32Const(layout.kind_and_size),
          Instruction::I32Store(mem_i32(4)),
          Instruction::LocalGet(cell),
          Instruction::LocalGet(handle),
          Instruction::I32Store(mem_i32(8)),
          Instruction::LocalGet(cell),
          Instruction::I32Const(if *owned { 1 } else { 2 }),
          Instruction::I32Store(mem_i32(12)),
          Instruction::LocalGet(cell),
          Instruction::LocalSet(out),
        ]);
      }
      CabiType::Numeric(kind) => {
        b.emit(Instruction::LocalGet(src_addr));
        match kind {
          CalcitNumericRefinement::Int8 => {
            b.extend([Instruction::I32Load8S(mem_u8(src_off as u64)), Instruction::F64ConvertI32S]);
          }
          CalcitNumericRefinement::UInt8 => {
            b.extend([Instruction::I32Load8U(mem_u8(src_off as u64)), Instruction::F64ConvertI32U]);
          }
          CalcitNumericRefinement::Int16 => {
            b.extend([Instruction::I32Load16S(mem_i16(src_off as u64)), Instruction::F64ConvertI32S]);
          }
          CalcitNumericRefinement::UInt16 => {
            b.extend([Instruction::I32Load16U(mem_i16(src_off as u64)), Instruction::F64ConvertI32U]);
          }
          CalcitNumericRefinement::Int32 => {
            b.extend([Instruction::I32Load(mem_i32(src_off as u64)), Instruction::F64ConvertI32S]);
          }
          CalcitNumericRefinement::UInt32 | CalcitNumericRefinement::Char => {
            b.extend([Instruction::I32Load(mem_i32(src_off as u64)), Instruction::F64ConvertI32U]);
          }
          CalcitNumericRefinement::Int64 => {
            let v64 = b.i64();
            b.extend([
              Instruction::I64Load(mem_i64(src_off as u64)),
              Instruction::LocalTee(v64),
              Instruction::I64Const(-9_007_199_254_740_991),
              Instruction::I64LtS,
              Instruction::LocalGet(v64),
              Instruction::I64Const(9_007_199_254_740_991),
              Instruction::I64GtS,
              Instruction::I32Or,
              Instruction::If(BlockType::Empty),
              Instruction::Unreachable,
              Instruction::End,
              Instruction::LocalGet(v64),
              Instruction::F64ConvertI64S,
            ]);
          }
          CalcitNumericRefinement::UInt64 => {
            let v64 = b.i64();
            b.extend([
              Instruction::I64Load(mem_i64(src_off as u64)),
              Instruction::LocalTee(v64),
              Instruction::I64Const(9_007_199_254_740_991),
              Instruction::I64GtU,
              Instruction::If(BlockType::Empty),
              Instruction::Unreachable,
              Instruction::End,
              Instruction::LocalGet(v64),
              Instruction::F64ConvertI64U,
            ]);
          }
          CalcitNumericRefinement::Float32 => {
            let v32 = b.local(ValType::F32);
            b.extend([
              Instruction::F32Load(mem_f32(src_off as u64)),
              Instruction::LocalTee(v32),
              Instruction::LocalGet(v32),
              Instruction::F32Ne,
              Instruction::If(BlockType::Empty),
              Instruction::Unreachable,
              Instruction::End,
              Instruction::LocalGet(v32),
              Instruction::F64PromoteF32,
            ]);
          }
          CalcitNumericRefinement::Float64 => {
            b.emit(Instruction::F64Load(mem_f64(src_off as u64)));
          }
        }
        b.emit(Instruction::LocalSet(out));
      }
      CabiType::String | CabiType::Buffer => {
        let is_str = matches!(cabi_ty, CabiType::String);
        let ptr = b.i32();
        let len = b.i32();
        b.extend([
          Instruction::LocalGet(src_addr),
          Instruction::I32Load(mem_i32(src_off as u64)),
          Instruction::LocalSet(ptr),
          Instruction::LocalGet(src_addr),
          Instruction::I32Load(mem_i32((src_off + 4) as u64)),
          Instruction::LocalSet(len),
          Instruction::LocalGet(ptr),
          Instruction::I64ExtendI32U,
          Instruction::LocalGet(len),
          Instruction::I64ExtendI32U,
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
        if is_str {
          b.extend([
            Instruction::LocalGet(ptr),
            Instruction::LocalGet(len),
            Instruction::Call(utf8_idx),
            Instruction::I32Eqz,
            Instruction::If(BlockType::Empty),
            Instruction::Unreachable,
            Instruction::End,
          ]);
        }
        b.extend([
          Instruction::LocalGet(ptr),
          Instruction::LocalGet(len),
          Instruction::Call(if is_str { str_copy_idx } else { buf_copy_idx }),
          Instruction::LocalSet(out),
        ]);
        if free_cabi {
          b.extend([
            Instruction::LocalGet(ptr),
            Instruction::I32Const(0),
            Instruction::I32Ne,
            Instruction::LocalGet(len),
            Instruction::I32Const(0),
            Instruction::I32GtU,
            Instruction::I32And,
            Instruction::If(BlockType::Empty),
            Instruction::LocalGet(ptr),
            Instruction::LocalGet(len),
            Instruction::Call(free_idx),
            Instruction::End,
          ]);
        }
      }
      CabiType::List(elem_cabi) => {
        let elem_ty = extract_list_elem_type(perceus_ty)
          .ok_or_else(|| PerceusCodegenError::new(owner, "expected List<T> in Canonical ABI lift"))?;
        let elem_clean = unwrap_schema_alias(elem_ty.as_ref()).unwrap_or(elem_ty);
        let elem_vt = wasm_val_type(elem_clean.as_ref());
        let elem_is_heap = classify_ownership(elem_clean.as_ref()).is_heap_managed() && elem_vt == ValType::I32;
        let desc_id = if elem_is_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };
        let stride = 8i32;
        let elem_cabi_layout = cabi_memory_layout(elem_cabi);

        let ptr = b.i32();
        let len = b.i32();
        let cabi_bytes = b.i64();
        let alloc_bytes = b.i64();
        let total = b.i32();
        let size_tag = b.i32();
        let idx = b.i32();
        let elem_addr = b.i32();
        b.extend([
          Instruction::LocalGet(src_addr),
          Instruction::I32Load(mem_i32(src_off as u64)),
          Instruction::LocalSet(ptr),
          Instruction::LocalGet(src_addr),
          Instruction::I32Load(mem_i32((src_off + 4) as u64)),
          Instruction::LocalSet(len),
        ]);
        if elem_cabi_layout.alignment > 1 {
          b.extend([
            Instruction::LocalGet(ptr),
            Instruction::I32Const(elem_cabi_layout.alignment - 1),
            Instruction::I32And,
            Instruction::If(BlockType::Empty),
            Instruction::Unreachable,
            Instruction::End,
          ]);
        }
        b.extend([
          Instruction::LocalGet(len),
          Instruction::I64ExtendI32U,
          Instruction::I64Const(i64::from(elem_cabi_layout.size)),
          Instruction::I64Mul,
          Instruction::LocalTee(cabi_bytes),
          Instruction::I64Const(i64::from(u32::MAX)),
          Instruction::I64GtU,
          Instruction::If(BlockType::Empty),
          Instruction::Unreachable,
          Instruction::End,
          Instruction::LocalGet(ptr),
          Instruction::I64ExtendI32U,
          Instruction::LocalGet(cabi_bytes),
          Instruction::I64Add,
          Instruction::MemorySize(0),
          Instruction::I64ExtendI32U,
          Instruction::I64Const(16),
          Instruction::I64Shl,
          Instruction::I64GtU,
          Instruction::If(BlockType::Empty),
          Instruction::Unreachable,
          Instruction::End,
          Instruction::LocalGet(len),
          Instruction::I64ExtendI32U,
          Instruction::I64Const(i64::from(stride)),
          Instruction::I64Mul,
          Instruction::I64Const(16 + 7),
          Instruction::I64Add,
          Instruction::I64Const(!7i64),
          Instruction::I64And,
          Instruction::LocalTee(alloc_bytes),
          Instruction::I64Const(i64::from(i32::MAX as u32)),
          Instruction::I64GtU,
          Instruction::If(BlockType::Empty),
          Instruction::Unreachable,
          Instruction::End,
          Instruction::LocalGet(alloc_bytes),
          Instruction::I32WrapI64,
          Instruction::LocalTee(total),
          Instruction::I32Const(FREE_LIST_MAX_BYTES),
          Instruction::I32LtU,
          Instruction::If(BlockType::Result(ValType::I32)),
          Instruction::LocalGet(total),
          Instruction::Else,
          Instruction::I32Const(LARGE_BLOCK_SIZE_TAG),
          Instruction::End,
          Instruction::LocalSet(size_tag),
          Instruction::LocalGet(total),
          Instruction::Call(env.import_offset + FN_ALLOC),
          Instruction::LocalTee(out),
          Instruction::I32Const(1),
          Instruction::I32Store(mem_i32(0)),
          Instruction::LocalGet(out),
          Instruction::LocalGet(size_tag),
          Instruction::I32Const(16),
          Instruction::I32Shl,
          Instruction::I32Const(desc_id),
          Instruction::I32Or,
          Instruction::I32Store(mem_i32(4)),
          Instruction::LocalGet(out),
          Instruction::LocalGet(len),
          Instruction::I32Store(mem_i32(8)),
          Instruction::LocalGet(out),
          Instruction::LocalGet(len),
          Instruction::I32Store(mem_i32(12)),
          Instruction::I32Const(0),
          Instruction::LocalSet(idx),
          Instruction::Block(BlockType::Empty),
          Instruction::Loop(BlockType::Empty),
          Instruction::LocalGet(idx),
          Instruction::LocalGet(len),
          Instruction::I32GeU,
          Instruction::BrIf(1),
          Instruction::LocalGet(ptr),
          Instruction::LocalGet(idx),
          Instruction::I32Const(elem_cabi_layout.size),
          Instruction::I32Mul,
          Instruction::I32Add,
          Instruction::LocalSet(elem_addr),
        ]);
        let lifted_elem = self.emit_lift_cabi_from_mem(owner, b, env, elem_cabi, elem_clean.as_ref(), elem_addr, 0, free_cabi)?;
        b.extend([
          Instruction::LocalGet(out),
          Instruction::LocalGet(idx),
          Instruction::I32Const(stride),
          Instruction::I32Mul,
          Instruction::I32Add,
          Instruction::LocalGet(lifted_elem),
        ]);
        b.emit(if elem_vt == ValType::F64 {
          Instruction::F64Store(mem_f64(16))
        } else {
          Instruction::I32Store(mem_i32(16))
        });
        b.extend([
          Instruction::LocalGet(idx),
          Instruction::I32Const(1),
          Instruction::I32Add,
          Instruction::LocalSet(idx),
          Instruction::Br(0),
          Instruction::End,
          Instruction::End,
        ]);
        if free_cabi && elem_cabi_layout.size > 0 {
          b.extend([
            Instruction::LocalGet(ptr),
            Instruction::I32Const(0),
            Instruction::I32Ne,
            Instruction::LocalGet(len),
            Instruction::I32Const(0),
            Instruction::I32GtU,
            Instruction::I32And,
            Instruction::If(BlockType::Empty),
            Instruction::LocalGet(ptr),
            Instruction::LocalGet(len),
            Instruction::I32Const(elem_cabi_layout.size),
            Instruction::I32Mul,
            Instruction::Call(free_idx),
            Instruction::End,
          ]);
        }
      }
      CabiType::Tuple(wit_items) => {
        let p_clean = unwrap_schema_alias(perceus_ty);
        let p_target = p_clean.as_deref().unwrap_or(perceus_ty);
        let CalcitTypeAnnotation::Tuple(slots) = p_target else {
          return Err(PerceusCodegenError::new(owner, "expected Tuple Perceus type in Canonical ABI lift"));
        };
        let (total_bytes, kind_and_size) = if let Some(s_layout) = env.registry.lookup_struct_spec(None, p_target, None) {
          (s_layout.total_bytes, s_layout.kind_and_size)
        } else {
          let any_heap = slots.iter().any(|s| classify_ownership(s.as_ref()).is_heap_managed());
          let desc = if any_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };
          let tb = (16 + (slots.len() as i32) * 8).max(MIN_ALLOC_BYTES);
          let ks = (compute_header_size_tag(tb) << 16) | (desc & 0xFFFF);
          (tb, ks)
        };
        let (_, offsets) = cabi_fields_layout(wit_items.iter());
        let mut lifted_fields = Vec::with_capacity(wit_items.len());
        for (i, ((item_cabi, off), slot_ty)) in wit_items.iter().zip(offsets).zip(slots.iter()).enumerate() {
          let fvt = wasm_val_type(slot_ty.as_ref());
          let lv = self.emit_lift_cabi_from_mem(owner, b, env, item_cabi, slot_ty.as_ref(), src_addr, src_off + off, free_cabi)?;
          lifted_fields.push((16 + (i as u64) * 8, fvt, lv));
        }
        b.extend([
          Instruction::I32Const(total_bytes),
          Instruction::Call(env.import_offset + FN_ALLOC),
          Instruction::LocalTee(out),
          Instruction::I32Const(1),
          Instruction::I32Store(mem_i32(0)),
          Instruction::LocalGet(out),
          Instruction::I32Const(kind_and_size),
          Instruction::I32Store(mem_i32(4)),
          Instruction::LocalGet(out),
          Instruction::I32Const(wit_items.len() as i32),
          Instruction::I32Store(mem_i32(8)),
          Instruction::LocalGet(out),
          Instruction::I32Const(wit_items.len() as i32),
          Instruction::I32Store(mem_i32(12)),
        ]);
        for (foff, fvt, lv) in lifted_fields {
          b.extend([Instruction::LocalGet(out), Instruction::LocalGet(lv)]);
          b.emit(if fvt == ValType::F64 {
            Instruction::F64Store(mem_f64(foff))
          } else {
            Instruction::I32Store(mem_i32(foff))
          });
        }
      }
      CabiType::Struct { wit_fields, .. } => {
        let p_clean = unwrap_schema_alias(perceus_ty);
        let p_target = p_clean.as_deref().unwrap_or(perceus_ty);
        let s_layout = env
          .registry
          .lookup_struct_spec(None, p_target, None)
          .ok_or_else(|| PerceusCodegenError::new(owner, "missing StructLayout in Canonical ABI lift"))?;
        let (_, field_tys) = subst_struct_fields(env.registry, None, p_target)
          .ok_or_else(|| PerceusCodegenError::new(owner, "missing StructTemplate in Canonical ABI lift"))?;
        let (_, offsets) = cabi_fields_layout(wit_fields.iter().map(|(_, t)| t));
        let mut lifted_fields = Vec::with_capacity(wit_fields.len());
        for ((f_tag, f_cabi), off) in wit_fields.iter().zip(offsets) {
          let f_idx = s_layout
            .fields
            .iter()
            .position(|f| f.tag == *f_tag)
            .ok_or_else(|| PerceusCodegenError::new(owner, "missing struct field in Canonical ABI lift"))?;
          let sf = &s_layout.fields[f_idx];
          let (_, f_ty) = field_tys
            .iter()
            .find(|(t, _)| t == f_tag)
            .ok_or_else(|| PerceusCodegenError::new(owner, "missing struct field type in Canonical ABI lift"))?;
          let lv = self.emit_lift_cabi_from_mem(owner, b, env, f_cabi, f_ty.as_ref(), src_addr, src_off + off, free_cabi)?;
          lifted_fields.push((8 + (f_idx as u64) * 8, sf.val_type, lv));
        }
        b.extend([
          Instruction::I32Const(s_layout.total_bytes),
          Instruction::Call(env.import_offset + FN_ALLOC),
          Instruction::LocalTee(out),
          Instruction::I32Const(1),
          Instruction::I32Store(mem_i32(0)),
          Instruction::LocalGet(out),
          Instruction::I32Const(s_layout.kind_and_size),
          Instruction::I32Store(mem_i32(4)),
        ]);
        for (foff, fvt, lv) in lifted_fields {
          b.extend([Instruction::LocalGet(out), Instruction::LocalGet(lv)]);
          b.emit(if fvt == ValType::F64 {
            Instruction::F64Store(mem_f64(foff))
          } else {
            Instruction::I32Store(mem_i32(foff))
          });
        }
      }
      CabiType::Option(inner_cabi) => {
        let p_clean = unwrap_schema_alias(perceus_ty);
        let p_target = p_clean.as_deref().unwrap_or(perceus_ty);
        let e_layout = env
          .registry
          .lookup_enum_spec(None, p_target, None)
          .ok_or_else(|| PerceusCodegenError::new(owner, "missing Option EnumLayout in Canonical ABI lift"))?;
        let (_, var_tys) = subst_enum_variants(env.registry, None, p_target)
          .ok_or_else(|| PerceusCodegenError::new(owner, "missing Option EnumTemplate in Canonical ABI lift"))?;
        let some_idx = e_layout.resolve_variant_index(&EdnTag::new("some"), None).unwrap_or(0);
        let none_idx = e_layout.resolve_variant_index(&EdnTag::new("none"), None).unwrap_or(1);
        let inner_ty = var_tys[some_idx].1[0].clone();
        let some_off = 16u64;
        let some_vt = wasm_val_type(inner_ty.as_ref());
        let cases = [vec![], vec![(**inner_cabi).clone()]];
        let (_, payload_off, _) = cabi_variant_cases_layout(&cases);
        let hdr = e_layout.kind_and_size;
        let disc = b.i32();
        b.extend([
          Instruction::LocalGet(src_addr),
          Instruction::I32Load8U(mem_u8(src_off as u64)),
          Instruction::LocalTee(disc),
          Instruction::I32Const(1),
          Instruction::I32GtU,
          Instruction::If(BlockType::Empty),
          Instruction::Unreachable,
          Instruction::End,
          Instruction::LocalGet(disc),
          Instruction::If(BlockType::Empty),
        ]);
        let lv = self.emit_lift_cabi_from_mem(
          owner,
          b,
          env,
          inner_cabi,
          inner_ty.as_ref(),
          src_addr,
          src_off + payload_off,
          free_cabi,
        )?;
        b.extend([
          Instruction::I32Const(e_layout.total_bytes),
          Instruction::Call(env.import_offset + FN_ALLOC),
          Instruction::LocalTee(out),
          Instruction::I32Const(1),
          Instruction::I32Store(mem_i32(0)),
          Instruction::LocalGet(out),
          Instruction::I32Const(hdr),
          Instruction::I32Store(mem_i32(4)),
          Instruction::LocalGet(out),
          Instruction::I32Const(some_idx as i32),
          Instruction::I32Store(mem_i32(8)),
          Instruction::LocalGet(out),
          Instruction::LocalGet(lv),
        ]);
        b.emit(if some_vt == ValType::F64 {
          Instruction::F64Store(mem_f64(some_off))
        } else {
          Instruction::I32Store(mem_i32(some_off))
        });
        b.extend([
          Instruction::Else,
          Instruction::I32Const(e_layout.total_bytes),
          Instruction::Call(env.import_offset + FN_ALLOC),
          Instruction::LocalTee(out),
          Instruction::I32Const(1),
          Instruction::I32Store(mem_i32(0)),
          Instruction::LocalGet(out),
          Instruction::I32Const(hdr),
          Instruction::I32Store(mem_i32(4)),
          Instruction::LocalGet(out),
          Instruction::I32Const(none_idx as i32),
          Instruction::I32Store(mem_i32(8)),
          Instruction::End,
        ]);
      }
      CabiType::Result(ok_cabi, err_cabi) => {
        let p_clean = unwrap_schema_alias(perceus_ty);
        let p_target = p_clean.as_deref().unwrap_or(perceus_ty);
        let e_layout = env
          .registry
          .lookup_enum_spec(None, p_target, None)
          .ok_or_else(|| PerceusCodegenError::new(owner, "missing Result EnumLayout in Canonical ABI lift"))?;
        let (_, var_tys) = subst_enum_variants(env.registry, None, p_target)
          .ok_or_else(|| PerceusCodegenError::new(owner, "missing Result EnumTemplate in Canonical ABI lift"))?;
        let ok_idx = e_layout.resolve_variant_index(&EdnTag::new("ok"), None).unwrap_or(0);
        let err_idx = e_layout.resolve_variant_index(&EdnTag::new("err"), None).unwrap_or(1);
        let ok_ty = var_tys[ok_idx].1[0].clone();
        let err_ty = var_tys[err_idx].1[0].clone();
        let ok_off = 16u64;
        let err_off = 16u64;
        let ok_vt = wasm_val_type(ok_ty.as_ref());
        let err_vt = wasm_val_type(err_ty.as_ref());
        let cases = [vec![(**ok_cabi).clone()], vec![(**err_cabi).clone()]];
        let (_, payload_off, _) = cabi_variant_cases_layout(&cases);
        let hdr = e_layout.kind_and_size;
        let disc = b.i32();
        b.extend([
          Instruction::LocalGet(src_addr),
          Instruction::I32Load8U(mem_u8(src_off as u64)),
          Instruction::LocalTee(disc),
          Instruction::I32Const(1),
          Instruction::I32GtU,
          Instruction::If(BlockType::Empty),
          Instruction::Unreachable,
          Instruction::End,
          Instruction::LocalGet(disc),
          Instruction::I32Eqz,
          Instruction::If(BlockType::Empty),
        ]);
        let ok_lv = self.emit_lift_cabi_from_mem(owner, b, env, ok_cabi, ok_ty.as_ref(), src_addr, src_off + payload_off, free_cabi)?;
        b.extend([
          Instruction::I32Const(e_layout.total_bytes),
          Instruction::Call(env.import_offset + FN_ALLOC),
          Instruction::LocalTee(out),
          Instruction::I32Const(1),
          Instruction::I32Store(mem_i32(0)),
          Instruction::LocalGet(out),
          Instruction::I32Const(hdr),
          Instruction::I32Store(mem_i32(4)),
          Instruction::LocalGet(out),
          Instruction::I32Const(ok_idx as i32),
          Instruction::I32Store(mem_i32(8)),
          Instruction::LocalGet(out),
          Instruction::LocalGet(ok_lv),
        ]);
        b.emit(if ok_vt == ValType::F64 {
          Instruction::F64Store(mem_f64(ok_off))
        } else {
          Instruction::I32Store(mem_i32(ok_off))
        });
        b.emit(Instruction::Else);
        let err_lv =
          self.emit_lift_cabi_from_mem(owner, b, env, err_cabi, err_ty.as_ref(), src_addr, src_off + payload_off, free_cabi)?;
        b.extend([
          Instruction::I32Const(e_layout.total_bytes),
          Instruction::Call(env.import_offset + FN_ALLOC),
          Instruction::LocalTee(out),
          Instruction::I32Const(1),
          Instruction::I32Store(mem_i32(0)),
          Instruction::LocalGet(out),
          Instruction::I32Const(hdr),
          Instruction::I32Store(mem_i32(4)),
          Instruction::LocalGet(out),
          Instruction::I32Const(err_idx as i32),
          Instruction::I32Store(mem_i32(8)),
          Instruction::LocalGet(out),
          Instruction::LocalGet(err_lv),
        ]);
        b.emit(if err_vt == ValType::F64 {
          Instruction::F64Store(mem_f64(err_off))
        } else {
          Instruction::I32Store(mem_i32(err_off))
        });
        b.emit(Instruction::End);
      }
      CabiType::Enum { wit_variants, .. } => {
        let p_clean = unwrap_schema_alias(perceus_ty);
        let p_target = p_clean.as_deref().unwrap_or(perceus_ty);
        let e_layout = env
          .registry
          .lookup_enum_spec(None, p_target, None)
          .ok_or_else(|| PerceusCodegenError::new(owner, "missing EnumLayout in Canonical ABI lift"))?;
        let (_, var_tys) = subst_enum_variants(env.registry, None, p_target)
          .ok_or_else(|| PerceusCodegenError::new(owner, "missing EnumTemplate in Canonical ABI lift"))?;
        let cases: Vec<Vec<CabiType>> = wit_variants.iter().map(|(_, p)| p.clone()).collect();
        let (_, payload_off, payloads_layout) = cabi_variant_cases_layout(&cases);
        let disc_sz = cabi_enum_discrim_size(wit_variants.len());
        let hdr = e_layout.kind_and_size;
        let disc = b.i32();
        b.emit(Instruction::LocalGet(src_addr));
        b.emit(match disc_sz {
          1 => Instruction::I32Load8U(mem_u8(src_off as u64)),
          2 => Instruction::I32Load16U(mem_i16(src_off as u64)),
          _ => Instruction::I32Load(mem_i32(src_off as u64)),
        });
        b.extend([
          Instruction::LocalTee(disc),
          Instruction::I32Const(wit_variants.len() as i32),
          Instruction::I32GeU,
          Instruction::If(BlockType::Empty),
          Instruction::Unreachable,
          Instruction::End,
        ]);
        for (wit_idx, ((v_tag, v_cabi_payloads), (_, p_offsets))) in wit_variants.iter().zip(payloads_layout).enumerate() {
          let p_idx = e_layout
            .resolve_variant_index(v_tag, None)
            .ok_or_else(|| PerceusCodegenError::new(owner, "missing enum variant in Canonical ABI lift"))?;
          let p_types = &var_tys[p_idx].1;
          b.extend([
            Instruction::LocalGet(disc),
            Instruction::I32Const(wit_idx as i32),
            Instruction::I32Eq,
            Instruction::If(BlockType::Empty),
          ]);
          let mut lifted_payloads = Vec::with_capacity(v_cabi_payloads.len());
          for (j, ((pc, off), pt)) in v_cabi_payloads.iter().zip(p_offsets).zip(p_types).enumerate() {
            let lv = self.emit_lift_cabi_from_mem(owner, b, env, pc, pt.as_ref(), src_addr, src_off + payload_off + off, free_cabi)?;
            lifted_payloads.push((16 + (j as u64) * 8, wasm_val_type(pt.as_ref()), lv));
          }
          b.extend([
            Instruction::I32Const(e_layout.total_bytes),
            Instruction::Call(env.import_offset + FN_ALLOC),
            Instruction::LocalTee(out),
            Instruction::I32Const(1),
            Instruction::I32Store(mem_i32(0)),
            Instruction::LocalGet(out),
            Instruction::I32Const(hdr),
            Instruction::I32Store(mem_i32(4)),
            Instruction::LocalGet(out),
            Instruction::I32Const(p_idx as i32),
            Instruction::I32Store(mem_i32(8)),
          ]);
          for (poff, pvt, lv) in lifted_payloads {
            b.extend([Instruction::LocalGet(out), Instruction::LocalGet(lv)]);
            b.emit(if pvt == ValType::F64 {
              Instruction::F64Store(mem_f64(poff))
            } else {
              Instruction::I32Store(mem_i32(poff))
            });
          }
          b.emit(Instruction::End);
        }
      }
    }
    Ok(out)
  }
}
