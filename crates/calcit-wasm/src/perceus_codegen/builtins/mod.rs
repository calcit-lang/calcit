//! Builtin proc, method, and core-intrinsic call dispatchers for [`FnCodegen`].

use super::*;

mod apply_proc;
mod call_method;
mod call_proc;
mod core_call;
mod proc_helpers;

impl<'a> FnCodegen<'a> {
  pub(crate) fn expect_arity(&self, op: &str, args: &[PerceusExpr], expected: usize) -> Result<(), PerceusCodegenError> {
    if args.len() != expected {
      return Err(PerceusCodegenError::new(
        self.owner,
        format!("`{op}` expects {expected} arguments, got {}", args.len()),
      ));
    }
    Ok(())
  }

  /// Emits `$rc_drop(local)`.
  pub(super) fn emit_rc_drop_local(&mut self, local: u32) {
    self.emit(Instruction::LocalGet(local));
    self.emit(Instruction::Call(FN_RC_DROP));
  }

  /// Allocates a heap `String` from an interned rodata byte slice and stores it into a fresh `i32` local.
  pub(super) fn emit_str_from_rodata_local(&mut self, bytes: &[u8]) -> u32 {
    let (addr, len) = self.registry.lookup_string(bytes);
    let tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(addr));
    self.emit(Instruction::I32Const(len));
    self.emit(Instruction::Call(FN_STR_FROM_RODATA));
    self.emit(Instruction::LocalSet(tmp));
    tmp
  }

  /// Evaluates `arg` and discards its value, calling `$rc_drop` when heap-managed.
  pub(super) fn emit_drop_expr_value(&mut self, arg: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    let eff = self.effective_type(arg);
    self.emit_expr(arg)?;
    if effective_ownership(arg.ownership, eff.as_ref()).is_heap_managed() && wasm_val_type(eff.as_ref()) == ValType::I32 {
      self.emit(Instruction::Call(FN_RC_DROP));
    } else {
      self.emit(Instruction::Drop);
    }
    Ok(())
  }

  /// Emits a single-payload enum variant allocation (`[rc=1, kind_and_size, tag, payload]`) and leaves its pointer on stack.
  pub(super) fn emit_alloc_single_payload_enum(
    &mut self,
    layout: &EnumLayout,
    variant_idx: usize,
    payload_local: u32,
    payload_vt: ValType,
  ) {
    let ptr = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(layout.total_bytes));
    self.emit(Instruction::Call(FN_ALLOC));
    self.emit(Instruction::LocalTee(ptr));
    self.emit(Instruction::I32Const(layout.kind_and_size));
    self.emit(Instruction::I32Store(mem_i32(4)));
    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Const(variant_idx as i32));
    self.emit(Instruction::I32Store(mem_i32(8)));
    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::LocalGet(payload_local));
    match payload_vt {
      ValType::F64 => self.emit(Instruction::F64Store(mem_f64(EnumLayout::payload_offset(0)))),
      _ => self.emit(Instruction::I32Store(mem_i32(EnumLayout::payload_offset(0)))),
    }
    self.emit(Instruction::LocalGet(ptr));
  }

  /// Emits `value >= min && value <= max && trunc(value) == value` (`i32` boolean on stack).
  pub(super) fn emit_f64_int_range_check(&mut self, value_local: u32, min: f64, max: f64) {
    self.emit(Instruction::LocalGet(value_local));
    self.emit(Instruction::F64Const(Ieee64::from(min)));
    self.emit(Instruction::F64Ge);
    self.emit(Instruction::LocalGet(value_local));
    self.emit(Instruction::F64Const(Ieee64::from(max)));
    self.emit(Instruction::F64Le);
    self.emit(Instruction::I32And);
    self.emit(Instruction::LocalGet(value_local));
    self.emit(Instruction::F64Trunc);
    self.emit(Instruction::LocalGet(value_local));
    self.emit(Instruction::F64Eq);
    self.emit(Instruction::I32And);
  }

  pub(super) fn emit_wasi_stdio_line(&mut self, name: &str, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
    if self.wasi && self.boundary == crate::WasmBoundary::Component {
      return crate::perceus_component::emit_component_stdio_line(self, name, args);
    }
    let fd = if name == "eprintln" { 2 } else { 1 };
    let mut evaluated = Vec::with_capacity(args.len());
    for arg in args {
      let eff = self.effective_type(arg);
      let v_ty = wasm_val_type(eff.as_ref());
      self.emit_expr(arg)?;
      let tmp = self.alloc_local(v_ty);
      self.emit(Instruction::LocalSet(tmp));
      evaluated.push((tmp, eff));
    }
    if !self.wasi {
      let log_idx = self
        .io_log_line_idx
        .ok_or_else(|| PerceusCodegenError::new(self.owner, "missing `io.log_line` host import index"))?;
      let line_local = if evaluated.is_empty() {
        self.emit_str_from_rodata_local(b"")
      } else {
        let mut acc: Option<u32> = None;
        for (tmp, eff) in evaluated {
          let part = self.emit_local_to_str(tmp, eff.as_ref(), true, true)?;
          acc = Some(if let Some(prev) = acc {
            let sp = self.emit_str_from_rodata_local(b" ");

            let with_sp = self.alloc_local(ValType::I32);
            self.emit(Instruction::LocalGet(prev));
            self.emit(Instruction::LocalGet(sp));
            self.emit(Instruction::Call(FN_STR_CONCAT));
            self.emit(Instruction::LocalSet(with_sp));

            let joined = self.alloc_local(ValType::I32);
            self.emit(Instruction::LocalGet(with_sp));
            self.emit(Instruction::LocalGet(part));
            self.emit(Instruction::Call(FN_STR_CONCAT));
            self.emit(Instruction::LocalSet(joined));
            joined
          } else {
            part
          });
        }
        acc.expect("non-empty evaluated")
      };
      self.emit(Instruction::I32Const(fd));
      self.emit(Instruction::LocalGet(line_local));
      // Use Direct Call to imported `io.log_line` (`log_idx < import_offset` — emit raw Instruction into self.instrs!).
      self.instrs.push(Instruction::Call(log_idx));
      self.emit(Instruction::Drop);
      self.emit_rc_drop_local(line_local);
      self.emit(Instruction::I32Const(0));
      return Ok(());
    }
    let (sp_addr, sp_len) = self.registry.lookup_string(b" ");
    for (idx, (tmp, eff)) in evaluated.into_iter().enumerate() {
      if idx > 0 {
        self.emit(Instruction::I32Const(fd));
        self.emit(Instruction::I32Const(sp_addr));
        self.emit(Instruction::I32Const(sp_len));
        self.emit(Instruction::Call(FN_WASI_WRITE_ALL));
      }
      let str_local = self.emit_local_to_str(tmp, eff.as_ref(), true, true)?;
      self.emit(Instruction::I32Const(fd));
      self.emit(Instruction::LocalGet(str_local));
      self.emit(Instruction::I32Const(12));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(str_local));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::Call(FN_WASI_WRITE_ALL));
      self.emit_rc_drop_local(str_local);
    }
    let (nl_addr, nl_len) = self.registry.lookup_string(b"\n");
    self.emit(Instruction::I32Const(fd));
    self.emit(Instruction::I32Const(nl_addr));
    self.emit(Instruction::I32Const(nl_len));
    self.emit(Instruction::Call(FN_WASI_WRITE_ALL));
    self.emit(Instruction::I32Const(0));
    Ok(())
  }
}
