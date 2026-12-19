//! Canonical ABI export adapters and `cabi_post_*` cleanup functions.

use std::collections::HashMap;

use wasm_encoder::{BlockType, Function, Instruction, TypeSection, ValType};

use crate::perceus_codegen::{CompileEnv, FN_RC_DROP, PerceusCodegenError, classify_ownership};

use super::super::cabi_types::{CabiExportAdapter, CabiType, cabi_fields_layout, cabi_flat_types, cabi_memory_layout};
use super::super::plan::cabi_export_wasm_sig;
use super::super::{CABI_MAX_FLAT_PARAMS, CABI_MAX_FLAT_RESULTS, ComponentModulePlan, RawFnBuilder};

impl ComponentModulePlan {
  pub(in crate::perceus_component) fn build_cabi_post_return_fn(&self, adapter: &CabiExportAdapter) -> Function {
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

  pub(in crate::perceus_component) fn build_cabi_export_adapter_fn(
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
}
