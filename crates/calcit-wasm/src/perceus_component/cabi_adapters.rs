//! Canonical ABI export & import adapters (`defwasm-export` / `defwasm-import`).

use std::collections::HashMap;

use calcit_core::calcit::{CalcitNumericRefinement, CalcitTypeAnnotation};
use calcit_core::perceus_rc::PerceusFn;
use cirru_edn::EdnTag;
use wasm_encoder::{BlockType, Function, Ieee32, Ieee64, Instruction, TypeSection, ValType};

use crate::perceus_codegen::{
  CompileEnv, DESC_LIST_HEAP, DESC_LIST_SCALAR, FN_ALLOC, FN_RC_DROP, FREE_LIST_MAX_BYTES, LARGE_BLOCK_SIZE_TAG, MIN_ALLOC_BYTES,
  PerceusCodegenError, classify_ownership, compute_header_size_tag, extract_list_elem_type, mem_f64, mem_i32, mem_u8,
  unwrap_schema_alias, wasm_val_type,
};

use super::cabi_types::{
  CabiExportAdapter, CabiType, cabi_enum_discrim_size, cabi_fields_layout, cabi_flat_types, cabi_memory_layout,
  cabi_variant_cases_layout, subst_enum_variants, subst_struct_fields,
};
use super::plan::cabi_export_wasm_sig;
use super::{CABI_MAX_FLAT_PARAMS, CABI_MAX_FLAT_RESULTS, ComponentModulePlan, RawFnBuilder, mem_f32, mem_i16, mem_i64};

// ---------------------------------------------------------------------------
// Canonical ABI Export & Import Adapters (`defwasm-export` / `defwasm-import`)
// ---------------------------------------------------------------------------

fn emit_flat_convert(b: &mut RawFnBuilder, from: ValType, to: ValType) {
  match (from, to) {
    (a, c) if a == c => {}
    (ValType::I32, ValType::I64) => b.emit(Instruction::I64ExtendI32U),
    (ValType::I32, ValType::F32) => b.emit(Instruction::F32ReinterpretI32),
    (ValType::F32, ValType::I32) => b.emit(Instruction::I32ReinterpretF32),
    (ValType::F32, ValType::I64) => {
      b.extend([Instruction::I32ReinterpretF32, Instruction::I64ExtendI32U]);
    }
    (ValType::F64, ValType::I64) => b.emit(Instruction::I64ReinterpretF64),
    (ValType::I64, ValType::I32) => b.emit(Instruction::I32WrapI64),
    (ValType::I64, ValType::F32) => {
      b.extend([Instruction::I32WrapI64, Instruction::F32ReinterpretI32]);
    }
    (ValType::I64, ValType::F64) => b.emit(Instruction::F64ReinterpretI64),
    _ => b.emit(Instruction::Unreachable),
  }
}

fn emit_flat_zero(b: &mut RawFnBuilder, vt: ValType) {
  b.emit(match vt {
    ValType::I32 => Instruction::I32Const(0),
    ValType::I64 => Instruction::I64Const(0),
    ValType::F32 => Instruction::F32Const(Ieee32::from(0.0)),
    ValType::F64 => Instruction::F64Const(Ieee64::from(0.0)),
    _ => Instruction::Unreachable,
  });
}

impl ComponentModulePlan {
  pub(super) fn build_cabi_post_return_fn(&self, adapter: &CabiExportAdapter) -> Function {
    let free_idx = self.fn_cabi_free.expect("cabi_free");
    let res_ty = &adapter.result.0;
    let flat_res = cabi_flat_types(res_ty);
    if flat_res.len() > CABI_MAX_FLAT_RESULTS {
      // Param 0 is `retptr` pointing to `cabi_memory_layout(res_ty)`.
      let mut b = RawFnBuilder::new(1);
      if let Some(&drop_idx) = self.cabi_drop_fns.get(res_ty) {
        b.extend([Instruction::LocalGet(0), Instruction::Call(drop_idx)]);
      }
      let layout = cabi_memory_layout(res_ty);
      if layout.size > 0 {
        b.extend([
          Instruction::LocalGet(0),
          Instruction::I32Const(layout.size),
          Instruction::Call(free_idx),
        ]);
      }
      b.finish()
    } else {
      // Single flat result owning memory (never occurs for String/Buffer/List since they have 2 flat i32s,
      // kept here for completeness).
      RawFnBuilder::new(flat_res.len() as u32).finish()
    }
  }

  /// Store flat locals `flat_locals[0..]` (with types `src_types`) into memory `dst_addr + dst_off`
  /// according to `ty`'s Canonical ABI layout.
  fn emit_store_flat_to_mem(
    &self,
    b: &mut RawFnBuilder,
    ty: &CabiType,
    flat_locals: &[u32],
    src_types: &[ValType],
    dst_addr: u32,
    dst_off: i32,
  ) {
    let actual_types = cabi_flat_types(ty);
    match ty {
      CabiType::Unit => {}
      CabiType::Bool => {
        let v = b.i32();
        b.emit(Instruction::LocalGet(flat_locals[0]));
        emit_flat_convert(b, src_types[0], actual_types[0]);
        b.extend([
          Instruction::LocalTee(v),
          Instruction::I32Const(1),
          Instruction::I32GtU,
          Instruction::If(BlockType::Empty),
          Instruction::Unreachable,
          Instruction::End,
          Instruction::LocalGet(dst_addr),
          Instruction::LocalGet(v),
          Instruction::I32Store8(mem_u8(dst_off as u64)),
        ]);
      }
      CabiType::Char => {
        let cp = b.i32();
        b.emit(Instruction::LocalGet(flat_locals[0]));
        emit_flat_convert(b, src_types[0], actual_types[0]);
        b.extend([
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
          Instruction::LocalGet(dst_addr),
          Instruction::LocalGet(cp),
          Instruction::I32Store(mem_i32(dst_off as u64)),
        ]);
      }
      CabiType::Resource { .. } => {
        b.extend([Instruction::LocalGet(dst_addr), Instruction::LocalGet(flat_locals[0])]);
        emit_flat_convert(b, src_types[0], actual_types[0]);
        b.emit(Instruction::I32Store(mem_i32(dst_off as u64)));
      }
      CabiType::Number => {
        b.extend([Instruction::LocalGet(dst_addr), Instruction::LocalGet(flat_locals[0])]);
        emit_flat_convert(b, src_types[0], actual_types[0]);
        b.emit(Instruction::F64Store(mem_f64(dst_off as u64)));
      }
      CabiType::Numeric(kind) => {
        let tmp = b.local(actual_types[0]);
        b.emit(Instruction::LocalGet(flat_locals[0]));
        emit_flat_convert(b, src_types[0], actual_types[0]);
        b.emit(Instruction::LocalSet(tmp));
        match kind {
          CalcitNumericRefinement::Int8 | CalcitNumericRefinement::Int16 => {
            let (lo, hi) = if *kind == CalcitNumericRefinement::Int8 {
              (-128, 127)
            } else {
              (-32_768, 32_767)
            };
            b.extend([
              Instruction::LocalGet(tmp),
              Instruction::I32Const(lo),
              Instruction::I32LtS,
              Instruction::LocalGet(tmp),
              Instruction::I32Const(hi),
              Instruction::I32GtS,
              Instruction::I32Or,
              Instruction::If(BlockType::Empty),
              Instruction::Unreachable,
              Instruction::End,
            ]);
          }
          CalcitNumericRefinement::UInt8 | CalcitNumericRefinement::UInt16 => {
            let hi = if *kind == CalcitNumericRefinement::UInt8 { 255 } else { 65_535 };
            b.extend([
              Instruction::LocalGet(tmp),
              Instruction::I32Const(hi),
              Instruction::I32GtU,
              Instruction::If(BlockType::Empty),
              Instruction::Unreachable,
              Instruction::End,
            ]);
          }
          CalcitNumericRefinement::Int64 => {
            b.extend([
              Instruction::LocalGet(tmp),
              Instruction::I64Const(-9_007_199_254_740_991),
              Instruction::I64LtS,
              Instruction::LocalGet(tmp),
              Instruction::I64Const(9_007_199_254_740_991),
              Instruction::I64GtS,
              Instruction::I32Or,
              Instruction::If(BlockType::Empty),
              Instruction::Unreachable,
              Instruction::End,
            ]);
          }
          CalcitNumericRefinement::UInt64 => {
            b.extend([
              Instruction::LocalGet(tmp),
              Instruction::I64Const(9_007_199_254_740_991),
              Instruction::I64GtU,
              Instruction::If(BlockType::Empty),
              Instruction::Unreachable,
              Instruction::End,
            ]);
          }
          CalcitNumericRefinement::Float32 => {
            b.extend([
              Instruction::LocalGet(tmp),
              Instruction::LocalGet(tmp),
              Instruction::F32Ne,
              Instruction::If(BlockType::Empty),
              Instruction::Unreachable,
              Instruction::End,
            ]);
          }
          CalcitNumericRefinement::Char => {
            b.extend([
              Instruction::LocalGet(tmp),
              Instruction::I32Const(0x10_FFFF),
              Instruction::I32GtU,
              Instruction::LocalGet(tmp),
              Instruction::I32Const(-0x800),
              Instruction::I32And,
              Instruction::I32Const(0xD800),
              Instruction::I32Eq,
              Instruction::I32Or,
              Instruction::If(BlockType::Empty),
              Instruction::Unreachable,
              Instruction::End,
            ]);
          }
          CalcitNumericRefinement::Int32 | CalcitNumericRefinement::UInt32 | CalcitNumericRefinement::Float64 => {}
        }
        b.extend([Instruction::LocalGet(dst_addr), Instruction::LocalGet(tmp)]);
        b.emit(match kind {
          CalcitNumericRefinement::Int8 | CalcitNumericRefinement::UInt8 => Instruction::I32Store8(mem_u8(dst_off as u64)),
          CalcitNumericRefinement::Int16 | CalcitNumericRefinement::UInt16 => Instruction::I32Store16(mem_i16(dst_off as u64)),
          CalcitNumericRefinement::Int32 | CalcitNumericRefinement::UInt32 | CalcitNumericRefinement::Char => {
            Instruction::I32Store(mem_i32(dst_off as u64))
          }
          CalcitNumericRefinement::Int64 | CalcitNumericRefinement::UInt64 => Instruction::I64Store(mem_i64(dst_off as u64)),
          CalcitNumericRefinement::Float32 => Instruction::F32Store(mem_f32(dst_off as u64)),
          CalcitNumericRefinement::Float64 => Instruction::F64Store(mem_f64(dst_off as u64)),
        });
      }
      CabiType::String | CabiType::Buffer | CabiType::List(_) => {
        for k in 0..2 {
          b.extend([Instruction::LocalGet(dst_addr), Instruction::LocalGet(flat_locals[k])]);
          emit_flat_convert(b, src_types[k], actual_types[k]);
          b.emit(Instruction::I32Store(mem_i32((dst_off + (k as i32) * 4) as u64)));
        }
      }
      CabiType::Tuple(items) => {
        let (_, offsets) = cabi_fields_layout(items.iter());
        let mut cursor = 0usize;
        for (it, off) in items.iter().zip(offsets) {
          let n = cabi_flat_types(it).len();
          self.emit_store_flat_to_mem(
            b,
            it,
            &flat_locals[cursor..cursor + n],
            &src_types[cursor..cursor + n],
            dst_addr,
            dst_off + off,
          );
          cursor += n;
        }
      }
      CabiType::Struct { wit_fields, .. } => {
        let (_, offsets) = cabi_fields_layout(wit_fields.iter().map(|(_, t)| t));
        let mut cursor = 0usize;
        for ((_, ft), off) in wit_fields.iter().zip(offsets) {
          let n = cabi_flat_types(ft).len();
          self.emit_store_flat_to_mem(
            b,
            ft,
            &flat_locals[cursor..cursor + n],
            &src_types[cursor..cursor + n],
            dst_addr,
            dst_off + off,
          );
          cursor += n;
        }
      }
      CabiType::Option(inner) => {
        let cases = [vec![], vec![(**inner).clone()]];
        self.emit_store_flat_variant_to_mem(b, &cases, flat_locals, src_types, dst_addr, dst_off);
      }
      CabiType::Result(ok, err) => {
        let cases = [vec![(**ok).clone()], vec![(**err).clone()]];
        self.emit_store_flat_variant_to_mem(b, &cases, flat_locals, src_types, dst_addr, dst_off);
      }
      CabiType::Enum { wit_variants, .. } => {
        let cases: Vec<Vec<CabiType>> = wit_variants.iter().map(|(_, p)| p.clone()).collect();
        self.emit_store_flat_variant_to_mem(b, &cases, flat_locals, src_types, dst_addr, dst_off);
      }
    }
  }

  fn emit_store_flat_variant_to_mem(
    &self,
    b: &mut RawFnBuilder,
    cases: &[Vec<CabiType>],
    flat_locals: &[u32],
    src_types: &[ValType],
    dst_addr: u32,
    dst_off: i32,
  ) {
    let (_, payload_off, payloads_layout) = cabi_variant_cases_layout(cases);
    let disc_sz = cabi_enum_discrim_size(cases.len());
    let disc = b.i32();
    b.emit(Instruction::LocalGet(flat_locals[0]));
    emit_flat_convert(b, src_types[0], ValType::I32);
    b.emit(Instruction::LocalTee(disc));
    b.extend([
      Instruction::I32Const(cases.len() as i32),
      Instruction::I32GeU,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(dst_addr),
      Instruction::LocalGet(disc),
    ]);
    b.emit(match disc_sz {
      1 => Instruction::I32Store8(mem_u8(dst_off as u64)),
      2 => Instruction::I32Store16(mem_i16(dst_off as u64)),
      _ => Instruction::I32Store(mem_i32(dst_off as u64)),
    });
    for (c_idx, (case_fields, (_, offsets))) in cases.iter().zip(payloads_layout).enumerate() {
      if !case_fields.is_empty() {
        b.extend([
          Instruction::LocalGet(disc),
          Instruction::I32Const(c_idx as i32),
          Instruction::I32Eq,
          Instruction::If(BlockType::Empty),
        ]);
        let mut cursor = 1usize;
        for (ft, off) in case_fields.iter().zip(offsets) {
          let n = cabi_flat_types(ft).len();
          self.emit_store_flat_to_mem(
            b,
            ft,
            &flat_locals[cursor..cursor + n],
            &src_types[cursor..cursor + n],
            dst_addr,
            dst_off + payload_off + off,
          );
          cursor += n;
        }
        b.emit(Instruction::End);
      }
    }
  }

  /// Lift a Canonical ABI value from memory `src_addr + src_off` into a Perceus WASM local,
  /// freeing transferred CABI-owned buffers (`free_cabi == true`) via `$cabi_free`.
  #[allow(clippy::too_many_arguments)]
  fn emit_lift_cabi_from_mem(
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

  /// Lower a Perceus value `src_local` into memory `dst_addr + dst_off` using Canonical ABI layout,
  /// allocating owned CABI buffers via `cabi_realloc` (`own_cabi == true`).
  #[allow(clippy::too_many_arguments)]
  fn emit_lower_perceus_to_mem(
    &self,
    owner: &str,
    b: &mut RawFnBuilder,
    env: &CompileEnv<'_>,
    cabi_ty: &CabiType,
    perceus_ty: &CalcitTypeAnnotation,
    src_local: u32,
    dst_addr: u32,
    dst_off: i32,
    own_cabi: bool,
  ) -> Result<(), PerceusCodegenError> {
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    match cabi_ty {
      CabiType::Unit => {}
      CabiType::Bool => {
        b.extend([
          Instruction::LocalGet(dst_addr),
          Instruction::LocalGet(src_local),
          Instruction::I32Const(0),
          Instruction::I32Ne,
          Instruction::I32Store8(mem_u8(dst_off as u64)),
        ]);
      }
      CabiType::Char => {
        let vt = wasm_val_type(perceus_ty);
        let cp = b.i32();
        if vt == ValType::F64 {
          b.extend([
            Instruction::LocalGet(src_local),
            Instruction::LocalGet(src_local),
            Instruction::F64Floor,
            Instruction::F64Ne,
            Instruction::LocalGet(src_local),
            Instruction::F64Const(Ieee64::from(0.0)),
            Instruction::F64Lt,
            Instruction::I32Or,
            Instruction::LocalGet(src_local),
            Instruction::F64Const(Ieee64::from(0x10_FFFF as f64)),
            Instruction::F64Gt,
            Instruction::I32Or,
            Instruction::If(BlockType::Empty),
            Instruction::Unreachable,
            Instruction::End,
            Instruction::LocalGet(src_local),
            Instruction::I32TruncF64U,
            Instruction::LocalSet(cp),
          ]);
        } else {
          b.extend([
            Instruction::LocalGet(src_local),
            Instruction::LocalTee(cp),
            Instruction::I32Const(0x10_FFFF),
            Instruction::I32GtU,
            Instruction::If(BlockType::Empty),
            Instruction::Unreachable,
            Instruction::End,
          ]);
        }
        b.extend([
          Instruction::LocalGet(cp),
          Instruction::I32Const(-0x800),
          Instruction::I32And,
          Instruction::I32Const(0xD800),
          Instruction::I32Eq,
          Instruction::If(BlockType::Empty),
          Instruction::Unreachable,
          Instruction::End,
          Instruction::LocalGet(dst_addr),
          Instruction::LocalGet(cp),
          Instruction::I32Store(mem_i32(dst_off as u64)),
        ]);
      }
      CabiType::Number => {
        b.extend([
          Instruction::LocalGet(dst_addr),
          Instruction::LocalGet(src_local),
          Instruction::F64Store(mem_f64(dst_off as u64)),
        ]);
      }
      CabiType::Resource { owned, .. } => {
        let state = b.i32();
        b.extend([
          Instruction::LocalGet(src_local),
          Instruction::I32Load(mem_i32(12)),
          Instruction::LocalSet(state),
        ]);
        if *owned {
          b.extend([
            Instruction::LocalGet(state),
            Instruction::I32Const(1),
            Instruction::I32Ne,
            Instruction::If(BlockType::Empty),
            Instruction::Unreachable,
            Instruction::End,
            Instruction::LocalGet(src_local),
            Instruction::I32Const(0),
            Instruction::I32Store(mem_i32(12)),
          ]);
        } else {
          b.extend([
            Instruction::LocalGet(state),
            Instruction::I32Eqz,
            Instruction::If(BlockType::Empty),
            Instruction::Unreachable,
            Instruction::End,
          ]);
        }
        b.extend([
          Instruction::LocalGet(dst_addr),
          Instruction::LocalGet(src_local),
          Instruction::I32Load(mem_i32(8)),
          Instruction::I32Store(mem_i32(dst_off as u64)),
        ]);
      }
      CabiType::Numeric(kind) => match kind {
        CalcitNumericRefinement::Float64 => {
          b.extend([
            Instruction::LocalGet(dst_addr),
            Instruction::LocalGet(src_local),
            Instruction::F64Store(mem_f64(dst_off as u64)),
          ]);
        }
        CalcitNumericRefinement::Float32 => {
          b.extend([
            Instruction::LocalGet(src_local),
            Instruction::F32DemoteF64,
            Instruction::F64PromoteF32,
            Instruction::LocalGet(src_local),
            Instruction::F64Ne,
            Instruction::If(BlockType::Empty),
            Instruction::Unreachable,
            Instruction::End,
            Instruction::LocalGet(dst_addr),
            Instruction::LocalGet(src_local),
            Instruction::F32DemoteF64,
            Instruction::F32Store(mem_f32(dst_off as u64)),
          ]);
        }
        kind => {
          let (min_v, max_v) = match kind {
            CalcitNumericRefinement::Int8 => (-128.0, 127.0),
            CalcitNumericRefinement::UInt8 => (0.0, 255.0),
            CalcitNumericRefinement::Int16 => (-32_768.0, 32_767.0),
            CalcitNumericRefinement::UInt16 => (0.0, 65_535.0),
            CalcitNumericRefinement::Int32 => (i32::MIN as f64, i32::MAX as f64),
            CalcitNumericRefinement::UInt32 => (0.0, u32::MAX as f64),
            CalcitNumericRefinement::Char => (0.0, 0x10_FFFF as f64),
            CalcitNumericRefinement::Int64 => (-9_007_199_254_740_991.0, 9_007_199_254_740_991.0),
            CalcitNumericRefinement::UInt64 => (0.0, 9_007_199_254_740_991.0),
            _ => unreachable!(),
          };
          b.extend([
            Instruction::LocalGet(src_local),
            Instruction::F64Const(Ieee64::from(min_v)),
            Instruction::F64Lt,
            Instruction::LocalGet(src_local),
            Instruction::F64Const(Ieee64::from(max_v)),
            Instruction::F64Gt,
            Instruction::I32Or,
            Instruction::LocalGet(src_local),
            Instruction::F64Trunc,
            Instruction::LocalGet(src_local),
            Instruction::F64Ne,
            Instruction::I32Or,
            Instruction::If(BlockType::Empty),
            Instruction::Unreachable,
            Instruction::End,
            Instruction::LocalGet(dst_addr),
            Instruction::LocalGet(src_local),
          ]);
          match kind {
            CalcitNumericRefinement::Int8 => {
              b.extend([Instruction::I32TruncF64S, Instruction::I32Store8(mem_u8(dst_off as u64))]);
            }
            CalcitNumericRefinement::UInt8 => {
              b.extend([Instruction::I32TruncF64U, Instruction::I32Store8(mem_u8(dst_off as u64))]);
            }
            CalcitNumericRefinement::Int16 => {
              b.extend([Instruction::I32TruncF64S, Instruction::I32Store16(mem_i16(dst_off as u64))]);
            }
            CalcitNumericRefinement::UInt16 => {
              b.extend([Instruction::I32TruncF64U, Instruction::I32Store16(mem_i16(dst_off as u64))]);
            }
            CalcitNumericRefinement::Int32 => {
              b.extend([Instruction::I32TruncF64S, Instruction::I32Store(mem_i32(dst_off as u64))]);
            }
            CalcitNumericRefinement::UInt32 | CalcitNumericRefinement::Char => {
              b.extend([Instruction::I32TruncF64U, Instruction::I32Store(mem_i32(dst_off as u64))]);
            }
            CalcitNumericRefinement::Int64 => {
              b.extend([Instruction::I64TruncF64S, Instruction::I64Store(mem_i64(dst_off as u64))]);
            }
            CalcitNumericRefinement::UInt64 => {
              b.extend([Instruction::I64TruncF64U, Instruction::I64Store(mem_i64(dst_off as u64))]);
            }
            _ => unreachable!(),
          }
        }
      },
      CabiType::String | CabiType::Buffer => {
        let len = b.i32();
        b.extend([
          Instruction::LocalGet(src_local),
          Instruction::I32Load(mem_i32(8)),
          Instruction::LocalSet(len),
        ]);
        if own_cabi {
          let c_ptr = b.i32();
          b.extend([
            Instruction::LocalGet(len),
            Instruction::I32Eqz,
            Instruction::If(BlockType::Empty),
            Instruction::I32Const(1),
            Instruction::LocalSet(c_ptr),
            Instruction::Else,
            Instruction::I32Const(0),
            Instruction::I32Const(0),
            Instruction::I32Const(1),
            Instruction::LocalGet(len),
            Instruction::Call(realloc_idx),
            Instruction::LocalTee(c_ptr),
            Instruction::LocalGet(src_local),
            Instruction::I32Const(12),
            Instruction::I32Add,
            Instruction::LocalGet(len),
            Instruction::MemoryCopy { src_mem: 0, dst_mem: 0 },
            Instruction::End,
            Instruction::LocalGet(dst_addr),
            Instruction::LocalGet(c_ptr),
            Instruction::I32Store(mem_i32(dst_off as u64)),
            Instruction::LocalGet(dst_addr),
            Instruction::LocalGet(len),
            Instruction::I32Store(mem_i32((dst_off + 4) as u64)),
          ]);
        } else {
          // Zero-copy borrow directly into Perceus `DESC_STRING` / `DESC_BUFFER` payload at `+12`!
          b.extend([
            Instruction::LocalGet(dst_addr),
            Instruction::LocalGet(src_local),
            Instruction::I32Const(12),
            Instruction::I32Add,
            Instruction::I32Store(mem_i32(dst_off as u64)),
            Instruction::LocalGet(dst_addr),
            Instruction::LocalGet(len),
            Instruction::I32Store(mem_i32((dst_off + 4) as u64)),
          ]);
        }
      }
      CabiType::List(elem_cabi) => {
        let elem_ty = extract_list_elem_type(perceus_ty)
          .ok_or_else(|| PerceusCodegenError::new(owner, "expected List<T> in Canonical ABI lower"))?;
        let elem_clean = unwrap_schema_alias(elem_ty.as_ref()).unwrap_or(elem_ty);
        let elem_vt = wasm_val_type(elem_clean.as_ref());
        let stride = 8i32;
        let elem_layout = cabi_memory_layout(elem_cabi);

        let len = b.i32();
        let c_ptr = b.i32();
        let idx = b.i32();
        let elem_val = b.local(elem_vt);
        let elem_dst = b.i32();

        b.extend([
          Instruction::LocalGet(src_local),
          Instruction::I32Load(mem_i32(8)),
          Instruction::LocalTee(len),
          Instruction::I32Const(elem_layout.size),
          Instruction::I32Mul,
          Instruction::I32Eqz,
          Instruction::If(BlockType::Empty),
          Instruction::I32Const(elem_layout.alignment),
          Instruction::LocalSet(c_ptr),
          Instruction::Else,
          Instruction::I32Const(0),
          Instruction::I32Const(0),
          Instruction::I32Const(elem_layout.alignment),
          Instruction::LocalGet(len),
          Instruction::I32Const(elem_layout.size),
          Instruction::I32Mul,
          Instruction::Call(realloc_idx),
          Instruction::LocalSet(c_ptr),
          Instruction::End,
          Instruction::I32Const(0),
          Instruction::LocalSet(idx),
          Instruction::Block(BlockType::Empty),
          Instruction::Loop(BlockType::Empty),
          Instruction::LocalGet(idx),
          Instruction::LocalGet(len),
          Instruction::I32GeU,
          Instruction::BrIf(1),
          Instruction::LocalGet(src_local),
          Instruction::LocalGet(idx),
          Instruction::I32Const(stride),
          Instruction::I32Mul,
          Instruction::I32Add,
        ]);
        b.emit(if elem_vt == ValType::F64 {
          Instruction::F64Load(mem_f64(16))
        } else {
          Instruction::I32Load(mem_i32(16))
        });
        b.extend([
          Instruction::LocalSet(elem_val),
          Instruction::LocalGet(c_ptr),
          Instruction::LocalGet(idx),
          Instruction::I32Const(elem_layout.size),
          Instruction::I32Mul,
          Instruction::I32Add,
          Instruction::LocalSet(elem_dst),
        ]);
        self.emit_lower_perceus_to_mem(owner, b, env, elem_cabi, elem_clean.as_ref(), elem_val, elem_dst, 0, true)?;
        b.extend([
          Instruction::LocalGet(idx),
          Instruction::I32Const(1),
          Instruction::I32Add,
          Instruction::LocalSet(idx),
          Instruction::Br(0),
          Instruction::End,
          Instruction::End,
          Instruction::LocalGet(dst_addr),
          Instruction::LocalGet(c_ptr),
          Instruction::I32Store(mem_i32(dst_off as u64)),
          Instruction::LocalGet(dst_addr),
          Instruction::LocalGet(len),
          Instruction::I32Store(mem_i32((dst_off + 4) as u64)),
        ]);
      }
      CabiType::Tuple(wit_items) => {
        let p_clean = unwrap_schema_alias(perceus_ty);
        let p_target = p_clean.as_deref().unwrap_or(perceus_ty);
        let CalcitTypeAnnotation::Tuple(slots) = p_target else {
          return Err(PerceusCodegenError::new(
            owner,
            "expected Tuple Perceus type in Canonical ABI lower",
          ));
        };
        let (_, offsets) = cabi_fields_layout(wit_items.iter());
        for (i, ((item_cabi, off), slot_ty)) in wit_items.iter().zip(offsets).zip(slots.iter()).enumerate() {
          let f_off = 16 + (i as u64) * 8;
          let fvt = wasm_val_type(slot_ty.as_ref());
          let fv = b.local(fvt);
          b.emit(Instruction::LocalGet(src_local));
          b.emit(if fvt == ValType::F64 {
            Instruction::F64Load(mem_f64(f_off))
          } else {
            Instruction::I32Load(mem_i32(f_off))
          });
          b.emit(Instruction::LocalSet(fv));
          self.emit_lower_perceus_to_mem(owner, b, env, item_cabi, slot_ty.as_ref(), fv, dst_addr, dst_off + off, own_cabi)?;
        }
      }
      CabiType::Struct { wit_fields, .. } => {
        let p_clean = unwrap_schema_alias(perceus_ty);
        let p_target = p_clean.as_deref().unwrap_or(perceus_ty);
        let s_layout = env
          .registry
          .lookup_struct_spec(None, p_target, None)
          .ok_or_else(|| PerceusCodegenError::new(owner, "missing StructLayout in Canonical ABI lower"))?;
        let (_, field_tys) = subst_struct_fields(env.registry, None, p_target)
          .ok_or_else(|| PerceusCodegenError::new(owner, "missing StructTemplate in Canonical ABI lower"))?;
        let (_, offsets) = cabi_fields_layout(wit_fields.iter().map(|(_, t)| t));
        for ((f_tag, f_cabi), off) in wit_fields.iter().zip(offsets) {
          let f_idx = s_layout
            .fields
            .iter()
            .position(|f| f.tag == *f_tag)
            .ok_or_else(|| PerceusCodegenError::new(owner, "missing struct field in Canonical ABI lower"))?;
          let sf = &s_layout.fields[f_idx];
          let (_, f_ty) = field_tys
            .iter()
            .find(|(t, _)| t == f_tag)
            .ok_or_else(|| PerceusCodegenError::new(owner, "missing struct field type in Canonical ABI lower"))?;
          let f_off = 8 + (f_idx as u64) * 8;
          let fv = b.local(sf.val_type);
          b.emit(Instruction::LocalGet(src_local));
          b.emit(if sf.val_type == ValType::F64 {
            Instruction::F64Load(mem_f64(f_off))
          } else {
            Instruction::I32Load(mem_i32(f_off))
          });
          b.emit(Instruction::LocalSet(fv));
          self.emit_lower_perceus_to_mem(owner, b, env, f_cabi, f_ty.as_ref(), fv, dst_addr, dst_off + off, own_cabi)?;
        }
      }
      CabiType::Option(inner_cabi) => {
        let p_clean = unwrap_schema_alias(perceus_ty);
        let p_target = p_clean.as_deref().unwrap_or(perceus_ty);
        let e_layout = env
          .registry
          .lookup_enum_spec(None, p_target, None)
          .ok_or_else(|| PerceusCodegenError::new(owner, "missing Option EnumLayout in Canonical ABI lower"))?;
        let (_, var_tys) = subst_enum_variants(env.registry, None, p_target)
          .ok_or_else(|| PerceusCodegenError::new(owner, "missing Option EnumTemplate in Canonical ABI lower"))?;
        let some_idx = e_layout.resolve_variant_index(&EdnTag::new("some"), None).unwrap_or(0);
        let inner_ty = var_tys[some_idx].1[0].clone();
        let some_off = 16u64;
        let some_vt = wasm_val_type(inner_ty.as_ref());
        let cases = [vec![], vec![(**inner_cabi).clone()]];
        let (_, payload_off, _) = cabi_variant_cases_layout(&cases);
        let pv = b.local(some_vt);
        b.extend([
          Instruction::LocalGet(src_local),
          Instruction::I32Load(mem_i32(8)),
          Instruction::I32Const(some_idx as i32),
          Instruction::I32Eq,
          Instruction::If(BlockType::Empty),
          Instruction::LocalGet(dst_addr),
          Instruction::I32Const(1),
          Instruction::I32Store8(mem_u8(dst_off as u64)),
          Instruction::LocalGet(src_local),
        ]);
        b.emit(if some_vt == ValType::F64 {
          Instruction::F64Load(mem_f64(some_off))
        } else {
          Instruction::I32Load(mem_i32(some_off))
        });
        b.emit(Instruction::LocalSet(pv));
        self.emit_lower_perceus_to_mem(
          owner,
          b,
          env,
          inner_cabi,
          inner_ty.as_ref(),
          pv,
          dst_addr,
          dst_off + payload_off,
          own_cabi,
        )?;
        b.extend([
          Instruction::Else,
          Instruction::LocalGet(dst_addr),
          Instruction::I32Const(0),
          Instruction::I32Store8(mem_u8(dst_off as u64)),
          Instruction::End,
        ]);
      }
      CabiType::Result(ok_cabi, err_cabi) => {
        let p_clean = unwrap_schema_alias(perceus_ty);
        let p_target = p_clean.as_deref().unwrap_or(perceus_ty);
        let e_layout = env
          .registry
          .lookup_enum_spec(None, p_target, None)
          .ok_or_else(|| PerceusCodegenError::new(owner, "missing Result EnumLayout in Canonical ABI lower"))?;
        let (_, var_tys) = subst_enum_variants(env.registry, None, p_target)
          .ok_or_else(|| PerceusCodegenError::new(owner, "missing Result EnumTemplate in Canonical ABI lower"))?;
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
        let ok_v = b.local(ok_vt);
        let err_v = b.local(err_vt);
        b.extend([
          Instruction::LocalGet(src_local),
          Instruction::I32Load(mem_i32(8)),
          Instruction::I32Const(ok_idx as i32),
          Instruction::I32Eq,
          Instruction::If(BlockType::Empty),
          Instruction::LocalGet(dst_addr),
          Instruction::I32Const(0),
          Instruction::I32Store8(mem_u8(dst_off as u64)),
          Instruction::LocalGet(src_local),
        ]);
        b.emit(if ok_vt == ValType::F64 {
          Instruction::F64Load(mem_f64(ok_off))
        } else {
          Instruction::I32Load(mem_i32(ok_off))
        });
        b.emit(Instruction::LocalSet(ok_v));
        self.emit_lower_perceus_to_mem(
          owner,
          b,
          env,
          ok_cabi,
          ok_ty.as_ref(),
          ok_v,
          dst_addr,
          dst_off + payload_off,
          own_cabi,
        )?;
        b.extend([
          Instruction::Else,
          Instruction::LocalGet(dst_addr),
          Instruction::I32Const(1),
          Instruction::I32Store8(mem_u8(dst_off as u64)),
          Instruction::LocalGet(src_local),
        ]);
        b.emit(if err_vt == ValType::F64 {
          Instruction::F64Load(mem_f64(err_off))
        } else {
          Instruction::I32Load(mem_i32(err_off))
        });
        b.emit(Instruction::LocalSet(err_v));
        self.emit_lower_perceus_to_mem(
          owner,
          b,
          env,
          err_cabi,
          err_ty.as_ref(),
          err_v,
          dst_addr,
          dst_off + payload_off,
          own_cabi,
        )?;
        b.emit(Instruction::End);
      }
      CabiType::Enum { wit_variants, .. } => {
        let p_clean = unwrap_schema_alias(perceus_ty);
        let p_target = p_clean.as_deref().unwrap_or(perceus_ty);
        let e_layout = env
          .registry
          .lookup_enum_spec(None, p_target, None)
          .ok_or_else(|| PerceusCodegenError::new(owner, "missing EnumLayout in Canonical ABI lower"))?;
        let (_, var_tys) = subst_enum_variants(env.registry, None, p_target)
          .ok_or_else(|| PerceusCodegenError::new(owner, "missing EnumTemplate in Canonical ABI lower"))?;
        let cases: Vec<Vec<CabiType>> = wit_variants.iter().map(|(_, p)| p.clone()).collect();
        let (_, payload_off, payloads_layout) = cabi_variant_cases_layout(&cases);
        let disc_sz = cabi_enum_discrim_size(wit_variants.len());
        let p_tag = b.i32();
        b.extend([
          Instruction::LocalGet(src_local),
          Instruction::I32Load(mem_i32(8)),
          Instruction::LocalSet(p_tag),
        ]);
        for (wit_idx, ((v_tag, v_cabi_payloads), (_, p_offsets))) in wit_variants.iter().zip(payloads_layout).enumerate() {
          let p_idx = e_layout
            .resolve_variant_index(v_tag, None)
            .ok_or_else(|| PerceusCodegenError::new(owner, "missing enum variant in Canonical ABI lower"))?;
          let p_types = &var_tys[p_idx].1;
          b.extend([
            Instruction::LocalGet(p_tag),
            Instruction::I32Const(p_idx as i32),
            Instruction::I32Eq,
            Instruction::If(BlockType::Empty),
            Instruction::LocalGet(dst_addr),
            Instruction::I32Const(wit_idx as i32),
          ]);
          b.emit(match disc_sz {
            1 => Instruction::I32Store8(mem_u8(dst_off as u64)),
            2 => Instruction::I32Store16(mem_i16(dst_off as u64)),
            _ => Instruction::I32Store(mem_i32(dst_off as u64)),
          });
          for (j, ((pc, off), pt)) in v_cabi_payloads.iter().zip(p_offsets).zip(p_types).enumerate() {
            let poff = 16 + (j as u64) * 8;
            let pvt = wasm_val_type(pt.as_ref());
            let fv = b.local(pvt);
            b.emit(Instruction::LocalGet(src_local));
            b.emit(if pvt == ValType::F64 {
              Instruction::F64Load(mem_f64(poff))
            } else {
              Instruction::I32Load(mem_i32(poff))
            });
            b.emit(Instruction::LocalSet(fv));
            self.emit_lower_perceus_to_mem(owner, b, env, pc, pt.as_ref(), fv, dst_addr, dst_off + payload_off + off, own_cabi)?;
          }
          b.emit(Instruction::End);
        }
      }
    }
    Ok(())
  }

  /// Load flat Canonical ABI values from memory `src_addr + src_off` onto the WASM stack.
  fn emit_load_mem_to_flat_stack(
    &self,
    b: &mut RawFnBuilder,
    ty: &CabiType,
    target_flat_types: &[ValType],
    src_addr: u32,
    src_off: i32,
  ) {
    let actual_types = cabi_flat_types(ty);
    match ty {
      CabiType::Unit => {}
      CabiType::Bool => {
        b.extend([Instruction::LocalGet(src_addr), Instruction::I32Load8U(mem_u8(src_off as u64))]);
        emit_flat_convert(b, actual_types[0], target_flat_types[0]);
      }
      CabiType::Char | CabiType::Resource { .. } => {
        b.extend([Instruction::LocalGet(src_addr), Instruction::I32Load(mem_i32(src_off as u64))]);
        emit_flat_convert(b, actual_types[0], target_flat_types[0]);
      }
      CabiType::Number => {
        b.extend([Instruction::LocalGet(src_addr), Instruction::F64Load(mem_f64(src_off as u64))]);
        emit_flat_convert(b, actual_types[0], target_flat_types[0]);
      }
      CabiType::Numeric(kind) => {
        b.emit(Instruction::LocalGet(src_addr));
        b.emit(match kind {
          CalcitNumericRefinement::Int8 => Instruction::I32Load8S(mem_u8(src_off as u64)),
          CalcitNumericRefinement::UInt8 => Instruction::I32Load8U(mem_u8(src_off as u64)),
          CalcitNumericRefinement::Int16 => Instruction::I32Load16S(mem_i16(src_off as u64)),
          CalcitNumericRefinement::UInt16 => Instruction::I32Load16U(mem_i16(src_off as u64)),
          CalcitNumericRefinement::Int32 | CalcitNumericRefinement::UInt32 | CalcitNumericRefinement::Char => {
            Instruction::I32Load(mem_i32(src_off as u64))
          }
          CalcitNumericRefinement::Int64 | CalcitNumericRefinement::UInt64 => Instruction::I64Load(mem_i64(src_off as u64)),
          CalcitNumericRefinement::Float32 => Instruction::F32Load(mem_f32(src_off as u64)),
          CalcitNumericRefinement::Float64 => Instruction::F64Load(mem_f64(src_off as u64)),
        });
        emit_flat_convert(b, actual_types[0], target_flat_types[0]);
      }
      CabiType::String | CabiType::Buffer | CabiType::List(_) => {
        for k in 0..2 {
          b.extend([
            Instruction::LocalGet(src_addr),
            Instruction::I32Load(mem_i32((src_off + (k as i32) * 4) as u64)),
          ]);
          emit_flat_convert(b, actual_types[k], target_flat_types[k]);
        }
      }
      CabiType::Tuple(items) => {
        let (_, offsets) = cabi_fields_layout(items.iter());
        let mut cursor = 0usize;
        for (it, off) in items.iter().zip(offsets) {
          let n = cabi_flat_types(it).len();
          self.emit_load_mem_to_flat_stack(b, it, &target_flat_types[cursor..cursor + n], src_addr, src_off + off);
          cursor += n;
        }
      }
      CabiType::Struct { wit_fields, .. } => {
        let (_, offsets) = cabi_fields_layout(wit_fields.iter().map(|(_, t)| t));
        let mut cursor = 0usize;
        for ((_, ft), off) in wit_fields.iter().zip(offsets) {
          let n = cabi_flat_types(ft).len();
          self.emit_load_mem_to_flat_stack(b, ft, &target_flat_types[cursor..cursor + n], src_addr, src_off + off);
          cursor += n;
        }
      }
      CabiType::Option(inner) => {
        let cases = [vec![], vec![(**inner).clone()]];
        self.emit_load_variant_mem_to_flat_stack(b, &cases, target_flat_types, src_addr, src_off);
      }
      CabiType::Result(ok, err) => {
        let cases = [vec![(**ok).clone()], vec![(**err).clone()]];
        self.emit_load_variant_mem_to_flat_stack(b, &cases, target_flat_types, src_addr, src_off);
      }
      CabiType::Enum { wit_variants, .. } => {
        let cases: Vec<Vec<CabiType>> = wit_variants.iter().map(|(_, p)| p.clone()).collect();
        self.emit_load_variant_mem_to_flat_stack(b, &cases, target_flat_types, src_addr, src_off);
      }
    }
  }

  fn emit_load_variant_mem_to_flat_stack(
    &self,
    b: &mut RawFnBuilder,
    cases: &[Vec<CabiType>],
    target_flat_types: &[ValType],
    src_addr: u32,
    src_off: i32,
  ) {
    let (_, payload_off, payloads_layout) = cabi_variant_cases_layout(cases);
    let disc_sz = cabi_enum_discrim_size(cases.len());
    let mut out_locals = Vec::with_capacity(target_flat_types.len());
    for &vt in target_flat_types {
      let loc = b.local(vt);
      emit_flat_zero(b, vt);
      b.emit(Instruction::LocalSet(loc));
      out_locals.push(loc);
    }
    let disc = b.i32();
    b.emit(Instruction::LocalGet(src_addr));
    b.emit(match disc_sz {
      1 => Instruction::I32Load8U(mem_u8(src_off as u64)),
      2 => Instruction::I32Load16U(mem_i16(src_off as u64)),
      _ => Instruction::I32Load(mem_i32(src_off as u64)),
    });
    b.emit(Instruction::LocalTee(disc));
    emit_flat_convert(b, ValType::I32, target_flat_types[0]);
    b.emit(Instruction::LocalSet(out_locals[0]));

    for (c_idx, (case_fields, (_, offsets))) in cases.iter().zip(payloads_layout).enumerate() {
      if !case_fields.is_empty() {
        b.extend([
          Instruction::LocalGet(disc),
          Instruction::I32Const(c_idx as i32),
          Instruction::I32Eq,
          Instruction::If(BlockType::Empty),
        ]);
        let mut cursor = 1usize;
        for (ft, off) in case_fields.iter().zip(offsets) {
          let n = cabi_flat_types(ft).len();
          self.emit_load_mem_to_flat_stack(b, ft, &target_flat_types[cursor..cursor + n], src_addr, src_off + payload_off + off);
          for k in (0..n).rev() {
            b.emit(Instruction::LocalSet(out_locals[cursor + k]));
          }
          cursor += n;
        }
        b.emit(Instruction::End);
      }
    }
    for loc in out_locals {
      b.emit(Instruction::LocalGet(loc));
    }
  }

  pub(super) fn build_cabi_export_adapter_fn(
    &self,
    adapter: &CabiExportAdapter,
    env: &CompileEnv<'_>,
    _type_sec: &mut TypeSection,
    _sig_cache: &mut HashMap<(Vec<ValType>, Vec<ValType>), u32>,
  ) -> Result<Function, PerceusCodegenError> {
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");
    let user_info = &env.user_fns[&(adapter.target_ns.clone(), adapter.target_def.clone())];
    let (wasm_params, _) = cabi_export_wasm_sig(adapter);
    let mut b = RawFnBuilder::new(wasm_params.len() as u32);
    if let Some(init_idx) = env.init_globals_func_idx {
      b.emit(Instruction::Call(init_idx));
    }

    // 1. Lift parameters into Perceus locals.
    let all_flat_params: Vec<ValType> = adapter.params.iter().flat_map(|(t, _)| cabi_flat_types(t)).collect();
    let mut perceus_args = Vec::with_capacity(adapter.params.len());
    if all_flat_params.len() > CABI_MAX_FLAT_PARAMS {
      // Param 0 is an indirect pointer to the tuple of parameters in linear memory (host-allocated via `cabi_realloc`).
      let param_types_only: Vec<CabiType> = adapter.params.iter().map(|(t, _)| t.clone()).collect();
      let (params_layout, offsets) = cabi_fields_layout(param_types_only.iter());
      if params_layout.alignment > 1 {
        b.extend([
          Instruction::LocalGet(0),
          Instruction::I32Const(params_layout.alignment - 1),
          Instruction::I32And,
          Instruction::If(BlockType::Empty),
          Instruction::Unreachable,
          Instruction::End,
        ]);
      }
      b.extend([
        Instruction::LocalGet(0),
        Instruction::I64ExtendI32U,
        Instruction::I64Const(i64::from(params_layout.size)),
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
      for ((p_cabi, p_ty), off) in adapter.params.iter().zip(offsets) {
        let lv = self.emit_lift_cabi_from_mem(&adapter.owner, &mut b, env, p_cabi, p_ty.as_ref(), 0, off, true)?;
        perceus_args.push(lv);
      }
      if params_layout.size > 0 {
        b.extend([
          Instruction::LocalGet(0),
          Instruction::I32Const(params_layout.size),
          Instruction::Call(free_idx),
        ]);
      }
    } else {
      let mut flat_cursor = 0u32;
      for (p_cabi, p_ty) in &adapter.params {
        let p_flat = cabi_flat_types(p_cabi);
        let p_layout = cabi_memory_layout(p_cabi);
        if p_layout.size == 0 {
          let zero_loc = b.i32();
          b.extend([Instruction::I32Const(0), Instruction::LocalSet(zero_loc)]);
          perceus_args.push(zero_loc);
        } else {
          let scratch = b.i32();
          b.extend([
            Instruction::I32Const(0),
            Instruction::I32Const(0),
            Instruction::I32Const(p_layout.alignment),
            Instruction::I32Const(p_layout.size),
            Instruction::Call(realloc_idx),
            Instruction::LocalSet(scratch),
          ]);
          let flat_locs: Vec<u32> = (flat_cursor..flat_cursor + (p_flat.len() as u32)).collect();
          self.emit_store_flat_to_mem(&mut b, p_cabi, &flat_locs, &p_flat, scratch, 0);
          let lv = self.emit_lift_cabi_from_mem(&adapter.owner, &mut b, env, p_cabi, p_ty.as_ref(), scratch, 0, true)?;
          b.extend([
            Instruction::LocalGet(scratch),
            Instruction::I32Const(p_layout.size),
            Instruction::Call(free_idx),
          ]);
          perceus_args.push(lv);
        }
        flat_cursor += p_flat.len() as u32;
      }
    }

    // 2. Call user Perceus function (consumes owned heap `perceus_args`, borrows `@borrow` params).
    for &arg_loc in &perceus_args {
      b.emit(Instruction::LocalGet(arg_loc));
    }
    b.emit(Instruction::Call(user_info.func_idx));
    let ret_loc = b.local(user_info.ret_type);
    b.emit(Instruction::LocalSet(ret_loc));
    for (i, &arg_loc) in perceus_args.iter().enumerate() {
      if user_info.borrowed_heap_params.get(i).copied().unwrap_or(false) {
        b.extend([Instruction::LocalGet(arg_loc), Instruction::Call(env.import_offset + FN_RC_DROP)]);
      }
    }

    // 3. Lower Perceus return value to Canonical ABI and `$rc_drop` the Perceus return value.
    let (res_cabi, res_ty) = &adapter.result;
    let res_is_heap = classify_ownership(res_ty.as_ref()).is_heap_managed() && user_info.ret_type == ValType::I32;
    let flat_res = cabi_flat_types(res_cabi);
    let res_layout = cabi_memory_layout(res_cabi);

    if adapter.is_async {
      let task_ret_idx = adapter.task_return_import_idx.expect("async export task_return");
      if flat_res.is_empty() {
        if res_is_heap {
          b.extend([Instruction::LocalGet(ret_loc), Instruction::Call(env.import_offset + FN_RC_DROP)]);
        }
        b.emit(Instruction::Call(task_ret_idx));
      } else {
        let scratch = b.i32();
        b.extend([
          Instruction::I32Const(0),
          Instruction::I32Const(0),
          Instruction::I32Const(res_layout.alignment),
          Instruction::I32Const(res_layout.size),
          Instruction::Call(realloc_idx),
          Instruction::LocalSet(scratch),
        ]);
        self.emit_lower_perceus_to_mem(&adapter.owner, &mut b, env, res_cabi, res_ty.as_ref(), ret_loc, scratch, 0, true)?;
        if res_is_heap {
          b.extend([Instruction::LocalGet(ret_loc), Instruction::Call(env.import_offset + FN_RC_DROP)]);
        }
        if flat_res.len() <= CABI_MAX_FLAT_PARAMS {
          self.emit_load_mem_to_flat_stack(&mut b, res_cabi, &flat_res, scratch, 0);
        } else {
          b.emit(Instruction::LocalGet(scratch));
        }
        b.emit(Instruction::Call(task_ret_idx));
        if let Some(&drop_fn) = self.cabi_drop_fns.get(res_cabi) {
          b.extend([Instruction::LocalGet(scratch), Instruction::Call(drop_fn)]);
        }
        if res_layout.size > 0 {
          b.extend([
            Instruction::LocalGet(scratch),
            Instruction::I32Const(res_layout.size),
            Instruction::Call(free_idx),
          ]);
        }
      }
    } else if flat_res.is_empty() {
      if res_is_heap {
        b.extend([Instruction::LocalGet(ret_loc), Instruction::Call(env.import_offset + FN_RC_DROP)]);
      }
    } else if flat_res.len() <= CABI_MAX_FLAT_RESULTS {
      let scratch = b.i32();
      b.extend([
        Instruction::I32Const(0),
        Instruction::I32Const(0),
        Instruction::I32Const(res_layout.alignment),
        Instruction::I32Const(res_layout.size),
        Instruction::Call(realloc_idx),
        Instruction::LocalSet(scratch),
      ]);
      self.emit_lower_perceus_to_mem(&adapter.owner, &mut b, env, res_cabi, res_ty.as_ref(), ret_loc, scratch, 0, true)?;
      if res_is_heap {
        b.extend([Instruction::LocalGet(ret_loc), Instruction::Call(env.import_offset + FN_RC_DROP)]);
      }
      self.emit_load_mem_to_flat_stack(&mut b, res_cabi, &flat_res, scratch, 0);
      b.extend([
        Instruction::LocalGet(scratch),
        Instruction::I32Const(res_layout.size),
        Instruction::Call(free_idx),
      ]);
    } else {
      // Indirect `retptr` returned to host, reclaimed when host invokes `cabi_post_<symbol>(retptr)`.
      let retptr = b.i32();
      b.extend([
        Instruction::I32Const(0),
        Instruction::I32Const(0),
        Instruction::I32Const(res_layout.alignment),
        Instruction::I32Const(res_layout.size),
        Instruction::Call(realloc_idx),
        Instruction::LocalSet(retptr),
      ]);
      self.emit_lower_perceus_to_mem(&adapter.owner, &mut b, env, res_cabi, res_ty.as_ref(), ret_loc, retptr, 0, true)?;
      if res_is_heap {
        b.extend([Instruction::LocalGet(ret_loc), Instruction::Call(env.import_offset + FN_RC_DROP)]);
      }
      b.emit(Instruction::LocalGet(retptr));
    }

    Ok(b.finish())
  }

  /// Build `[step, entry, callback]` stackless Canonical ABI functions for a scoped
  /// async `ReadableByteStream` Component export (`[async-lift]` + `[callback][async-lift]`).
  pub(super) fn build_cabi_stream_export_fns(&self, adapter: &CabiExportAdapter, env: &CompileEnv<'_>) -> [Function; 3] {
    const STREAM_STATE_HANDLE: u64 = 0;
    const STREAM_STATE_WAITABLE_SET: u64 = 4;
    const STREAM_STATE_CHUNK_PTR: u64 = 8;
    const STREAM_STATE_TOTAL: u64 = 12;
    const STREAM_STATE_CANCEL_REQUESTED: u64 = 16;
    const STREAM_STATE_SIZE: i32 = 20;

    let sc = adapter.stream_consumer.as_ref().expect("stream consumer");
    let handler_idx = env.user_fns[&(sc.handler_ns.clone(), sc.handler_def.clone())].func_idx;
    let task_ret_idx = adapter.task_return_import_idx.expect("stream task_return");
    let ws_new = self.imp("$root", "[waitable-set-new]");
    let w_join = self.imp("$root", "[waitable-join]");
    let ws_drop = self.imp("$root", "[waitable-set-drop]");
    let ctx_get = self.imp("$root", "[context-get-0]");
    let ctx_set = self.imp("$root", "[context-set-0]");
    let task_cancel = self.imp("[export]$root", "[task-cancel]");
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");
    let buf_copy_idx = self.fn_buf_from_cabi.expect("buf_from_cabi");

    let emit_cleanup = |b: &mut RawFnBuilder, state_loc: u32| {
      b.extend([
        Instruction::LocalGet(state_loc),
        Instruction::I32Load(mem_i32(STREAM_STATE_HANDLE)),
        Instruction::I32Const(0),
        Instruction::Call(w_join),
        Instruction::LocalGet(state_loc),
        Instruction::I32Load(mem_i32(STREAM_STATE_HANDLE)),
        Instruction::Call(sc.stream_drop_readable_idx),
        Instruction::LocalGet(state_loc),
        Instruction::I32Load(mem_i32(STREAM_STATE_WAITABLE_SET)),
        Instruction::Call(ws_drop),
        Instruction::I32Const(0),
        Instruction::Call(ctx_set),
        Instruction::LocalGet(state_loc),
        Instruction::I32Load(mem_i32(STREAM_STATE_CHUNK_PTR)),
        Instruction::I32Const(sc.max_chunk_bytes as i32),
        Instruction::Call(free_idx),
        Instruction::LocalGet(state_loc),
        Instruction::I32Const(STREAM_STATE_SIZE),
        Instruction::Call(free_idx),
      ]);
    };

    let emit_task_ret = |b: &mut RawFnBuilder, disc: i32, err_var: i32| {
      b.extend([
        Instruction::I32Const(disc),
        Instruction::I32Const(err_var),
        Instruction::Call(task_ret_idx),
        Instruction::I32Const(0),
        Instruction::Return,
      ]);
    };

    // 1. `step(state: i32, return_code: i32) -> i32`
    let mut sb = RawFnBuilder::new(2);
    let kind = sb.i32();
    let count = sb.i32();
    let total = sb.i32();
    let continue_reading = sb.i32();
    let read_len = sb.i32();
    sb.extend([
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(1),
      Instruction::I32Const(-1),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(0),
      Instruction::I32Load(mem_i32(STREAM_STATE_WAITABLE_SET)),
      Instruction::I32Const(4),
      Instruction::I32Shl,
      Instruction::I32Const(2),
      Instruction::I32Or,
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(1),
      Instruction::I32Const(0x0f),
      Instruction::I32And,
      Instruction::LocalTee(kind),
      Instruction::I32Const(1),
      Instruction::I32GtU,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(1),
      Instruction::I32Const(4),
      Instruction::I32ShrU,
      Instruction::LocalSet(count),
      Instruction::I32Const(1),
      Instruction::LocalSet(continue_reading),
      Instruction::LocalGet(0),
      Instruction::I32Load(mem_i32(STREAM_STATE_TOTAL)),
      Instruction::LocalSet(total),
      Instruction::LocalGet(count),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
    ]);
    emit_cleanup(&mut sb, 0);
    emit_task_ret(&mut sb, 0, 0);
    sb.extend([
      Instruction::Else,
      Instruction::LocalGet(total),
      Instruction::LocalGet(count),
      Instruction::I32Add,
      Instruction::LocalTee(total),
      Instruction::I32Const(sc.max_total_bytes as i32),
      Instruction::I32GtU,
      Instruction::If(BlockType::Empty),
    ]);
    emit_cleanup(&mut sb, 0);
    emit_task_ret(&mut sb, 1, sc.total_limit_variant as i32);
    sb.extend([
      Instruction::End,
      Instruction::LocalGet(0),
      Instruction::LocalGet(total),
      Instruction::I32Store(mem_i32(STREAM_STATE_TOTAL)),
      Instruction::LocalGet(0),
      Instruction::I32Load(mem_i32(STREAM_STATE_CHUNK_PTR)),
      Instruction::LocalGet(count),
      Instruction::Call(buf_copy_idx),
      Instruction::Call(handler_idx),
      Instruction::LocalTee(continue_reading),
      Instruction::I32Const(1),
      Instruction::I32GtU,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(kind),
      Instruction::I32Const(1),
      Instruction::I32Eq,
      Instruction::LocalGet(continue_reading),
      Instruction::I32Eqz,
      Instruction::I32Or,
      Instruction::If(BlockType::Empty),
    ]);
    emit_cleanup(&mut sb, 0);
    emit_task_ret(&mut sb, 0, 0);
    sb.extend([
      Instruction::End,
      Instruction::I32Const(sc.max_total_bytes as i32),
      Instruction::LocalGet(total),
      Instruction::I32Sub,
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::I32Const(sc.max_chunk_bytes as i32),
      Instruction::I32LtU,
      Instruction::If(BlockType::Result(ValType::I32)),
      Instruction::I32Const(sc.max_total_bytes as i32),
      Instruction::LocalGet(total),
      Instruction::I32Sub,
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::Else,
      Instruction::I32Const(sc.max_chunk_bytes as i32),
      Instruction::End,
      Instruction::LocalSet(read_len),
      Instruction::LocalGet(0),
      Instruction::I32Load(mem_i32(STREAM_STATE_HANDLE)),
      Instruction::LocalGet(0),
      Instruction::I32Load(mem_i32(STREAM_STATE_CHUNK_PTR)),
      Instruction::LocalGet(read_len),
      Instruction::Call(sc.stream_read_idx),
      Instruction::LocalSet(1),
      Instruction::Br(0),
      Instruction::End,
      Instruction::Unreachable,
    ]);

    // 2. `entry(handle: i32) -> i32`
    let mut eb = RawFnBuilder::new(1);
    let state = eb.i32();
    let ws = eb.i32();
    let chunk_ptr = eb.i32();
    if let Some(init_idx) = env.init_globals_func_idx {
      eb.emit(Instruction::Call(init_idx));
    }
    eb.extend([
      Instruction::Call(ws_new),
      Instruction::LocalSet(ws),
      Instruction::LocalGet(0),
      Instruction::LocalGet(ws),
      Instruction::Call(w_join),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(1),
      Instruction::I32Const(sc.max_chunk_bytes as i32),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(chunk_ptr),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(4),
      Instruction::I32Const(STREAM_STATE_SIZE),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(state),
      Instruction::LocalGet(state),
      Instruction::LocalGet(0),
      Instruction::I32Store(mem_i32(STREAM_STATE_HANDLE)),
      Instruction::LocalGet(state),
      Instruction::LocalGet(ws),
      Instruction::I32Store(mem_i32(STREAM_STATE_WAITABLE_SET)),
      Instruction::LocalGet(state),
      Instruction::LocalGet(chunk_ptr),
      Instruction::I32Store(mem_i32(STREAM_STATE_CHUNK_PTR)),
      Instruction::LocalGet(state),
      Instruction::I32Const(0),
      Instruction::I32Store(mem_i32(STREAM_STATE_TOTAL)),
      Instruction::LocalGet(state),
      Instruction::I32Const(0),
      Instruction::I32Store(mem_i32(STREAM_STATE_CANCEL_REQUESTED)),
      Instruction::LocalGet(state),
      Instruction::Call(ctx_set),
      Instruction::LocalGet(state),
      Instruction::LocalGet(0),
      Instruction::LocalGet(chunk_ptr),
      Instruction::I32Const(sc.max_chunk_bytes as i32),
      Instruction::Call(sc.stream_read_idx),
      Instruction::Call(sc.step_func_idx),
    ]);

    // 3. `callback(event_code: i32, p1: i32, p2: i32) -> i32`
    let mut cb = RawFnBuilder::new(3);
    let cb_state = cb.i32();
    let cancel_status = cb.i32();
    cb.extend([
      Instruction::Call(ctx_get),
      Instruction::LocalTee(cb_state),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(cb_state),
      Instruction::I32Load(mem_i32(STREAM_STATE_CANCEL_REQUESTED)),
      Instruction::If(BlockType::Empty),
    ]);
    emit_cleanup(&mut cb, cb_state);
    cb.extend([
      Instruction::Call(task_cancel),
      Instruction::I32Const(0),
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(0),
      Instruction::I32Const(6),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(cb_state),
      Instruction::I32Const(1),
      Instruction::I32Store(mem_i32(STREAM_STATE_CANCEL_REQUESTED)),
      Instruction::LocalGet(cb_state),
      Instruction::I32Load(mem_i32(STREAM_STATE_HANDLE)),
      Instruction::Call(sc.stream_cancel_read_idx),
      Instruction::LocalTee(cancel_status),
      Instruction::I32Const(-1),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(cb_state),
      Instruction::I32Load(mem_i32(STREAM_STATE_WAITABLE_SET)),
      Instruction::I32Const(4),
      Instruction::I32Shl,
      Instruction::I32Const(2),
      Instruction::I32Or,
      Instruction::Return,
      Instruction::End,
    ]);
    emit_cleanup(&mut cb, cb_state);
    cb.extend([
      Instruction::Call(task_cancel),
      Instruction::I32Const(0),
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(0),
      Instruction::I32Const(2),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(1),
      Instruction::LocalGet(cb_state),
      Instruction::I32Load(mem_i32(STREAM_STATE_HANDLE)),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(cb_state),
      Instruction::LocalGet(2),
      Instruction::Call(sc.step_func_idx),
    ]);

    [sb.finish(), eb.finish(), cb.finish()]
  }

  /// Build the Perceus-callable wrapper function for `defwasm-import`:
  /// lowers Perceus arguments (zero-copy `(ptr + 12, len)` for flat borrowed `String`/`Buffer`!),
  /// calls the Canonical ABI host import, `$rc_drop`s Perceus heap params, frees temporary scratch,
  /// and lifts the host return value into a Perceus value.
  pub(crate) fn build_wasm_import_wrapper_fn(
    &self,
    owner: &str,
    perceus_fn: &PerceusFn,
    env: &CompileEnv<'_>,
    _type_sec: &mut TypeSection,
    _sig_cache: &mut HashMap<(Vec<ValType>, Vec<ValType>), u32>,
  ) -> Result<Function, PerceusCodegenError> {
    let Some(adapter) = self.import_adapters.get(owner) else {
      // Unreferenced `defwasm-import` was validated and pruned from host imports; emit unreachable stub.
      let mut b = RawFnBuilder::new(perceus_fn.params.len() as u32);
      b.emit(Instruction::Unreachable);
      return Ok(b.finish());
    };
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");

    let mut b = RawFnBuilder::new(perceus_fn.params.len() as u32);
    let all_flat_params: Vec<ValType> = adapter.params.iter().flat_map(|(t, _)| cabi_flat_types(t)).collect();
    let flat_results = cabi_flat_types(&adapter.result.0);
    let res_layout = cabi_memory_layout(&adapter.result.0);

    let mut temp_scratches: Vec<(u32, i32, Option<u32>)> = Vec::new();
    let mut call_arg_locals: Vec<u32> = Vec::new();

    let max_flat_params = if adapter.is_async { 4 } else { CABI_MAX_FLAT_PARAMS };
    if all_flat_params.len() > max_flat_params {
      let param_cabi_only: Vec<CabiType> = adapter.params.iter().map(|(t, _)| t.clone()).collect();
      let (p_layout, offsets) = cabi_fields_layout(param_cabi_only.iter());
      let arg_ptr = b.i32();
      b.extend([
        Instruction::I32Const(0),
        Instruction::I32Const(0),
        Instruction::I32Const(p_layout.alignment),
        Instruction::I32Const(p_layout.size),
        Instruction::Call(realloc_idx),
        Instruction::LocalSet(arg_ptr),
      ]);
      for (i, ((p_cabi, p_ty), off)) in adapter.params.iter().zip(offsets).enumerate() {
        let own_inner = !matches!(p_cabi, CabiType::String | CabiType::Buffer);
        self.emit_lower_perceus_to_mem(owner, &mut b, env, p_cabi, p_ty.as_ref(), i as u32, arg_ptr, off, own_inner)?;
        if own_inner && let Some(&drop_fn) = self.cabi_drop_fns.get(p_cabi) {
          let field_addr = b.i32();
          b.extend([
            Instruction::LocalGet(arg_ptr),
            Instruction::I32Const(off),
            Instruction::I32Add,
            Instruction::LocalSet(field_addr),
          ]);
          temp_scratches.push((field_addr, 0, Some(drop_fn)));
        }
      }
      temp_scratches.push((arg_ptr, p_layout.size, None));
      call_arg_locals.push(arg_ptr);
    } else {
      for (i, (p_cabi, p_ty)) in adapter.params.iter().enumerate() {
        let param_loc = i as u32;
        match p_cabi {
          CabiType::Unit => {}
          CabiType::String | CabiType::Buffer => {
            // Zero-copy `(param_loc + 12, byte_len)` directly from Perceus object!
            let p_ptr = b.i32();
            let p_len = b.i32();
            b.extend([
              Instruction::LocalGet(param_loc),
              Instruction::I32Const(12),
              Instruction::I32Add,
              Instruction::LocalSet(p_ptr),
              Instruction::LocalGet(param_loc),
              Instruction::I32Load(mem_i32(8)),
              Instruction::LocalSet(p_len),
            ]);
            call_arg_locals.push(p_ptr);
            call_arg_locals.push(p_len);
          }
          _ => {
            let p_flat = cabi_flat_types(p_cabi);
            let p_layout = cabi_memory_layout(p_cabi);
            let scratch = b.i32();
            b.extend([
              Instruction::I32Const(0),
              Instruction::I32Const(0),
              Instruction::I32Const(p_layout.alignment),
              Instruction::I32Const(p_layout.size),
              Instruction::Call(realloc_idx),
              Instruction::LocalSet(scratch),
            ]);
            self.emit_lower_perceus_to_mem(owner, &mut b, env, p_cabi, p_ty.as_ref(), param_loc, scratch, 0, true)?;
            self.emit_load_mem_to_flat_stack(&mut b, p_cabi, &p_flat, scratch, 0);
            let mut flocs = Vec::with_capacity(p_flat.len());
            for &vt in &p_flat {
              flocs.push(b.local(vt));
            }
            for &fl in flocs.iter().rev() {
              b.emit(Instruction::LocalSet(fl));
            }
            call_arg_locals.extend(flocs);
            let drop_opt = self.cabi_drop_fns.get(p_cabi).copied();
            temp_scratches.push((scratch, p_layout.size, drop_opt));
          }
        }
      }
    }

    let retptr_opt = if adapter.is_async {
      if matches!(adapter.result.0, CabiType::Unit) {
        None
      } else {
        let rp = b.i32();
        b.extend([
          Instruction::I32Const(0),
          Instruction::I32Const(0),
          Instruction::I32Const(res_layout.alignment),
          Instruction::I32Const(res_layout.size),
          Instruction::Call(realloc_idx),
          Instruction::LocalSet(rp),
        ]);
        call_arg_locals.push(rp);
        Some(rp)
      }
    } else if flat_results.len() > CABI_MAX_FLAT_RESULTS {
      let rp = b.i32();
      b.extend([
        Instruction::I32Const(0),
        Instruction::I32Const(0),
        Instruction::I32Const(res_layout.alignment),
        Instruction::I32Const(res_layout.size),
        Instruction::Call(realloc_idx),
        Instruction::LocalSet(rp),
      ]);
      call_arg_locals.push(rp);
      Some(rp)
    } else {
      None
    };

    for loc in call_arg_locals {
      b.emit(Instruction::LocalGet(loc));
    }
    b.emit(Instruction::Call(adapter.host_import_idx));

    let flat_ret_loc = if adapter.is_async {
      let status = b.i32();
      let status_kind = b.i32();
      let subtask = b.i32();
      let ws = b.i32();
      let event_ptr = b.i32();
      let subtask_state = b.i32();
      let ws_new = self.imp("$root", "[waitable-set-new]");
      let ws_wait = self.imp("$root", "[waitable-set-wait]");
      let ws_drop = self.imp("$root", "[waitable-set-drop]");
      let w_join = self.imp("$root", "[waitable-join]");
      let sub_drop = self.imp("$root", "[subtask-drop]");
      b.extend([
        Instruction::LocalTee(status),
        Instruction::I32Const(0x0f),
        Instruction::I32And,
        Instruction::LocalSet(status_kind),
        Instruction::LocalGet(status_kind),
        Instruction::I32Const(2),
        Instruction::I32Eq,
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(status),
        Instruction::I32Const(2),
        Instruction::I32Ne,
        Instruction::If(BlockType::Empty),
        Instruction::Unreachable,
        Instruction::End,
        Instruction::Else,
        Instruction::LocalGet(status_kind),
        Instruction::I32Const(1),
        Instruction::I32GtU,
        Instruction::If(BlockType::Empty),
        Instruction::Unreachable,
        Instruction::End,
        Instruction::LocalGet(status),
        Instruction::I32Const(4),
        Instruction::I32ShrU,
        Instruction::LocalTee(subtask),
        Instruction::I32Eqz,
        Instruction::If(BlockType::Empty),
        Instruction::Unreachable,
        Instruction::End,
        Instruction::Call(ws_new),
        Instruction::LocalSet(ws),
        Instruction::LocalGet(subtask),
        Instruction::LocalGet(ws),
        Instruction::Call(w_join),
        Instruction::I32Const(0),
        Instruction::I32Const(0),
        Instruction::I32Const(4),
        Instruction::I32Const(8),
        Instruction::Call(realloc_idx),
        Instruction::LocalSet(event_ptr),
        Instruction::Block(BlockType::Empty),
        Instruction::Loop(BlockType::Empty),
        Instruction::LocalGet(ws),
        Instruction::LocalGet(event_ptr),
        Instruction::Call(ws_wait),
        Instruction::I32Const(1),
        Instruction::I32Ne,
        Instruction::If(BlockType::Empty),
        Instruction::Unreachable,
        Instruction::End,
        Instruction::LocalGet(event_ptr),
        Instruction::I32Load(mem_i32(0)),
        Instruction::LocalGet(subtask),
        Instruction::I32Ne,
        Instruction::If(BlockType::Empty),
        Instruction::Unreachable,
        Instruction::End,
        Instruction::LocalGet(event_ptr),
        Instruction::I32Load(mem_i32(4)),
        Instruction::LocalTee(subtask_state),
        Instruction::I32Const(2),
        Instruction::I32Eq,
        Instruction::BrIf(1),
        Instruction::LocalGet(subtask_state),
        Instruction::I32Const(1),
        Instruction::I32GtU,
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(subtask),
        Instruction::I32Const(0),
        Instruction::Call(w_join),
        Instruction::LocalGet(subtask),
        Instruction::Call(sub_drop),
        Instruction::LocalGet(ws),
        Instruction::Call(ws_drop),
        Instruction::Unreachable,
        Instruction::End,
        Instruction::Br(0),
        Instruction::End,
        Instruction::End,
        Instruction::LocalGet(event_ptr),
        Instruction::I32Const(8),
        Instruction::Call(free_idx),
        Instruction::LocalGet(subtask),
        Instruction::I32Const(0),
        Instruction::Call(w_join),
        Instruction::LocalGet(subtask),
        Instruction::Call(sub_drop),
        Instruction::LocalGet(ws),
        Instruction::Call(ws_drop),
        Instruction::End,
      ]);
      None
    } else if flat_results.len() == 1 {
      let rl = b.local(flat_results[0]);
      b.emit(Instruction::LocalSet(rl));
      Some(rl)
    } else {
      None
    };

    // Reclaim temporary lowered CABI buffers and `$rc_drop` Perceus heap parameter locals.
    for (addr_loc, sz, drop_opt) in temp_scratches {
      if let Some(d_idx) = drop_opt {
        b.extend([Instruction::LocalGet(addr_loc), Instruction::Call(d_idx)]);
      }
      if sz > 0 {
        b.extend([
          Instruction::LocalGet(addr_loc),
          Instruction::I32Const(sz),
          Instruction::Call(free_idx),
        ]);
      }
    }
    for (i, p) in perceus_fn.params.iter().enumerate() {
      if classify_ownership(p.ty.as_ref()).is_heap_managed() && wasm_val_type(p.ty.as_ref()) == ValType::I32 {
        b.extend([Instruction::LocalGet(i as u32), Instruction::Call(env.import_offset + FN_RC_DROP)]);
      }
    }

    // Lift host return value into Perceus representation.
    let (res_cabi, res_ty) = &adapter.result;
    if flat_results.is_empty() {
      b.emit(Instruction::I32Const(0));
    } else if let Some(rl) = flat_ret_loc {
      let scratch = b.i32();
      b.extend([
        Instruction::I32Const(0),
        Instruction::I32Const(0),
        Instruction::I32Const(res_layout.alignment),
        Instruction::I32Const(res_layout.size),
        Instruction::Call(realloc_idx),
        Instruction::LocalSet(scratch),
      ]);
      self.emit_store_flat_to_mem(&mut b, res_cabi, &[rl], &flat_results, scratch, 0);
      let lifted = self.emit_lift_cabi_from_mem(owner, &mut b, env, res_cabi, res_ty.as_ref(), scratch, 0, true)?;
      b.extend([
        Instruction::LocalGet(scratch),
        Instruction::I32Const(res_layout.size),
        Instruction::Call(free_idx),
        Instruction::LocalGet(lifted),
      ]);
    } else {
      let rp = retptr_opt.expect("retptr");
      let lifted = self.emit_lift_cabi_from_mem(owner, &mut b, env, res_cabi, res_ty.as_ref(), rp, 0, true)?;
      b.extend([
        Instruction::LocalGet(rp),
        Instruction::I32Const(res_layout.size),
        Instruction::Call(free_idx),
        Instruction::LocalGet(lifted),
      ]);
    }

    Ok(b.finish())
  }
}
