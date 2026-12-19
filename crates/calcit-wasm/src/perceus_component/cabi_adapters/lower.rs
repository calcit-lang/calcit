//! Lowering Perceus heap/scalar values into Canonical ABI linear-memory layouts.

use calcit_core::calcit::{CalcitNumericRefinement, CalcitTypeAnnotation};
use cirru_edn::EdnTag;
use wasm_encoder::{BlockType, Ieee64, Instruction, ValType};

use crate::perceus_codegen::{
  CompileEnv, PerceusCodegenError, extract_list_elem_type, mem_f64, mem_i32, mem_u8, unwrap_schema_alias, wasm_val_type,
};

use super::super::cabi_types::{
  CabiType, cabi_enum_discrim_size, cabi_fields_layout, cabi_memory_layout, cabi_variant_cases_layout, subst_enum_variants,
  subst_struct_fields,
};
use super::super::{ComponentModulePlan, RawFnBuilder, mem_f32, mem_i16, mem_i64};

impl ComponentModulePlan {
  /// Lower a Perceus value `src_local` into memory `dst_addr + dst_off` using Canonical ABI layout,
  /// allocating owned CABI buffers via `cabi_realloc` (`own_cabi == true`).
  #[allow(clippy::too_many_arguments)]
  pub(super) fn emit_lower_perceus_to_mem(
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
}
