//! Flat-value stack <-> Canonical ABI linear-memory transfer helpers.

use calcit_core::calcit::CalcitNumericRefinement;
use wasm_encoder::{BlockType, Ieee32, Ieee64, Instruction, ValType};

use crate::perceus_codegen::{mem_f64, mem_i32, mem_u8};

use super::super::cabi_types::{CabiType, cabi_enum_discrim_size, cabi_fields_layout, cabi_flat_types, cabi_variant_cases_layout};
use super::super::{ComponentModulePlan, RawFnBuilder, mem_f32, mem_i16, mem_i64};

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
  /// Store flat locals `flat_locals[0..]` (with types `src_types`) into memory `dst_addr + dst_off`
  /// according to `ty`'s Canonical ABI layout.
  pub(super) fn emit_store_flat_to_mem(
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

  /// Load flat Canonical ABI values from memory `src_addr + src_off` onto the WASM stack.
  pub(super) fn emit_load_mem_to_flat_stack(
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
}
