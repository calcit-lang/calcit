//! Perceus-callable wrapper functions for `defwasm-import` Canonical ABI imports.

use std::collections::HashMap;

use calcit_core::perceus_rc::PerceusFn;
use wasm_encoder::{BlockType, Function, Instruction, TypeSection, ValType};

use crate::perceus_codegen::{CompileEnv, FN_RC_DROP, PerceusCodegenError, classify_ownership, mem_i32, wasm_val_type};

use super::super::cabi_types::{CabiType, cabi_fields_layout, cabi_flat_types, cabi_memory_layout};
use super::super::{CABI_MAX_FLAT_PARAMS, CABI_MAX_FLAT_RESULTS, ComponentModulePlan, RawFnBuilder};

impl ComponentModulePlan {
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
