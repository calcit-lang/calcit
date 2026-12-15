//! Expression-level dispatch hooks called from `perceus_codegen`.

use std::sync::Arc;

use calcit_core::calcit::{CalcitProc, CalcitTypeAnnotation};
use calcit_core::perceus_rc::{PerceusDefKind, PerceusExpr, PerceusExprKind, PerceusFn, PerceusProgram};
use cirru_edn::EdnTag;
use wasm_encoder::{BlockType, Ieee64, Instruction, ValType};

use crate::perceus_codegen::{
  DESC_BUFFER, EnumLayout, FN_ALLOC, FN_FREE, FN_RC_DROP, FN_RC_DUP, PerceusCodegenError, PerceusWasmCtx, PerceusWasmOptions,
  effective_ownership, extract_list_elem_type, mem_f64, mem_i32, mem_u8, unwrap_schema_alias, wasm_val_type,
};
use crate::{WasiWorld, WasmBoundary};

use super::cabi_types::{CabiStreamConsumer, CabiType};
use super::plan::{is_fs_path_type, is_nominal_core_type};
use super::{ComponentModulePlan, mem_i16, mem_i64};

// ---------------------------------------------------------------------------
// Expression-Level Dispatch Hooks Called from `perceus_codegen.rs`
// ---------------------------------------------------------------------------

pub(crate) fn emit_component_raise_spread_stderr(
  ctx: &mut PerceusWasmCtx<'_>,
  fixed_args: &[PerceusExpr],
  tail_list: &PerceusExpr,
) -> Result<(), PerceusCodegenError> {
  let mut evaluated = Vec::with_capacity(fixed_args.len());
  for arg in fixed_args {
    let eff = ctx.effective_type(arg);
    let v_ty = wasm_val_type(eff.as_ref());
    let is_heap = effective_ownership(arg.ownership, eff.as_ref()).is_heap_managed() && v_ty == ValType::I32;
    ctx.emit_expr(arg)?;
    let tmp = ctx.alloc_local(v_ty);
    ctx.emit(Instruction::LocalSet(tmp));
    evaluated.push((tmp, eff, is_heap));
  }
  let list_eff = ctx.effective_type(tail_list);
  let elem_ty = extract_list_elem_type(list_eff.as_ref()).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Dynamic));
  let elem_vt = wasm_val_type(elem_ty.as_ref());
  ctx.emit_expr(tail_list)?;
  let list_ptr = ctx.alloc_local(ValType::I32);
  ctx.emit(Instruction::LocalSet(list_ptr));

  if let Some(write_fn) = ctx.component.fn_cli_write_stderr {
    let (prefix_addr, prefix_len) = ctx.registry.lookup_string(b"Calcit raise");
    ctx.emit(Instruction::I32Const(prefix_addr));
    ctx.emit(Instruction::I32Const(prefix_len));
    ctx.emit_raw(Instruction::Call(write_fn));
    let (sp_addr, sp_len) = ctx.registry.lookup_string(b" ");
    let (val_addr, val_len) = ctx.registry.lookup_string(b"<value>");
    for (tmp, eff, is_heap) in evaluated {
      ctx.emit(Instruction::I32Const(sp_addr));
      ctx.emit(Instruction::I32Const(sp_len));
      ctx.emit_raw(Instruction::Call(write_fn));
      let mut norm = unwrap_schema_alias(eff.as_ref()).unwrap_or_else(|| eff.clone());
      if let CalcitTypeAnnotation::TypeSlot(slot) = norm.as_ref()
        && let Some(resolved) = calcit_core::calcit::resolve_type_slot(slot.as_ref())
      {
        norm = unwrap_schema_alias(resolved.as_ref()).unwrap_or(resolved);
      }
      let is_scalar = matches!(
        norm.as_ref(),
        CalcitTypeAnnotation::String
          | CalcitTypeAnnotation::Number
          | CalcitTypeAnnotation::Numeric(_)
          | CalcitTypeAnnotation::Bool
          | CalcitTypeAnnotation::Tag
          | CalcitTypeAnnotation::Nil
          | CalcitTypeAnnotation::Unit
      );
      if is_scalar {
        let str_local = ctx.emit_local_to_str(tmp, norm.as_ref(), true, true)?;
        ctx.emit(Instruction::LocalGet(str_local));
        ctx.emit(Instruction::I32Const(12));
        ctx.emit(Instruction::I32Add);
        ctx.emit(Instruction::LocalGet(str_local));
        ctx.emit(Instruction::I32Load(mem_i32(8)));
        ctx.emit_raw(Instruction::Call(write_fn));
        ctx.emit(Instruction::LocalGet(str_local));
        ctx.emit(Instruction::Call(FN_RC_DROP));
      } else {
        ctx.emit(Instruction::I32Const(val_addr));
        ctx.emit(Instruction::I32Const(val_len));
        ctx.emit_raw(Instruction::Call(write_fn));
        if is_heap {
          ctx.emit(Instruction::LocalGet(tmp));
          ctx.emit(Instruction::Call(FN_RC_DROP));
        }
      }
    }
    let len_loc = ctx.alloc_local(ValType::I32);
    let idx_loc = ctx.alloc_local(ValType::I32);
    let elem_loc = ctx.alloc_local(elem_vt);
    ctx.emit(Instruction::LocalGet(list_ptr));
    ctx.emit(Instruction::I32Load(mem_i32(8)));
    ctx.emit(Instruction::LocalSet(len_loc));
    ctx.emit(Instruction::I32Const(0));
    ctx.emit(Instruction::LocalSet(idx_loc));
    ctx.emit(Instruction::Block(BlockType::Empty));
    ctx.block_depth += 1;
    ctx.emit(Instruction::Loop(BlockType::Empty));
    ctx.block_depth += 1;
    ctx.emit(Instruction::LocalGet(idx_loc));
    ctx.emit(Instruction::LocalGet(len_loc));
    ctx.emit(Instruction::I32GeU);
    ctx.emit(Instruction::BrIf(1));
    ctx.emit(Instruction::I32Const(sp_addr));
    ctx.emit(Instruction::I32Const(sp_len));
    ctx.emit_raw(Instruction::Call(write_fn));
    ctx.emit(Instruction::LocalGet(list_ptr));
    ctx.emit(Instruction::LocalGet(idx_loc));
    ctx.emit(Instruction::I32Const(3));
    ctx.emit(Instruction::I32Shl);
    ctx.emit(Instruction::I32Add);
    match elem_vt {
      ValType::F64 => ctx.emit(Instruction::F64Load(mem_f64(16))),
      _ => ctx.emit(Instruction::I32Load(mem_i32(16))),
    }
    ctx.emit(Instruction::LocalSet(elem_loc));
    let mut norm = unwrap_schema_alias(elem_ty.as_ref()).unwrap_or_else(|| elem_ty.clone());
    if let CalcitTypeAnnotation::TypeSlot(slot) = norm.as_ref()
      && let Some(resolved) = calcit_core::calcit::resolve_type_slot(slot.as_ref())
    {
      norm = unwrap_schema_alias(resolved.as_ref()).unwrap_or(resolved);
    }
    let is_scalar = matches!(
      norm.as_ref(),
      CalcitTypeAnnotation::String
        | CalcitTypeAnnotation::Number
        | CalcitTypeAnnotation::Numeric(_)
        | CalcitTypeAnnotation::Bool
        | CalcitTypeAnnotation::Tag
        | CalcitTypeAnnotation::Nil
        | CalcitTypeAnnotation::Unit
    );
    if is_scalar {
      let elem_is_str = matches!(norm.as_ref(), CalcitTypeAnnotation::String);
      if elem_is_str {
        ctx.emit(Instruction::LocalGet(elem_loc));
        ctx.emit(Instruction::Call(FN_RC_DUP));
      }
      let str_local = ctx.emit_local_to_str(elem_loc, norm.as_ref(), true, true)?;
      ctx.emit(Instruction::LocalGet(str_local));
      ctx.emit(Instruction::I32Const(12));
      ctx.emit(Instruction::I32Add);
      ctx.emit(Instruction::LocalGet(str_local));
      ctx.emit(Instruction::I32Load(mem_i32(8)));
      ctx.emit_raw(Instruction::Call(write_fn));
      ctx.emit(Instruction::LocalGet(str_local));
      ctx.emit(Instruction::Call(FN_RC_DROP));
    } else {
      ctx.emit(Instruction::I32Const(val_addr));
      ctx.emit(Instruction::I32Const(val_len));
      ctx.emit_raw(Instruction::Call(write_fn));
    }
    ctx.emit(Instruction::LocalGet(idx_loc));
    ctx.emit(Instruction::I32Const(1));
    ctx.emit(Instruction::I32Add);
    ctx.emit(Instruction::LocalSet(idx_loc));
    ctx.emit(Instruction::Br(0));
    ctx.emit(Instruction::End);
    ctx.block_depth -= 1;
    ctx.emit(Instruction::End);
    ctx.block_depth -= 1;
    let (nl_addr, nl_len) = ctx.registry.lookup_string(b"\n");
    ctx.emit(Instruction::I32Const(nl_addr));
    ctx.emit(Instruction::I32Const(nl_len));
    ctx.emit_raw(Instruction::Call(write_fn));
  } else {
    for (tmp, _, is_heap) in evaluated {
      if is_heap {
        ctx.emit(Instruction::LocalGet(tmp));
        ctx.emit(Instruction::Call(FN_RC_DROP));
      }
    }
  }
  ctx.emit(Instruction::LocalGet(list_ptr));
  ctx.emit(Instruction::Call(FN_RC_DROP));
  ctx.emit(Instruction::Unreachable);
  Ok(())
}

pub(crate) fn emit_component_raise_stderr(ctx: &mut PerceusWasmCtx<'_>, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
  let mut evaluated = Vec::with_capacity(args.len());
  for arg in args {
    let eff = ctx.effective_type(arg);
    let v_ty = wasm_val_type(eff.as_ref());
    let is_heap = effective_ownership(arg.ownership, eff.as_ref()).is_heap_managed() && v_ty == ValType::I32;
    ctx.emit_expr(arg)?;
    let tmp = ctx.alloc_local(v_ty);
    ctx.emit(Instruction::LocalSet(tmp));
    evaluated.push((tmp, eff, is_heap));
  }
  if let Some(write_fn) = ctx.component.fn_cli_write_stderr {
    let (prefix_addr, prefix_len) = ctx.registry.lookup_string(b"Calcit raise");
    ctx.emit(Instruction::I32Const(prefix_addr));
    ctx.emit(Instruction::I32Const(prefix_len));
    ctx.emit_raw(Instruction::Call(write_fn));
    let (sp_addr, sp_len) = ctx.registry.lookup_string(b" ");
    let (val_addr, val_len) = ctx.registry.lookup_string(b"<value>");
    for (tmp, eff, is_heap) in evaluated {
      ctx.emit(Instruction::I32Const(sp_addr));
      ctx.emit(Instruction::I32Const(sp_len));
      ctx.emit_raw(Instruction::Call(write_fn));
      let mut norm = unwrap_schema_alias(eff.as_ref()).unwrap_or_else(|| eff.clone());
      if let CalcitTypeAnnotation::TypeSlot(slot) = norm.as_ref()
        && let Some(resolved) = calcit_core::calcit::resolve_type_slot(slot.as_ref())
      {
        norm = unwrap_schema_alias(resolved.as_ref()).unwrap_or(resolved);
      }
      let is_scalar = matches!(
        norm.as_ref(),
        CalcitTypeAnnotation::String
          | CalcitTypeAnnotation::Number
          | CalcitTypeAnnotation::Numeric(_)
          | CalcitTypeAnnotation::Bool
          | CalcitTypeAnnotation::Tag
          | CalcitTypeAnnotation::Nil
          | CalcitTypeAnnotation::Unit
      );
      if is_scalar {
        let str_local = ctx.emit_local_to_str(tmp, norm.as_ref(), true, true)?;
        ctx.emit(Instruction::LocalGet(str_local));
        ctx.emit(Instruction::I32Const(12));
        ctx.emit(Instruction::I32Add);
        ctx.emit(Instruction::LocalGet(str_local));
        ctx.emit(Instruction::I32Load(mem_i32(8)));
        ctx.emit_raw(Instruction::Call(write_fn));
        ctx.emit(Instruction::LocalGet(str_local));
        ctx.emit(Instruction::Call(FN_RC_DROP));
      } else {
        ctx.emit(Instruction::I32Const(val_addr));
        ctx.emit(Instruction::I32Const(val_len));
        ctx.emit_raw(Instruction::Call(write_fn));
        if is_heap {
          ctx.emit(Instruction::LocalGet(tmp));
          ctx.emit(Instruction::Call(FN_RC_DROP));
        }
      }
    }
    let (nl_addr, nl_len) = ctx.registry.lookup_string(b"\n");
    ctx.emit(Instruction::I32Const(nl_addr));
    ctx.emit(Instruction::I32Const(nl_len));
    ctx.emit_raw(Instruction::Call(write_fn));
  } else {
    for (tmp, _, is_heap) in evaluated {
      if is_heap {
        ctx.emit(Instruction::LocalGet(tmp));
        ctx.emit(Instruction::Call(FN_RC_DROP));
      }
    }
  }
  ctx.emit(Instruction::Unreachable);
  Ok(())
}

pub(crate) fn emit_component_stdio_line(
  ctx: &mut PerceusWasmCtx<'_>,
  name: &str,
  args: &[PerceusExpr],
) -> Result<(), PerceusCodegenError> {
  let write_fn = if name == "eprintln" {
    ctx.component.fn_cli_write_stderr.expect("write_stderr")
  } else {
    ctx.component.fn_cli_write_stdout.expect("write_stdout")
  };

  let mut evaluated = Vec::with_capacity(args.len());
  for arg in args {
    let eff = ctx.effective_type(arg);
    let v_ty = wasm_val_type(eff.as_ref());
    ctx.emit_expr(arg)?;
    let tmp = ctx.alloc_local(v_ty);
    ctx.emit(Instruction::LocalSet(tmp));
    evaluated.push((tmp, eff));
  }
  let (sp_addr, sp_len) = ctx.registry.lookup_string(b" ");
  for (idx, (tmp, eff)) in evaluated.into_iter().enumerate() {
    if idx > 0 {
      ctx.emit(Instruction::I32Const(sp_addr));
      ctx.emit(Instruction::I32Const(sp_len));
      ctx.emit_raw(Instruction::Call(write_fn));
    }
    let str_local = ctx.emit_local_to_str(tmp, eff.as_ref(), true, true)?;
    ctx.emit(Instruction::LocalGet(str_local));
    ctx.emit(Instruction::I32Const(12));
    ctx.emit(Instruction::I32Add);
    ctx.emit(Instruction::LocalGet(str_local));
    ctx.emit(Instruction::I32Load(mem_i32(8)));
    ctx.emit_raw(Instruction::Call(write_fn));
    ctx.emit(Instruction::LocalGet(str_local));
    ctx.emit(Instruction::Call(FN_RC_DROP));
  }
  let (nl_addr, nl_len) = ctx.registry.lookup_string(b"\n");
  ctx.emit(Instruction::I32Const(nl_addr));
  ctx.emit(Instruction::I32Const(nl_len));
  ctx.emit_raw(Instruction::Call(write_fn));
  ctx.emit(Instruction::I32Const(0));
  Ok(())
}

fn emit_quit_expr(ctx: &mut PerceusWasmCtx<'_>, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
  ctx.expect_arity("quit!", args, 1)?;
  ctx.emit_expr(&args[0])?;
  let code_f64 = ctx.alloc_local(ValType::F64);
  ctx.emit(Instruction::LocalTee(code_f64));
  ctx.emit(Instruction::LocalGet(code_f64));
  ctx.emit(Instruction::F64Floor);
  ctx.emit(Instruction::F64Ne);
  ctx.emit(Instruction::LocalGet(code_f64));
  ctx.emit(Instruction::F64Const(Ieee64::from(0.0)));
  ctx.emit(Instruction::F64Lt);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::LocalGet(code_f64));
  ctx.emit(Instruction::F64Const(Ieee64::from(255.0)));
  ctx.emit(Instruction::F64Gt);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::If(BlockType::Empty));
  ctx.emit(Instruction::Unreachable);
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::LocalGet(code_f64));
  ctx.emit(Instruction::I32TruncF64U);
  if ctx.boundary == WasmBoundary::Component {
    let exit_idx = ctx.component.imp("wasi:cli/exit@0.3.1", "exit-with-code");
    ctx.emit_raw(Instruction::Call(exit_idx));
  } else {
    // Preview 1 `wasi_snapshot_preview1::proc_exit` is imported at slot 1 (after `fd_write` at 0).
    ctx.emit_raw(Instruction::Call(1));
  }
  ctx.emit(Instruction::Unreachable);
  ctx.emit(Instruction::I32Const(0));
  Ok(())
}

fn emit_fs_path_construct(ctx: &mut PerceusWasmCtx<'_>, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
  ctx.expect_arity("fs:path", args, 1)?;
  let layout = ctx
    .component
    .fs_path_layout
    .as_ref()
    .or_else(|| {
      let tref = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/FsPath"), Arc::new(Vec::new()));
      ctx.registry.lookup_struct_spec(None, &tref, None)
    })
    .ok_or_else(|| PerceusCodegenError::new(ctx.owner, "missing `calcit.core/FsPath` StructLayout"))?;
  let hdr = layout.kind_and_size;
  ctx.emit_expr(&args[0])?;
  let val_loc = ctx.alloc_local(ValType::I32);
  ctx.emit(Instruction::LocalSet(val_loc));
  let out = ctx.alloc_local(ValType::I32);
  ctx.emit(Instruction::I32Const(layout.total_bytes));
  ctx.emit(Instruction::Call(FN_ALLOC));
  ctx.emit(Instruction::LocalTee(out));
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::I32Store(mem_i32(0)));
  ctx.emit(Instruction::LocalGet(out));
  ctx.emit(Instruction::I32Const(hdr));
  ctx.emit(Instruction::I32Store(mem_i32(4)));
  ctx.emit(Instruction::LocalGet(out));
  ctx.emit(Instruction::LocalGet(val_loc));
  ctx.emit(Instruction::I32Store(mem_i32(8)));
  ctx.emit(Instruction::LocalGet(out));
  Ok(())
}

fn emit_fs_path_to_string(ctx: &mut PerceusWasmCtx<'_>, path_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
  ctx.emit_expr(path_expr)?;
  let fsp = ctx.alloc_local(ValType::I32);
  let val_str = ctx.alloc_local(ValType::I32);
  ctx.emit(Instruction::LocalTee(fsp));
  ctx.emit(Instruction::I32Load(mem_i32(8)));
  ctx.emit(Instruction::LocalTee(val_str));
  ctx.emit(Instruction::Call(FN_RC_DUP));
  ctx.emit(Instruction::LocalGet(fsp));
  ctx.emit(Instruction::Call(FN_RC_DROP));
  ctx.emit(Instruction::LocalGet(val_str));
  Ok(())
}

pub(crate) fn try_emit_wasi_proc(
  ctx: &mut PerceusWasmCtx<'_>,
  _expr_ty: &CalcitTypeAnnotation,
  proc_op: CalcitProc,
  args: &[PerceusExpr],
) -> Result<bool, PerceusCodegenError> {
  match proc_op {
    CalcitProc::GetArgs => {
      ctx.expect_arity("&get-args", args, 0)?;
      let fn_idx = ctx.component.fn_cli_get_args.expect("fn_cli_get_args");
      ctx.emit_raw(Instruction::Call(fn_idx));
      Ok(true)
    }
    CalcitProc::GetEnv => {
      ctx.expect_arity("&get-env", args, 1)?;
      ctx.emit_expr(&args[0])?;
      let fn_idx = ctx.component.fn_cli_get_env.expect("fn_cli_get_env");
      ctx.emit_raw(Instruction::Call(fn_idx));
      Ok(true)
    }
    CalcitProc::Quit => {
      emit_quit_expr(ctx, args)?;
      Ok(true)
    }
    CalcitProc::NativeReadStdinText => {
      for a in args {
        let eff = ctx.effective_type(a);
        let is_heap = effective_ownership(a.ownership, eff.as_ref()).is_heap_managed() && wasm_val_type(eff.as_ref()) == ValType::I32;
        ctx.emit_expr(a)?;
        if is_heap {
          ctx.emit(Instruction::Call(FN_RC_DROP));
        } else {
          ctx.emit(Instruction::Drop);
        }
      }
      let fn_idx = ctx.component.fn_cli_read_stdin.expect("fn_cli_read_stdin");
      ctx.emit_raw(Instruction::Call(fn_idx));
      Ok(true)
    }
    CalcitProc::MonotonicTimeMs => {
      ctx.expect_arity("monotonic-time-ms", args, 0)?;
      emit_wasi_clock_ms_expr(ctx, 1)?;
      Ok(true)
    }
    CalcitProc::UnixTimeMs => {
      ctx.expect_arity("unix-time-ms", args, 0)?;
      emit_wasi_clock_ms_expr(ctx, 0)?;
      Ok(true)
    }
    CalcitProc::NativeSecureRandomBytes => {
      emit_wasi_secure_random_bytes_expr(ctx, args)?;
      Ok(true)
    }
    CalcitProc::NativeWaitMs => {
      emit_wasi_wait_proc_expr(ctx, args)?;
      Ok(true)
    }
    CalcitProc::NativeFsReadDir => {
      emit_wasi_fs_read_dir_proc_expr(ctx, args)?;
      Ok(true)
    }
    _ => Ok(false),
  }
}

pub(crate) fn try_emit_wasi_method(
  ctx: &mut PerceusWasmCtx<'_>,
  _expr_ty: &CalcitTypeAnnotation,
  receiver: &PerceusExpr,
  recv_ty: &CalcitTypeAnnotation,
  method: &str,
  args: &[PerceusExpr],
) -> Result<bool, PerceusCodegenError> {
  if !is_fs_path_type(recv_ty) {
    return Ok(false);
  }
  match method {
    "read-text" => {
      ctx.expect_arity(".read-text", args, 0)?;
      ctx.emit_expr(receiver)?;
      let fn_idx = ctx.component.fn_fs_read_text.expect("fn_fs_read_text");
      ctx.emit_raw(Instruction::Call(fn_idx));
      Ok(true)
    }
    "read-bytes" => {
      ctx.expect_arity(".read-bytes", args, 0)?;
      ctx.emit_expr(receiver)?;
      let fn_idx = ctx.component.fn_fs_read_bytes.expect("fn_fs_read_bytes");
      ctx.emit_raw(Instruction::Call(fn_idx));
      Ok(true)
    }
    "write-text!" | "write-bytes!" => {
      ctx.expect_arity(method, args, 1)?;
      ctx.emit_expr(receiver)?;
      let r_loc = ctx.alloc_local(ValType::I32);
      ctx.emit(Instruction::LocalSet(r_loc));
      ctx.emit_expr(&args[0])?;
      let a_loc = ctx.alloc_local(ValType::I32);
      ctx.emit(Instruction::LocalSet(a_loc));
      ctx.emit(Instruction::LocalGet(r_loc));
      ctx.emit(Instruction::LocalGet(a_loc));
      let fn_idx = ctx.component.fn_fs_write_bytes.expect("fn_fs_write_bytes");
      ctx.emit_raw(Instruction::Call(fn_idx));
      Ok(true)
    }
    "read-dir" => {
      ctx.expect_arity(".read-dir", args, 0)?;
      emit_wasi_fs_path_read_dir_expr(ctx, receiver, false)?;
      Ok(true)
    }
    "walk-dir" => {
      ctx.expect_arity(".walk-dir", args, 0)?;
      emit_wasi_fs_path_read_dir_expr(ctx, receiver, true)?;
      Ok(true)
    }
    "to-string" => {
      ctx.expect_arity(".to-string", args, 0)?;
      emit_fs_path_to_string(ctx, receiver)?;
      Ok(true)
    }
    _ => Ok(false),
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WasiCoreIntrinsic {
  GetArgs,
  GetEnv,
  Quit,
  ReadStdinText,
  FsPath,
  FsPathReadText,
  FsPathReadBytes,
  FsPathWrite,
  FsPathReadDir { recursive: bool },
  TryReadDir,
  FsReadDirProc,
  FsPathToString,
  WaitMs,
  WaitMsProc,
  ClockMs { kind: i32 },
  ConsumeReadableByteStream,
  SecureRandomBytes,
  SecureRandomBytesProc,
}

impl WasiCoreIntrinsic {
  pub(super) fn from_name(name: &str) -> Option<Self> {
    match name {
      "get-args" | "&get-args" => Some(Self::GetArgs),
      "get-env" | "&get-env" => Some(Self::GetEnv),
      "quit!" => Some(Self::Quit),
      "read-stdin-text" | "&read-stdin-text" => Some(Self::ReadStdinText),
      "fs:path" => Some(Self::FsPath),
      "fs-path:read-text" => Some(Self::FsPathReadText),
      "fs-path:read-bytes" => Some(Self::FsPathReadBytes),
      "fs-path:write-text" | "fs-path:write-text!" | "fs-path:write-bytes" | "fs-path:write-bytes!" => Some(Self::FsPathWrite),
      "fs-path:read-dir" => Some(Self::FsPathReadDir { recursive: false }),
      "fs-path:walk-dir" => Some(Self::FsPathReadDir { recursive: true }),
      "try-read-dir" => Some(Self::TryReadDir),
      "&fs-read-dir" => Some(Self::FsReadDirProc),
      "fs-path:to-string" => Some(Self::FsPathToString),
      "wait-ms" => Some(Self::WaitMs),
      "&wait-ms" => Some(Self::WaitMsProc),
      "monotonic-time-ms" => Some(Self::ClockMs { kind: 1 }),
      "unix-time-ms" => Some(Self::ClockMs { kind: 0 }),
      "consume-readable-byte-stream" => Some(Self::ConsumeReadableByteStream),
      "secure-random-bytes" => Some(Self::SecureRandomBytes),
      "&secure-random-bytes" => Some(Self::SecureRandomBytesProc),
      _ => None,
    }
  }
}

pub(crate) fn is_wasi_core_intrinsic(name: &str) -> bool {
  WasiCoreIntrinsic::from_name(name).is_some()
}

pub(crate) fn try_emit_wasi_core_call(
  ctx: &mut PerceusWasmCtx<'_>,
  _expr_ty: &CalcitTypeAnnotation,
  name: &str,
  args: &[PerceusExpr],
) -> Result<bool, PerceusCodegenError> {
  let Some(intrinsic) = WasiCoreIntrinsic::from_name(name) else {
    return Ok(false);
  };
  match intrinsic {
    WasiCoreIntrinsic::GetArgs => {
      ctx.expect_arity(name, args, 0)?;
      let fn_idx = ctx.component.fn_cli_get_args.expect("fn_cli_get_args");
      ctx.emit_raw(Instruction::Call(fn_idx));
      Ok(true)
    }
    WasiCoreIntrinsic::GetEnv => {
      ctx.expect_arity(name, args, 1)?;
      ctx.emit_expr(&args[0])?;
      let fn_idx = ctx.component.fn_cli_get_env.expect("fn_cli_get_env");
      ctx.emit_raw(Instruction::Call(fn_idx));
      Ok(true)
    }
    WasiCoreIntrinsic::Quit => {
      emit_quit_expr(ctx, args)?;
      Ok(true)
    }
    WasiCoreIntrinsic::ReadStdinText => {
      ctx.expect_arity(name, args, 0)?;
      let fn_idx = ctx.component.fn_cli_read_stdin.expect("fn_cli_read_stdin");
      ctx.emit_raw(Instruction::Call(fn_idx));
      Ok(true)
    }
    WasiCoreIntrinsic::FsPath => {
      emit_fs_path_construct(ctx, args)?;
      Ok(true)
    }
    WasiCoreIntrinsic::FsPathReadText => {
      ctx.expect_arity(name, args, 1)?;
      ctx.emit_expr(&args[0])?;
      let fn_idx = ctx.component.fn_fs_read_text.expect("fn_fs_read_text");
      ctx.emit_raw(Instruction::Call(fn_idx));
      Ok(true)
    }
    WasiCoreIntrinsic::FsPathReadBytes => {
      ctx.expect_arity(name, args, 1)?;
      ctx.emit_expr(&args[0])?;
      let fn_idx = ctx.component.fn_fs_read_bytes.expect("fn_fs_read_bytes");
      ctx.emit_raw(Instruction::Call(fn_idx));
      Ok(true)
    }
    WasiCoreIntrinsic::FsPathWrite => {
      ctx.expect_arity(name, args, 2)?;
      ctx.emit_expr(&args[0])?;
      let r_loc = ctx.alloc_local(ValType::I32);
      ctx.emit(Instruction::LocalSet(r_loc));
      ctx.emit_expr(&args[1])?;
      let a_loc = ctx.alloc_local(ValType::I32);
      ctx.emit(Instruction::LocalSet(a_loc));
      ctx.emit(Instruction::LocalGet(r_loc));
      ctx.emit(Instruction::LocalGet(a_loc));
      let fn_idx = ctx.component.fn_fs_write_bytes.expect("fn_fs_write_bytes");
      ctx.emit_raw(Instruction::Call(fn_idx));
      Ok(true)
    }
    WasiCoreIntrinsic::FsPathReadDir { recursive } => {
      ctx.expect_arity(name, args, 1)?;
      emit_wasi_fs_path_read_dir_expr(ctx, &args[0], recursive)?;
      Ok(true)
    }
    WasiCoreIntrinsic::TryReadDir => {
      emit_wasi_try_read_dir_expr(ctx, args)?;
      Ok(true)
    }
    WasiCoreIntrinsic::FsReadDirProc => {
      emit_wasi_fs_read_dir_proc_expr(ctx, args)?;
      Ok(true)
    }
    WasiCoreIntrinsic::FsPathToString => {
      ctx.expect_arity(name, args, 1)?;
      emit_fs_path_to_string(ctx, &args[0])?;
      Ok(true)
    }
    WasiCoreIntrinsic::WaitMs => {
      emit_wasi_public_wait_ms_expr(ctx, args)?;
      Ok(true)
    }
    WasiCoreIntrinsic::WaitMsProc => {
      emit_wasi_wait_proc_expr(ctx, args)?;
      Ok(true)
    }
    WasiCoreIntrinsic::ClockMs { kind } => {
      ctx.expect_arity(name, args, 0)?;
      emit_wasi_clock_ms_expr(ctx, kind)?;
      Ok(true)
    }
    WasiCoreIntrinsic::ConsumeReadableByteStream => {
      emit_wasi_http_consume_stream_expr(ctx, args)?;
      Ok(true)
    }
    WasiCoreIntrinsic::SecureRandomBytes => {
      emit_wasi_public_secure_random_bytes_expr(ctx, args)?;
      Ok(true)
    }
    WasiCoreIntrinsic::SecureRandomBytesProc => {
      emit_wasi_secure_random_bytes_expr(ctx, args)?;
      Ok(true)
    }
  }
}

fn emit_drop_ignored_expr(ctx: &mut PerceusWasmCtx<'_>, expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
  let eff = ctx.effective_type(expr);
  let is_heap = effective_ownership(expr.ownership, eff.as_ref()).is_heap_managed() && wasm_val_type(eff.as_ref()) == ValType::I32;
  ctx.emit_expr(expr)?;
  if is_heap {
    ctx.emit(Instruction::Call(FN_RC_DROP));
  } else {
    ctx.emit(Instruction::Drop);
  }
  Ok(())
}

fn emit_wasi_fs_path_read_dir_expr(
  ctx: &mut PerceusWasmCtx<'_>,
  fspath_expr: &PerceusExpr,
  recursive: bool,
) -> Result<(), PerceusCodegenError> {
  let path_str = ctx.alloc_local(ValType::I32);
  emit_fs_path_to_string(ctx, fspath_expr)?;
  ctx.emit(Instruction::LocalSet(path_str));
  let msg: &[u8] = if recursive {
    b"fs-path:walk-dir failed"
  } else {
    b"fs-path:read-dir failed"
  };
  let (ra, rl) = ctx.registry.lookup_string(msg);
  let err_str = ctx.alloc_local(ValType::I32);
  ctx.emit(Instruction::I32Const(ra));
  ctx.emit(Instruction::I32Const(rl));
  ctx.emit(Instruction::Call(crate::perceus_codegen::FN_STR_FROM_RODATA));
  ctx.emit(Instruction::LocalSet(err_str));
  let fn_idx = ctx.component.fn_fs_read_dir.expect("fn_fs_read_dir");
  ctx.emit(Instruction::LocalGet(path_str));
  ctx.emit(Instruction::LocalGet(err_str));
  ctx.emit(Instruction::I32Const(i32::from(recursive)));
  ctx.emit(Instruction::I32Const(1));
  ctx.emit_raw(Instruction::Call(fn_idx));
  Ok(())
}

fn emit_wasi_try_read_dir_expr(ctx: &mut PerceusWasmCtx<'_>, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
  if args.is_empty() || args.len() > 2 {
    return Err(PerceusCodegenError::new(
      ctx.owner,
      format!("try-read-dir expects 1 or 2 arguments, got {}", args.len()),
    ));
  }
  let path_loc = ctx.alloc_local(ValType::I32);
  ctx.emit_expr(&args[0])?;
  ctx.emit(Instruction::LocalSet(path_loc));

  let rec_loc = ctx.alloc_local(ValType::I32);
  if args.len() == 2 {
    let opt_layout = ctx.component.opt_bool_layout.as_ref().expect("Option<Bool> layout").clone();
    let some_idx = opt_layout.resolve_variant_index(&EdnTag::new("some"), None).unwrap_or(1) as i32;
    let opt_ptr = ctx.alloc_local(ValType::I32);
    ctx.emit_expr(&args[1])?;
    ctx.emit(Instruction::LocalTee(opt_ptr));
    ctx.emit(Instruction::I32Load(mem_i32(8)));
    ctx.emit(Instruction::I32Const(some_idx));
    ctx.emit(Instruction::I32Eq);
    ctx.emit(Instruction::If(BlockType::Result(ValType::I32)));
    ctx.emit(Instruction::LocalGet(opt_ptr));
    ctx.emit(Instruction::I32Load(mem_i32(EnumLayout::payload_offset(0))));
    ctx.emit(Instruction::Else);
    ctx.emit(Instruction::I32Const(0));
    ctx.emit(Instruction::End);
    ctx.emit(Instruction::LocalSet(rec_loc));
    ctx.emit(Instruction::LocalGet(opt_ptr));
    ctx.emit(Instruction::Call(FN_RC_DROP));
  } else {
    ctx.emit(Instruction::I32Const(0));
    ctx.emit(Instruction::LocalSet(rec_loc));
  }

  let (ra, rl) = ctx.registry.lookup_string(b"try-read-dir failed");
  let err_loc = ctx.alloc_local(ValType::I32);
  ctx.emit(Instruction::I32Const(ra));
  ctx.emit(Instruction::I32Const(rl));
  ctx.emit(Instruction::Call(crate::perceus_codegen::FN_STR_FROM_RODATA));
  ctx.emit(Instruction::LocalSet(err_loc));

  let fn_idx = ctx.component.fn_fs_read_dir.expect("fn_fs_read_dir");
  ctx.emit(Instruction::LocalGet(path_loc));
  ctx.emit(Instruction::LocalGet(err_loc));
  ctx.emit(Instruction::LocalGet(rec_loc));
  ctx.emit(Instruction::I32Const(0));
  ctx.emit_raw(Instruction::Call(fn_idx));
  Ok(())
}

fn emit_wasi_fs_read_dir_proc_expr(ctx: &mut PerceusWasmCtx<'_>, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
  if args.len() != 4 && args.len() != 5 {
    return Err(PerceusCodegenError::new(
      ctx.owner,
      format!("&fs-read-dir expects 4 or 5 arguments, got {}", args.len()),
    ));
  }
  let is_core_result_proto = |ty: &CalcitTypeAnnotation| -> bool {
    match ty {
      CalcitTypeAnnotation::EnumDef(def) | CalcitTypeAnnotation::EnumValue(def) | CalcitTypeAnnotation::Enum(def, _) => {
        def.definition_ref().is_some_and(|r| r.as_ref() == "calcit.core/Result") || def.name().ref_str() == "Result"
      }
      CalcitTypeAnnotation::TypeRef(name, _) => matches!(name.as_ref(), "calcit.core/Result" | "Result"),
      _ => false,
    }
  };
  let is_core_fspath_proto = |ty: &CalcitTypeAnnotation| -> bool {
    match ty {
      CalcitTypeAnnotation::StructDef(def) | CalcitTypeAnnotation::StructValue(def) | CalcitTypeAnnotation::Struct(def, _) => {
        def.definition_ref.as_deref() == Some("calcit.core/FsPath") || def.name.ref_str() == "FsPath"
      }
      CalcitTypeAnnotation::TypeRef(name, _) => matches!(name.as_ref(), "calcit.core/FsPath" | "FsPath"),
      _ => false,
    }
  };
  let result_proto_ty = ctx.effective_type(&args[0]);
  let path_proto_ty = ctx.effective_type(&args[1]);
  if !is_core_result_proto(result_proto_ty.as_ref()) || !is_core_fspath_proto(path_proto_ty.as_ref()) {
    return Err(PerceusCodegenError::new(
      ctx.owner,
      "E_WASI_COMMAND_CAPABILITY: `&fs-read-dir` on Perceus WASI requires core `calcit.core/Result` and `calcit.core/FsPath` prototypes",
    ));
  }
  // Evaluate Result and FsPath prototype expressions in strict source order before I/O.
  emit_drop_ignored_expr(ctx, &args[0])?;
  emit_drop_ignored_expr(ctx, &args[1])?;
  let path_loc = ctx.alloc_local(ValType::I32);
  ctx.emit_expr(&args[2])?;
  ctx.emit(Instruction::LocalSet(path_loc));
  let err_loc = ctx.alloc_local(ValType::I32);
  ctx.emit_expr(&args[3])?;
  ctx.emit(Instruction::LocalSet(err_loc));
  let rec_loc = ctx.alloc_local(ValType::I32);
  if args.len() == 5 {
    ctx.emit_expr(&args[4])?;
    ctx.emit(Instruction::LocalSet(rec_loc));
  } else {
    ctx.emit(Instruction::I32Const(0));
    ctx.emit(Instruction::LocalSet(rec_loc));
  }
  let fn_idx = ctx.component.fn_fs_read_dir.expect("fn_fs_read_dir");
  ctx.emit(Instruction::LocalGet(path_loc));
  ctx.emit(Instruction::LocalGet(err_loc));
  ctx.emit(Instruction::LocalGet(rec_loc));
  ctx.emit(Instruction::I32Const(1));
  ctx.emit_raw(Instruction::Call(fn_idx));
  Ok(())
}

fn emit_wasi_public_wait_ms_expr(ctx: &mut PerceusWasmCtx<'_>, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
  ctx.expect_arity("wait-ms", args, 1)?;
  let ms_loc = ctx.alloc_local(ValType::F64);
  ctx.emit_expr(&args[0])?;
  ctx.emit(Instruction::LocalSet(ms_loc));

  let res_layout = ctx
    .component
    .res_unit_string_layout
    .as_ref()
    .expect("Result<Unit, String> layout")
    .clone();
  let err_idx = res_layout.resolve_variant_index(&EdnTag::new("err"), None).unwrap_or(1) as i32;

  ctx.emit(Instruction::LocalGet(ms_loc));
  ctx.emit(Instruction::LocalGet(ms_loc));
  ctx.emit(Instruction::F64Trunc);
  ctx.emit(Instruction::F64Ne);
  ctx.emit(Instruction::LocalGet(ms_loc));
  ctx.emit(Instruction::F64Const(Ieee64::from(0.0)));
  ctx.emit(Instruction::F64Lt);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::LocalGet(ms_loc));
  ctx.emit(Instruction::F64Const(Ieee64::from(4_294_967_295.0)));
  ctx.emit(Instruction::F64Gt);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::If(BlockType::Result(ValType::I32)));
  {
    let (ra, rl) = ctx
      .registry
      .lookup_string(b"wait-ms expected an integer millisecond duration in 0..4294967295");
    let err_str = ctx.alloc_local(ValType::I32);
    let res_ptr = ctx.alloc_local(ValType::I32);
    ctx.emit(Instruction::I32Const(ra));
    ctx.emit(Instruction::I32Const(rl));
    ctx.emit(Instruction::Call(crate::perceus_codegen::FN_STR_FROM_RODATA));
    ctx.emit(Instruction::LocalSet(err_str));
    ctx.emit(Instruction::I32Const(res_layout.total_bytes));
    ctx.emit(Instruction::Call(FN_ALLOC));
    ctx.emit(Instruction::LocalTee(res_ptr));
    ctx.emit(Instruction::I32Const(1));
    ctx.emit(Instruction::I32Store(mem_i32(0)));
    ctx.emit(Instruction::LocalGet(res_ptr));
    ctx.emit(Instruction::I32Const(res_layout.kind_and_size));
    ctx.emit(Instruction::I32Store(mem_i32(4)));
    ctx.emit(Instruction::LocalGet(res_ptr));
    ctx.emit(Instruction::I32Const(err_idx));
    ctx.emit(Instruction::I32Store(mem_i32(8)));
    ctx.emit(Instruction::LocalGet(res_ptr));
    ctx.emit(Instruction::LocalGet(err_str));
    ctx.emit(Instruction::I32Store(mem_i32(16)));
    ctx.emit(Instruction::LocalGet(res_ptr));
  }
  ctx.emit(Instruction::Else);
  {
    let (ha, hl) = ctx.registry.lookup_string(b"wait-ms failed");
    let err_loc = ctx.alloc_local(ValType::I32);
    ctx.emit(Instruction::I32Const(ha));
    ctx.emit(Instruction::I32Const(hl));
    ctx.emit(Instruction::Call(crate::perceus_codegen::FN_STR_FROM_RODATA));
    ctx.emit(Instruction::LocalSet(err_loc));
    emit_wasi_wait_from_locals(ctx, ms_loc, err_loc)?;
  }
  ctx.emit(Instruction::End);
  Ok(())
}

fn emit_wasi_wait_proc_expr(ctx: &mut PerceusWasmCtx<'_>, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
  ctx.expect_arity("&wait-ms", args, 3)?;
  emit_drop_ignored_expr(ctx, &args[0])?;
  let ms_loc = ctx.alloc_local(ValType::F64);
  ctx.emit_expr(&args[1])?;
  ctx.emit(Instruction::LocalSet(ms_loc));
  let err_loc = ctx.alloc_local(ValType::I32);
  ctx.emit_expr(&args[2])?;
  ctx.emit(Instruction::LocalSet(err_loc));
  emit_wasi_wait_from_locals(ctx, ms_loc, err_loc)
}

fn emit_wasi_wait_from_locals(ctx: &mut PerceusWasmCtx<'_>, ms_loc: u32, err_loc: u32) -> Result<(), PerceusCodegenError> {
  if ctx.boundary == WasmBoundary::Component {
    let fn_idx = ctx.component.fn_wasi_wait.expect("fn_wasi_wait");
    ctx.emit(Instruction::LocalGet(ms_loc));
    ctx.emit(Instruction::LocalGet(err_loc));
    ctx.emit_raw(Instruction::Call(fn_idx));
    return Ok(());
  }

  let poll_idx = ctx.component.preview1_poll_idx.expect("preview1 poll_oneoff import");
  let res_layout = ctx
    .component
    .res_unit_string_layout
    .as_ref()
    .expect("Result<Unit, String> layout")
    .clone();
  let ok_idx = res_layout.resolve_variant_index(&EdnTag::new("ok"), None).unwrap_or(0) as i32;
  let err_idx = res_layout.resolve_variant_index(&EdnTag::new("err"), None).unwrap_or(1) as i32;

  ctx.emit(Instruction::LocalGet(ms_loc));
  ctx.emit(Instruction::LocalGet(ms_loc));
  ctx.emit(Instruction::F64Trunc);
  ctx.emit(Instruction::F64Ne);
  ctx.emit(Instruction::LocalGet(ms_loc));
  ctx.emit(Instruction::F64Const(Ieee64::from(0.0)));
  ctx.emit(Instruction::F64Lt);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::LocalGet(ms_loc));
  ctx.emit(Instruction::F64Const(Ieee64::from(4_294_967_295.0)));
  ctx.emit(Instruction::F64Gt);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::If(BlockType::Result(ValType::I32)));
  {
    let res_ptr = ctx.alloc_local(ValType::I32);
    ctx.emit(Instruction::I32Const(res_layout.total_bytes));
    ctx.emit(Instruction::Call(FN_ALLOC));
    ctx.emit(Instruction::LocalTee(res_ptr));
    ctx.emit(Instruction::I32Const(1));
    ctx.emit(Instruction::I32Store(mem_i32(0)));
    ctx.emit(Instruction::LocalGet(res_ptr));
    ctx.emit(Instruction::I32Const(res_layout.kind_and_size));
    ctx.emit(Instruction::I32Store(mem_i32(4)));
    ctx.emit(Instruction::LocalGet(res_ptr));
    ctx.emit(Instruction::I32Const(err_idx));
    ctx.emit(Instruction::I32Store(mem_i32(8)));
    ctx.emit(Instruction::LocalGet(res_ptr));
    ctx.emit(Instruction::LocalGet(err_loc));
    ctx.emit(Instruction::I32Store(mem_i32(16)));
    ctx.emit(Instruction::LocalGet(res_ptr));
  }
  ctx.emit(Instruction::Else);
  {
    ctx.emit(Instruction::LocalGet(ms_loc));
    ctx.emit(Instruction::F64Const(Ieee64::from(0.0)));
    ctx.emit(Instruction::F64Eq);
    ctx.emit(Instruction::If(BlockType::Result(ValType::I32)));
    {
      let res_ptr = ctx.alloc_local(ValType::I32);
      ctx.emit(Instruction::LocalGet(err_loc));
      ctx.emit(Instruction::Call(FN_RC_DROP));
      ctx.emit(Instruction::I32Const(res_layout.total_bytes));
      ctx.emit(Instruction::Call(FN_ALLOC));
      ctx.emit(Instruction::LocalTee(res_ptr));
      ctx.emit(Instruction::I32Const(1));
      ctx.emit(Instruction::I32Store(mem_i32(0)));
      ctx.emit(Instruction::LocalGet(res_ptr));
      ctx.emit(Instruction::I32Const(res_layout.kind_and_size));
      ctx.emit(Instruction::I32Store(mem_i32(4)));
      ctx.emit(Instruction::LocalGet(res_ptr));
      ctx.emit(Instruction::I32Const(ok_idx));
      ctx.emit(Instruction::I32Store(mem_i32(8)));
      ctx.emit(Instruction::LocalGet(res_ptr));
      ctx.emit(Instruction::I32Const(0));
      ctx.emit(Instruction::I32Store(mem_i32(16)));
      ctx.emit(Instruction::LocalGet(res_ptr));
    }
    ctx.emit(Instruction::Else);
    {
      // Allocate 96-byte temporary block (8-byte Perceus header + 88-byte subscription/event/nevents).
      let hdr = ctx.alloc_local(ValType::I32);
      let sub = ctx.alloc_local(ValType::I32);
      let ev = ctx.alloc_local(ValType::I32);
      let nev = ctx.alloc_local(ValType::I32);
      let ok_flag = ctx.alloc_local(ValType::I32);
      let res_ptr = ctx.alloc_local(ValType::I32);

      ctx.emit(Instruction::I32Const(96));
      ctx.emit(Instruction::Call(FN_ALLOC));
      ctx.emit(Instruction::LocalTee(hdr));
      ctx.emit(Instruction::I32Const(1));
      ctx.emit(Instruction::I32Store(mem_i32(0)));
      ctx.emit(Instruction::LocalGet(hdr));
      ctx.emit(Instruction::I32Const(96 << 16));
      ctx.emit(Instruction::I32Store(mem_i32(4)));
      ctx.emit(Instruction::LocalGet(hdr));
      ctx.emit(Instruction::I32Const(8));
      ctx.emit(Instruction::I32Add);
      ctx.emit(Instruction::LocalTee(sub));
      ctx.emit(Instruction::I32Const(48));
      ctx.emit(Instruction::I32Add);
      ctx.emit(Instruction::LocalSet(ev));
      ctx.emit(Instruction::LocalGet(sub));
      ctx.emit(Instruction::I32Const(80));
      ctx.emit(Instruction::I32Add);
      ctx.emit(Instruction::LocalSet(nev));

      // __wasi_subscription_t (48 bytes): userdata@0, tag=0(CLOCK)@8, clock_id=1(MONOTONIC)@16, timeout@24, precision@32, flags=0@40.
      ctx.emit(Instruction::LocalGet(sub));
      ctx.emit(Instruction::I64Const(0x4341_4c43_4954_5741));
      ctx.emit(Instruction::I64Store(mem_i64(0)));
      ctx.emit(Instruction::LocalGet(sub));
      ctx.emit(Instruction::I32Const(0));
      ctx.emit(Instruction::I32Store8(mem_u8(8)));
      ctx.emit(Instruction::LocalGet(sub));
      ctx.emit(Instruction::I32Const(1));
      ctx.emit(Instruction::I32Store(mem_i32(16)));
      ctx.emit(Instruction::LocalGet(sub));
      ctx.emit(Instruction::LocalGet(ms_loc));
      ctx.emit(Instruction::I64TruncF64U);
      ctx.emit(Instruction::I64Const(1_000_000));
      ctx.emit(Instruction::I64Mul);
      ctx.emit(Instruction::I64Store(mem_i64(24)));
      ctx.emit(Instruction::LocalGet(sub));
      ctx.emit(Instruction::I64Const(1_000_000));
      ctx.emit(Instruction::I64Store(mem_i64(32)));
      ctx.emit(Instruction::LocalGet(sub));
      ctx.emit(Instruction::I32Const(0));
      ctx.emit(Instruction::I32Store16(mem_i16(40)));

      ctx.emit(Instruction::LocalGet(sub));
      ctx.emit(Instruction::LocalGet(ev));
      ctx.emit(Instruction::I32Const(1));
      ctx.emit(Instruction::LocalGet(nev));
      ctx.emit_raw(Instruction::Call(poll_idx));
      ctx.emit(Instruction::I32Eqz);
      ctx.emit(Instruction::LocalGet(nev));
      ctx.emit(Instruction::I32Load(mem_i32(0)));
      ctx.emit(Instruction::I32Const(1));
      ctx.emit(Instruction::I32Eq);
      ctx.emit(Instruction::I32And);
      ctx.emit(Instruction::LocalGet(ev));
      ctx.emit(Instruction::I64Load(mem_i64(0)));
      ctx.emit(Instruction::I64Const(0x4341_4c43_4954_5741));
      ctx.emit(Instruction::I64Eq);
      ctx.emit(Instruction::I32And);
      ctx.emit(Instruction::LocalGet(ev));
      ctx.emit(Instruction::I32Load16U(mem_i16(8)));
      ctx.emit(Instruction::I32Eqz);
      ctx.emit(Instruction::I32And);
      ctx.emit(Instruction::LocalGet(ev));
      ctx.emit(Instruction::I32Load8U(mem_u8(10)));
      ctx.emit(Instruction::I32Eqz);
      ctx.emit(Instruction::I32And);
      ctx.emit(Instruction::LocalSet(ok_flag));

      ctx.emit(Instruction::LocalGet(hdr));
      ctx.emit(Instruction::Call(FN_FREE));

      ctx.emit(Instruction::I32Const(res_layout.total_bytes));
      ctx.emit(Instruction::Call(FN_ALLOC));
      ctx.emit(Instruction::LocalTee(res_ptr));
      ctx.emit(Instruction::I32Const(1));
      ctx.emit(Instruction::I32Store(mem_i32(0)));
      ctx.emit(Instruction::LocalGet(res_ptr));
      ctx.emit(Instruction::I32Const(res_layout.kind_and_size));
      ctx.emit(Instruction::I32Store(mem_i32(4)));
      ctx.emit(Instruction::LocalGet(ok_flag));
      ctx.emit(Instruction::If(BlockType::Empty));
      ctx.emit(Instruction::LocalGet(err_loc));
      ctx.emit(Instruction::Call(FN_RC_DROP));
      ctx.emit(Instruction::LocalGet(res_ptr));
      ctx.emit(Instruction::I32Const(ok_idx));
      ctx.emit(Instruction::I32Store(mem_i32(8)));
      ctx.emit(Instruction::LocalGet(res_ptr));
      ctx.emit(Instruction::I32Const(0));
      ctx.emit(Instruction::I32Store(mem_i32(16)));
      ctx.emit(Instruction::Else);
      ctx.emit(Instruction::LocalGet(res_ptr));
      ctx.emit(Instruction::I32Const(err_idx));
      ctx.emit(Instruction::I32Store(mem_i32(8)));
      ctx.emit(Instruction::LocalGet(res_ptr));
      ctx.emit(Instruction::LocalGet(err_loc));
      ctx.emit(Instruction::I32Store(mem_i32(16)));
      ctx.emit(Instruction::End);
      ctx.emit(Instruction::LocalGet(res_ptr));
    }
    ctx.emit(Instruction::End);
  }
  ctx.emit(Instruction::End);
  Ok(())
}

pub(super) fn require_wasi_clock_or_random_capability(
  owner: &str,
  op: &str,
  options: &PerceusWasmOptions,
) -> Result<(), PerceusCodegenError> {
  if !options.wasi {
    return Err(PerceusCodegenError::new(
      owner,
      format!("E_WASM_CAPABILITY: `{op}` requires `calcit wasi --perceus` and is unavailable on freestanding `calcit wasm`"),
    ));
  }
  if options.world == WasiWorld::Realtime {
    return Err(PerceusCodegenError::new(
      owner,
      format!(
        "E_WASI_REALTIME_CAPABILITY: `{op}` is not supported in `--world realtime` (`{}`)",
        crate::realtime_server::MODULE
      ),
    ));
  }
  if options.world == WasiWorld::Http && options.boundary != WasmBoundary::Component {
    return Err(PerceusCodegenError::new(
      owner,
      format!("E_WASI_HTTP_CAPABILITY: `{op}` in `--world http` requires `--boundary component`"),
    ));
  }
  Ok(())
}

const PERCEUS_WASI_CLOCK_SCRATCH: i32 = 32;

fn emit_wasi_clock_ms_expr(ctx: &mut PerceusWasmCtx<'_>, clock_id: i32) -> Result<(), PerceusCodegenError> {
  if ctx.boundary == WasmBoundary::Component {
    if ctx.component.world == WasiWorld::Http {
      if clock_id == 1 {
        let now_idx = ctx.component.imp("wasi:clocks/monotonic-clock@0.2.12", "now");
        ctx.emit_raw(Instruction::Call(now_idx));
        ctx.emit(Instruction::F64ConvertI64U);
        ctx.emit(Instruction::F64Const(Ieee64::from(1_000_000.0)));
        ctx.emit(Instruction::F64Div);
        return Ok(());
      }
      let now_idx = ctx.component.imp("wasi:clocks/wall-clock@0.2.12", "now");
      ctx.emit(Instruction::I32Const(PERCEUS_WASI_CLOCK_SCRATCH));
      ctx.emit_raw(Instruction::Call(now_idx));
      ctx.emit(Instruction::I32Const(PERCEUS_WASI_CLOCK_SCRATCH));
      ctx.emit(Instruction::I64Load(mem_f64(0)));
      ctx.emit(Instruction::F64ConvertI64U);
      ctx.emit(Instruction::F64Const(Ieee64::from(1000.0)));
      ctx.emit(Instruction::F64Mul);
      ctx.emit(Instruction::I32Const(PERCEUS_WASI_CLOCK_SCRATCH));
      ctx.emit(Instruction::I32Load(mem_i32(8)));
      ctx.emit(Instruction::F64ConvertI32U);
      ctx.emit(Instruction::F64Const(Ieee64::from(1_000_000.0)));
      ctx.emit(Instruction::F64Div);
      ctx.emit(Instruction::F64Add);
      return Ok(());
    }
    if clock_id == 1 {
      let now_idx = ctx.component.imp("wasi:clocks/monotonic-clock@0.3.1", "now");
      ctx.emit_raw(Instruction::Call(now_idx));
      ctx.emit(Instruction::F64ConvertI64U);
      ctx.emit(Instruction::F64Const(Ieee64::from(1_000_000.0)));
      ctx.emit(Instruction::F64Div);
      return Ok(());
    }
    let now_idx = ctx.component.imp("wasi:clocks/system-clock@0.3.1", "now");
    ctx.emit(Instruction::I32Const(PERCEUS_WASI_CLOCK_SCRATCH));
    ctx.emit_raw(Instruction::Call(now_idx));
    ctx.emit(Instruction::I32Const(PERCEUS_WASI_CLOCK_SCRATCH));
    ctx.emit(Instruction::I64Load(mem_f64(0)));
    ctx.emit(Instruction::F64ConvertI64S);
    ctx.emit(Instruction::F64Const(Ieee64::from(1000.0)));
    ctx.emit(Instruction::F64Mul);
    ctx.emit(Instruction::I32Const(PERCEUS_WASI_CLOCK_SCRATCH));
    ctx.emit(Instruction::I32Load(mem_i32(8)));
    ctx.emit(Instruction::F64ConvertI32U);
    ctx.emit(Instruction::F64Const(Ieee64::from(1_000_000.0)));
    ctx.emit(Instruction::F64Div);
    ctx.emit(Instruction::F64Add);
    return Ok(());
  }

  let clock_idx = ctx.component.preview1_clock_idx.expect("preview1 clock_time_get import");
  ctx.emit(Instruction::I32Const(clock_id));
  ctx.emit(Instruction::I64Const(1_000_000));
  ctx.emit(Instruction::I32Const(PERCEUS_WASI_CLOCK_SCRATCH));
  ctx.emit_raw(Instruction::Call(clock_idx));
  ctx.emit(Instruction::If(BlockType::Empty));
  ctx.emit(Instruction::Unreachable);
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::I32Const(PERCEUS_WASI_CLOCK_SCRATCH));
  ctx.emit(Instruction::I64Load(mem_f64(0)));
  ctx.emit(Instruction::F64ConvertI64U);
  ctx.emit(Instruction::F64Const(Ieee64::from(1_000_000.0)));
  ctx.emit(Instruction::F64Div);
  Ok(())
}

fn emit_wasi_public_secure_random_bytes_expr(ctx: &mut PerceusWasmCtx<'_>, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
  ctx.expect_arity("secure-random-bytes", args, 1)?;
  let size_loc = ctx.alloc_local(ValType::F64);
  ctx.emit_expr(&args[0])?;
  ctx.emit(Instruction::LocalSet(size_loc));

  let res_layout = ctx
    .component
    .res_buffer_string_layout
    .as_ref()
    .expect("Result<Buffer, String> layout")
    .clone();
  let err_idx = res_layout.resolve_variant_index(&EdnTag::new("err"), None).unwrap_or(1) as i32;

  ctx.emit(Instruction::LocalGet(size_loc));
  ctx.emit(Instruction::LocalGet(size_loc));
  ctx.emit(Instruction::F64Trunc);
  ctx.emit(Instruction::F64Ne);
  ctx.emit(Instruction::LocalGet(size_loc));
  ctx.emit(Instruction::F64Const(Ieee64::from(0.0)));
  ctx.emit(Instruction::F64Lt);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::LocalGet(size_loc));
  ctx.emit(Instruction::F64Const(Ieee64::from(65_536.0)));
  ctx.emit(Instruction::F64Gt);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::If(BlockType::Result(ValType::I32)));
  {
    let (ra, rl) = ctx
      .registry
      .lookup_string(b"secure-random-bytes expected an integer byte count in 0..65536");
    let err_str = ctx.alloc_local(ValType::I32);
    let res_ptr = ctx.alloc_local(ValType::I32);
    ctx.emit(Instruction::I32Const(ra));
    ctx.emit(Instruction::I32Const(rl));
    ctx.emit(Instruction::Call(crate::perceus_codegen::FN_STR_FROM_RODATA));
    ctx.emit(Instruction::LocalSet(err_str));
    ctx.emit(Instruction::I32Const(res_layout.total_bytes));
    ctx.emit(Instruction::Call(FN_ALLOC));
    ctx.emit(Instruction::LocalTee(res_ptr));
    ctx.emit(Instruction::I32Const(res_layout.kind_and_size));
    ctx.emit(Instruction::I32Store(mem_i32(4)));
    ctx.emit(Instruction::LocalGet(res_ptr));
    ctx.emit(Instruction::I32Const(err_idx));
    ctx.emit(Instruction::I32Store(mem_i32(8)));
    ctx.emit(Instruction::LocalGet(res_ptr));
    ctx.emit(Instruction::LocalGet(err_str));
    ctx.emit(Instruction::I32Store(mem_i32(16)));
    ctx.emit(Instruction::LocalGet(res_ptr));
  }
  ctx.emit(Instruction::Else);
  {
    let (ha, hl) = ctx.registry.lookup_string(b"secure-random-bytes failed");
    let err_loc = ctx.alloc_local(ValType::I32);
    ctx.emit(Instruction::I32Const(ha));
    ctx.emit(Instruction::I32Const(hl));
    ctx.emit(Instruction::Call(crate::perceus_codegen::FN_STR_FROM_RODATA));
    ctx.emit(Instruction::LocalSet(err_loc));
    emit_wasi_secure_random_bytes_from_locals(ctx, size_loc, err_loc)?;
  }
  ctx.emit(Instruction::End);
  Ok(())
}

fn emit_wasi_secure_random_bytes_expr(ctx: &mut PerceusWasmCtx<'_>, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
  ctx.expect_arity("&secure-random-bytes", args, 3)?;
  // Arg 0 is EnumDef prototype (`UnboxedScalar`, drop).
  ctx.emit_expr(&args[0])?;
  ctx.emit(Instruction::Drop);
  let size_loc = ctx.alloc_local(ValType::F64);
  ctx.emit_expr(&args[1])?;
  ctx.emit(Instruction::LocalSet(size_loc));
  let err_loc = ctx.alloc_local(ValType::I32);
  ctx.emit_expr(&args[2])?;
  ctx.emit(Instruction::LocalSet(err_loc));
  emit_wasi_secure_random_bytes_from_locals(ctx, size_loc, err_loc)
}

fn emit_wasi_secure_random_bytes_from_locals(
  ctx: &mut PerceusWasmCtx<'_>,
  size_loc: u32,
  err_loc: u32,
) -> Result<(), PerceusCodegenError> {
  if ctx.boundary == WasmBoundary::Component {
    let fn_idx = ctx.component.fn_wasi_random_bytes.expect("fn_wasi_random_bytes");
    ctx.emit(Instruction::LocalGet(size_loc));
    ctx.emit(Instruction::LocalGet(err_loc));
    ctx.emit_raw(Instruction::Call(fn_idx));
    return Ok(());
  }

  let rand_idx = ctx.component.preview1_random_idx.expect("preview1 random_get import");
  let res_layout = ctx
    .component
    .res_buffer_string_layout
    .as_ref()
    .expect("Result<Buffer, String> layout")
    .clone();
  let ok_idx = res_layout.resolve_variant_index(&EdnTag::new("ok"), None).unwrap_or(0) as i32;
  let err_idx = res_layout.resolve_variant_index(&EdnTag::new("err"), None).unwrap_or(1) as i32;

  ctx.emit(Instruction::LocalGet(size_loc));
  ctx.emit(Instruction::LocalGet(size_loc));
  ctx.emit(Instruction::F64Trunc);
  ctx.emit(Instruction::F64Ne);
  ctx.emit(Instruction::LocalGet(size_loc));
  ctx.emit(Instruction::F64Const(Ieee64::from(0.0)));
  ctx.emit(Instruction::F64Lt);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::LocalGet(size_loc));
  ctx.emit(Instruction::F64Const(Ieee64::from(65_536.0)));
  ctx.emit(Instruction::F64Gt);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::If(BlockType::Result(ValType::I32)));
  {
    let res_ptr = ctx.alloc_local(ValType::I32);
    ctx.emit(Instruction::I32Const(res_layout.total_bytes));
    ctx.emit(Instruction::Call(FN_ALLOC));
    ctx.emit(Instruction::LocalTee(res_ptr));
    ctx.emit(Instruction::I32Const(res_layout.kind_and_size));
    ctx.emit(Instruction::I32Store(mem_i32(4)));
    ctx.emit(Instruction::LocalGet(res_ptr));
    ctx.emit(Instruction::I32Const(err_idx));
    ctx.emit(Instruction::I32Store(mem_i32(8)));
    ctx.emit(Instruction::LocalGet(res_ptr));
    ctx.emit(Instruction::LocalGet(err_loc));
    ctx.emit(Instruction::I32Store(mem_i32(16)));
    ctx.emit(Instruction::LocalGet(res_ptr));
  }
  ctx.emit(Instruction::Else);
  {
    let size_i32 = ctx.alloc_local(ValType::I32);
    let aligned = ctx.alloc_local(ValType::I32);
    let buf_ptr = ctx.alloc_local(ValType::I32);
    let res_ptr = ctx.alloc_local(ValType::I32);
    ctx.emit(Instruction::LocalGet(size_loc));
    ctx.emit(Instruction::I32TruncF64U);
    ctx.emit(Instruction::LocalTee(size_i32));
    ctx.emit(Instruction::I32Const(19));
    ctx.emit(Instruction::I32Add);
    ctx.emit(Instruction::I32Const(-8));
    ctx.emit(Instruction::I32And);
    ctx.emit(Instruction::LocalTee(aligned));
    ctx.emit(Instruction::Call(FN_ALLOC));
    ctx.emit(Instruction::LocalTee(buf_ptr));
    ctx.emit(Instruction::LocalGet(aligned));
    ctx.emit(Instruction::I32Const(crate::perceus_codegen::LARGE_BLOCK_SIZE_TAG));
    ctx.emit(Instruction::LocalGet(aligned));
    ctx.emit(Instruction::I32Const(crate::perceus_codegen::FREE_LIST_MAX_BYTES));
    ctx.emit(Instruction::I32LtU);
    ctx.emit(Instruction::Select);
    ctx.emit(Instruction::I32Const(16));
    ctx.emit(Instruction::I32Shl);
    ctx.emit(Instruction::I32Const(DESC_BUFFER));
    ctx.emit(Instruction::I32Or);
    ctx.emit(Instruction::I32Store(mem_i32(4)));
    ctx.emit(Instruction::LocalGet(buf_ptr));
    ctx.emit(Instruction::LocalGet(size_i32));
    ctx.emit(Instruction::I32Store(mem_i32(8)));

    ctx.emit(Instruction::LocalGet(buf_ptr));
    ctx.emit(Instruction::I32Const(12));
    ctx.emit(Instruction::I32Add);
    ctx.emit(Instruction::LocalGet(size_i32));
    ctx.emit_raw(Instruction::Call(rand_idx));
    ctx.emit(Instruction::I32Eqz);
    ctx.emit(Instruction::If(BlockType::Result(ValType::I32)));
    {
      ctx.emit(Instruction::LocalGet(err_loc));
      ctx.emit(Instruction::Call(FN_RC_DROP));
      ctx.emit(Instruction::I32Const(res_layout.total_bytes));
      ctx.emit(Instruction::Call(FN_ALLOC));
      ctx.emit(Instruction::LocalTee(res_ptr));
      ctx.emit(Instruction::I32Const(res_layout.kind_and_size));
      ctx.emit(Instruction::I32Store(mem_i32(4)));
      ctx.emit(Instruction::LocalGet(res_ptr));
      ctx.emit(Instruction::I32Const(ok_idx));
      ctx.emit(Instruction::I32Store(mem_i32(8)));
      ctx.emit(Instruction::LocalGet(res_ptr));
      ctx.emit(Instruction::LocalGet(buf_ptr));
      ctx.emit(Instruction::I32Store(mem_i32(16)));
      ctx.emit(Instruction::LocalGet(res_ptr));
    }
    ctx.emit(Instruction::Else);
    {
      ctx.emit(Instruction::LocalGet(buf_ptr));
      ctx.emit(Instruction::Call(FN_RC_DROP));
      ctx.emit(Instruction::I32Const(res_layout.total_bytes));
      ctx.emit(Instruction::Call(FN_ALLOC));
      ctx.emit(Instruction::LocalTee(res_ptr));
      ctx.emit(Instruction::I32Const(res_layout.kind_and_size));
      ctx.emit(Instruction::I32Store(mem_i32(4)));
      ctx.emit(Instruction::LocalGet(res_ptr));
      ctx.emit(Instruction::I32Const(err_idx));
      ctx.emit(Instruction::I32Store(mem_i32(8)));
      ctx.emit(Instruction::LocalGet(res_ptr));
      ctx.emit(Instruction::LocalGet(err_loc));
      ctx.emit(Instruction::I32Store(mem_i32(16)));
      ctx.emit(Instruction::LocalGet(res_ptr));
    }
    ctx.emit(Instruction::End);
  }
  ctx.emit(Instruction::End);
  Ok(())
}

fn extract_perceus_const_f64(expr: &PerceusExpr) -> Option<f64> {
  match &expr.kind {
    PerceusExprKind::Dup { body, .. } | PerceusExprKind::Drop { body, .. } | PerceusExprKind::DropReuse { body, .. } => {
      extract_perceus_const_f64(body)
    }
    PerceusExprKind::Literal(calcit_core::typed_ir::TypedLiteral::Number(n)) => Some(*n),
    PerceusExprKind::CallProc {
      proc: CalcitProc::NativeMinus,
      args,
    } if args.len() == 2 => {
      let lhs = extract_perceus_const_f64(&args[0])?;
      let rhs = extract_perceus_const_f64(&args[1])?;
      Some(lhs - rhs)
    }
    _ => None,
  }
}

fn validate_stream_bound_perceus_literal(owner: &str, expr: &PerceusExpr, path: &str) -> Result<Option<u32>, PerceusCodegenError> {
  let Some(n) = extract_perceus_const_f64(expr) else {
    return Ok(None);
  };
  if !n.is_finite() || n.fract() != 0.0 || n <= 0.0 || n > i32::MAX as f64 {
    return Err(PerceusCodegenError::new(
      owner,
      format!(
        "E_COMPONENT_STREAM_LITERAL_BOUND: `{path}` must be a positive integer literal no greater than {}",
        i32::MAX
      ),
    ));
  }
  Ok(Some(n as u32))
}

fn unwrap_perceus_rc_wrappers(mut expr: &PerceusExpr) -> &PerceusExpr {
  while let PerceusExprKind::Dup { body, .. } | PerceusExprKind::Drop { body, .. } | PerceusExprKind::DropReuse { body, .. } =
    &expr.kind
  {
    expr = body.as_ref();
  }
  expr
}

pub(super) fn extract_perceus_stream_consumer(
  owner: &str,
  pf: &PerceusFn,
  is_async: bool,
  base_symbol: &str,
  result_cabi: &CabiType,
  program: &PerceusProgram,
) -> Result<Option<CabiStreamConsumer>, PerceusCodegenError> {
  let stream_params: Vec<usize> = pf
    .params
    .iter()
    .enumerate()
    .filter(|(_, p)| is_nominal_core_type(p.ty.as_ref(), "calcit.core/ReadableByteStream"))
    .map(|(i, _)| i)
    .collect();
  if stream_params.is_empty() {
    return Ok(None);
  }
  if stream_params.len() != 1 || pf.params.len() != 1 || pf.rest_param.is_some() {
    return Err(PerceusCodegenError::new(
      owner,
      format!("E_COMPONENT_STREAM_PARAMETER_COUNT: `{owner}` first slice requires ReadableByteStream to be the only parameter"),
    ));
  }
  if !is_async {
    return Err(PerceusCodegenError::new(
      owner,
      format!("E_COMPONENT_STREAM_REQUIRES_ASYNC: `{owner}` must use an async function schema"),
    ));
  }
  let [body_expr] = pf.body.as_slice() else {
    return Err(PerceusCodegenError::new(
      owner,
      format!(
        "E_COMPONENT_STREAM_CONSUMER_SHAPE: `{owner}` must contain exactly one `consume-readable-byte-stream stream max-total-bytes max-chunk-bytes on-chunk` expression"
      ),
    ));
  };
  let inner_body = unwrap_perceus_rc_wrappers(body_expr);
  let PerceusExprKind::CallDirect {
    callee_ns,
    callee_def,
    args,
  } = &inner_body.kind
  else {
    return Err(PerceusCodegenError::new(
      owner,
      format!("E_COMPONENT_STREAM_CONSUMER_SHAPE: `{owner}` must delegate its stream parameter to `consume-readable-byte-stream`"),
    ));
  };
  if callee_ns.as_ref() != "calcit.core" || callee_def.as_ref() != "consume-readable-byte-stream" || args.len() != 4 {
    return Err(PerceusCodegenError::new(
      owner,
      format!("E_COMPONENT_STREAM_CONSUMER_SHAPE: `{owner}` must call `consume-readable-byte-stream` with four arguments"),
    ));
  }
  let stream_arg = unwrap_perceus_rc_wrappers(&args[0]);
  let param0 = &pf.params[0];
  if !matches!(&stream_arg.kind, PerceusExprKind::Local { sym, idx } if *sym == param0.sym && *idx == param0.idx) {
    return Err(PerceusCodegenError::new(
      owner,
      format!(
        "E_COMPONENT_STREAM_PARAMETER: `{owner}` must pass its ReadableByteStream parameter directly without storing, copying, or wrapping it"
      ),
    ));
  }
  let max_total_bytes = validate_stream_bound_perceus_literal(owner, &args[1], "consume-readable-byte-stream.max-total-bytes")?
    .filter(|&n| n > 0)
    .ok_or_else(|| {
      PerceusCodegenError::new(
        owner,
        format!("E_COMPONENT_STREAM_BOUND: `{owner}` max-total-bytes must be a positive integer literal"),
      )
    })?;
  let max_chunk_bytes = validate_stream_bound_perceus_literal(owner, &args[2], "consume-readable-byte-stream.max-chunk-bytes")?
    .filter(|&n| n > 0)
    .ok_or_else(|| {
      PerceusCodegenError::new(
        owner,
        format!("E_COMPONENT_STREAM_BOUND: `{owner}` max-chunk-bytes must be a positive integer literal"),
      )
    })?;
  if max_chunk_bytes > max_total_bytes {
    return Err(PerceusCodegenError::new(
      owner,
      format!(
        "E_COMPONENT_STREAM_BOUND_ORDER: `{owner}` max-chunk-bytes ({max_chunk_bytes}) cannot exceed max-total-bytes ({max_total_bytes})"
      ),
    ));
  }
  let handler_arg = unwrap_perceus_rc_wrappers(&args[3]);
  let (handler_ns, handler_def) = match &handler_arg.kind {
    PerceusExprKind::GlobalRef { ns, def, .. } => (ns.to_string(), def.to_string()),
    PerceusExprKind::Lambda { captures, func } if captures.is_empty() && func.body.len() == 1 => {
      let body = unwrap_perceus_rc_wrappers(&func.body[0]);
      match &body.kind {
        PerceusExprKind::CallDirect {
          callee_ns,
          callee_def,
          args: call_args,
        } if func.params.len() == 1
          && call_args.len() == 1
          && matches!(
            &unwrap_perceus_rc_wrappers(&call_args[0]).kind,
            PerceusExprKind::Local { sym, idx } if *sym == func.params[0].sym && *idx == func.params[0].idx
          ) =>
        {
          (callee_ns.to_string(), callee_def.to_string())
        }
        _ => {
          return Err(PerceusCodegenError::new(
            owner,
            format!("E_COMPONENT_STREAM_HANDLER: `{owner}` requires a top-level `(Buffer) -> Bool` handler"),
          ));
        }
      }
    }
    _ => {
      return Err(PerceusCodegenError::new(
        owner,
        format!(
          "E_COMPONENT_STREAM_HANDLER: `{owner}` requires a top-level `(Buffer) -> Bool` handler; inline or dynamic callbacks are not supported"
        ),
      ));
    }
  };
  let h_def = program
    .modules
    .get(handler_ns.as_str())
    .and_then(|m| m.defs.get(handler_def.as_str()))
    .ok_or_else(|| {
      PerceusCodegenError::new(
        owner,
        format!("E_COMPONENT_STREAM_HANDLER: `{owner}` cannot resolve handler `{handler_ns}/{handler_def}`"),
      )
    })?;
  let PerceusDefKind::Function(h_pf) = &h_def.kind else {
    return Err(PerceusCodegenError::new(
      owner,
      format!("E_COMPONENT_STREAM_HANDLER: `{handler_ns}/{handler_def}` must declare a `(Buffer) -> Bool` function schema"),
    ));
  };
  let h_is_async = h_def.schema.resolve_to_fn().is_some_and(|s| s.is_async_invocation());
  let h_has_generics = h_def.schema.resolve_to_fn().is_some_and(|s| !s.generics.is_empty());
  let h_param_clean = h_pf
    .params
    .first()
    .map(|p| unwrap_schema_alias(p.ty.as_ref()).unwrap_or_else(|| p.ty.clone()));
  let h_ret_clean = unwrap_schema_alias(h_pf.return_ty.as_ref()).unwrap_or_else(|| h_pf.return_ty.clone());
  if h_is_async
    || h_has_generics
    || h_pf.rest_param.is_some()
    || h_pf.params.len() != 1
    || !matches!(h_param_clean.as_deref(), Some(CalcitTypeAnnotation::Buffer))
    || !matches!(h_ret_clean.as_ref(), CalcitTypeAnnotation::Bool)
  {
    return Err(PerceusCodegenError::new(
      owner,
      format!(
        "E_COMPONENT_STREAM_HANDLER: `{handler_ns}/{handler_def}` must be a synchronous, monomorphic `(Buffer) -> Bool` function"
      ),
    ));
  }
  let CabiType::Result(ok_ty, err_ty) = result_cabi else {
    return Err(PerceusCodegenError::new(
      owner,
      format!("E_COMPONENT_STREAM_RESULT: `{owner}` must return `Result<Unit, E>`"),
    ));
  };
  if !matches!(ok_ty.as_ref(), CabiType::Unit) {
    return Err(PerceusCodegenError::new(
      owner,
      format!("E_COMPONENT_STREAM_RESULT: `{owner}` ok result must be `Unit`"),
    ));
  }
  let CabiType::Enum { wit_variants, .. } = err_ty.as_ref() else {
    return Err(PerceusCodegenError::new(
      owner,
      format!("E_COMPONENT_STREAM_RESULT: `{owner}` error type must be an enum defining `:total-limit`"),
    ));
  };
  let total_limit_variant = wit_variants
    .iter()
    .position(|(tag, payloads)| tag.ref_str() == "total-limit" && payloads.is_empty())
    .map(|idx| idx as u32)
    .ok_or_else(|| {
      PerceusCodegenError::new(
        owner,
        format!("E_COMPONENT_STREAM_RESULT: `{owner}` error enum must define a payload-free `:total-limit` variant"),
      )
    })?;
  Ok(Some(CabiStreamConsumer {
    max_total_bytes,
    max_chunk_bytes,
    handler_ns,
    handler_def,
    total_limit_variant,
    stream_read_idx: 0,
    stream_cancel_read_idx: 0,
    stream_drop_readable_idx: 0,
    step_func_idx: 0,
    callback_func_idx: 0,
    callback_symbol: format!("[callback][async-lift]{base_symbol}"),
  }))
}

pub(super) fn validate_consume_stream_call_static(
  owner: &str,
  args: &[PerceusExpr],
  options: &PerceusWasmOptions,
  plan: &ComponentModulePlan,
) -> Result<(), PerceusCodegenError> {
  if plan.is_scoped_stream_export(owner) {
    return Ok(());
  }
  if options.wasi && options.boundary == WasmBoundary::Component && options.world == WasiWorld::Http {
    if !plan.is_http_streaming {
      return Err(PerceusCodegenError::new(
        owner,
        "E_WASI_HTTP_CAPABILITY: `consume-readable-byte-stream` in `--world http` requires a streaming handler schema `Fn HttpRequest ReadableByteStream (-> (Result HttpResponse String))`",
      ));
    }
    if args.len() != 4 {
      return Err(PerceusCodegenError::new(
        owner,
        format!(
          "E_WASI_HTTP_CAPABILITY: `consume-readable-byte-stream` expects 4 arguments (stream, max-total-bytes, max-chunk-bytes, on-chunk), got {}",
          args.len()
        ),
      ));
    }
    let max_total_lit = validate_stream_bound_perceus_literal(owner, &args[1], "consume-readable-byte-stream.max-total-bytes")?;
    let max_chunk_lit = validate_stream_bound_perceus_literal(owner, &args[2], "consume-readable-byte-stream.max-chunk-bytes")?;
    if let (Some(max_total), Some(max_chunk)) = (max_total_lit, max_chunk_lit)
      && max_chunk > max_total
    {
      return Err(PerceusCodegenError::new(
        owner,
        format!(
          "E_COMPONENT_STREAM_BOUND_ORDER: `consume-readable-byte-stream` max-chunk-bytes ({max_chunk}) cannot exceed max-total-bytes ({max_total})"
        ),
      ));
    }
    return Ok(());
  }
  if options.wasi && options.world == WasiWorld::Realtime {
    return Err(PerceusCodegenError::new(
      owner,
      format!(
        "E_WASI_REALTIME_CAPABILITY: `consume-readable-byte-stream` is not supported in `--world realtime` (`{}`)",
        crate::realtime_server::MODULE
      ),
    ));
  }
  Err(PerceusCodegenError::new(
    owner,
    "E_WASM_CAPABILITY: `consume-readable-byte-stream` is only supported in `calcit wasi --world http` streaming handlers or scoped async Component exports",
  ))
}

fn emit_wasi_http_consume_stream_expr(ctx: &mut PerceusWasmCtx<'_>, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
  if ctx.component.is_scoped_stream_export(ctx.owner) {
    ctx.emit(Instruction::Unreachable);
    ctx.emit(Instruction::I32Const(0));
    return Ok(());
  }
  let Some(sg) = ctx.component.http_stream_globals else {
    return Err(PerceusCodegenError::new(
      ctx.owner,
      "E_WASI_HTTP_CAPABILITY: `consume-readable-byte-stream` in `--world http` requires a streaming handler schema `Fn HttpRequest ReadableByteStream (-> (Result HttpResponse String))`",
    ));
  };
  if args.len() != 4 {
    return Err(PerceusCodegenError::new(
      ctx.owner,
      format!(
        "E_WASI_HTTP_CAPABILITY: `consume-readable-byte-stream` expects 4 arguments (stream, max-total-bytes, max-chunk-bytes, on-chunk), got {}",
        args.len()
      ),
    ));
  }
  let max_total_lit = validate_stream_bound_perceus_literal(ctx.owner, &args[1], "consume-readable-byte-stream.max-total-bytes")?;
  let max_chunk_lit = validate_stream_bound_perceus_literal(ctx.owner, &args[2], "consume-readable-byte-stream.max-chunk-bytes")?;
  if let (Some(max_total), Some(max_chunk)) = (max_total_lit, max_chunk_lit)
    && max_chunk > max_total
  {
    return Err(PerceusCodegenError::new(
      ctx.owner,
      format!(
        "E_COMPONENT_STREAM_BOUND_ORDER: `consume-readable-byte-stream` max-chunk-bytes ({max_chunk}) cannot exceed max-total-bytes ({max_total})"
      ),
    ));
  }

  let ht = "wasi:http/types@0.2.12";
  let io_s = "wasi:io/streams@0.2.12";
  let io_e = "wasi:io/error@0.2.12";
  let in_stream_read = ctx.component.imp(io_s, "[method]input-stream.blocking-read");
  let in_stream_drop = ctx.component.imp(io_s, "[resource-drop]input-stream");
  let in_body_drop = ctx.component.imp(ht, "[resource-drop]incoming-body");
  let error_drop = ctx.component.imp(io_e, "[resource-drop]error");
  let realloc_idx = ctx.component.fn_cabi_realloc.expect("cabi_realloc");
  let free_idx = ctx.component.fn_cabi_free.expect("cabi_free");
  let buf_copy_idx = ctx.component.fn_buf_from_cabi.expect("buf_from_cabi");

  let sce_layout = ctx
    .component
    .stream_consume_error_layout
    .as_ref()
    .expect("StreamConsumeError layout")
    .clone();
  let res_layout = ctx
    .component
    .res_unit_stream_err_layout
    .as_ref()
    .expect("Result<Unit, StreamConsumeError> layout")
    .clone();

  let stream_ptr = ctx.alloc_local(ValType::I32);
  let max_total_f64 = ctx.alloc_local(ValType::F64);
  let max_chunk_f64 = ctx.alloc_local(ValType::F64);
  let on_chunk_ptr = ctx.alloc_local(ValType::I32);

  // Evaluate arguments left-to-right before validation or early traps.
  ctx.emit_expr(&args[0])?;
  ctx.emit(Instruction::LocalSet(stream_ptr));
  ctx.emit_expr(&args[1])?;
  ctx.emit(Instruction::LocalSet(max_total_f64));
  ctx.emit_expr(&args[2])?;
  ctx.emit(Instruction::LocalSet(max_chunk_f64));
  ctx.emit_expr(&args[3])?;
  ctx.emit(Instruction::LocalSet(on_chunk_ptr));

  let max_total_i32 = ctx.alloc_local(ValType::I32);
  let max_chunk_i32 = ctx.alloc_local(ValType::I32);
  for (f_loc, i_loc) in [(max_total_f64, max_total_i32), (max_chunk_f64, max_chunk_i32)] {
    ctx.emit(Instruction::LocalGet(f_loc));
    ctx.emit(Instruction::LocalGet(f_loc));
    ctx.emit(Instruction::F64Floor);
    ctx.emit(Instruction::F64Ne);
    ctx.emit(Instruction::LocalGet(f_loc));
    ctx.emit(Instruction::F64Const(Ieee64::from(1.0)));
    ctx.emit(Instruction::F64Lt);
    ctx.emit(Instruction::I32Or);
    ctx.emit(Instruction::LocalGet(f_loc));
    ctx.emit(Instruction::F64Const(Ieee64::from(i32::MAX as f64)));
    ctx.emit(Instruction::F64Gt);
    ctx.emit(Instruction::I32Or);
    ctx.emit(Instruction::If(BlockType::Empty));
    ctx.emit(Instruction::Unreachable);
    ctx.emit(Instruction::End);
    ctx.emit(Instruction::LocalGet(f_loc));
    ctx.emit(Instruction::I32TruncF64U);
    ctx.emit(Instruction::LocalSet(i_loc));
  }
  ctx.emit(Instruction::LocalGet(max_chunk_i32));
  ctx.emit(Instruction::LocalGet(max_total_i32));
  ctx.emit(Instruction::I32GtU);
  ctx.emit(Instruction::LocalGet(stream_ptr));
  ctx.emit(Instruction::I32Eqz);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::LocalGet(stream_ptr));
  ctx.emit(Instruction::GlobalGet(sg.stream_obj));
  ctx.emit(Instruction::I32Ne);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::If(BlockType::Empty));
  ctx.emit(Instruction::Unreachable);
  ctx.emit(Instruction::End);

  let status_i32 = ctx.alloc_local(ValType::I32);
  let in_stream = ctx.alloc_local(ValType::I32);
  let in_body = ctx.alloc_local(ValType::I32);
  let retptr = ctx.alloc_local(ValType::I32);
  let total_i32 = ctx.alloc_local(ValType::I32);
  let rem_plus_1_i64 = ctx.alloc_local(ValType::I64);
  let read_len_i64 = ctx.alloc_local(ValType::I64);
  let raw_ptr = ctx.alloc_local(ValType::I32);
  let raw_len = ctx.alloc_local(ValType::I32);
  let buf_ptr = ctx.alloc_local(ValType::I32);
  let keep_going_i32 = ctx.alloc_local(ValType::I32);

  let has_func_table = ctx.registry.has_func_table();
  let cb_sig_idx = ctx.intern_sig(vec![ValType::I32, ValType::I32], vec![ValType::I32]);

  ctx.emit(Instruction::I32Const(0));
  ctx.emit(Instruction::LocalSet(status_i32));

  ctx.emit(Instruction::GlobalGet(sg.active));
  ctx.emit(Instruction::If(BlockType::Empty));
  {
    ctx.emit(Instruction::GlobalGet(sg.in_stream));
    ctx.emit(Instruction::LocalSet(in_stream));
    ctx.emit(Instruction::GlobalGet(sg.in_body));
    ctx.emit(Instruction::LocalSet(in_body));
    ctx.emit(Instruction::I32Const(0));
    ctx.emit(Instruction::I32Const(0));
    ctx.emit(Instruction::I32Const(8));
    ctx.emit(Instruction::I32Const(16));
    ctx.emit_raw(Instruction::Call(realloc_idx));
    ctx.emit(Instruction::LocalSet(retptr));
    ctx.emit(Instruction::I32Const(0));
    ctx.emit(Instruction::LocalSet(total_i32));

    ctx.emit(Instruction::Block(BlockType::Empty));
    ctx.emit(Instruction::Loop(BlockType::Empty));
    {
      // read_len = min((max_total - total + 1) as u64, max_chunk as u64)
      ctx.emit(Instruction::LocalGet(max_total_i32));
      ctx.emit(Instruction::I64ExtendI32U);
      ctx.emit(Instruction::LocalGet(total_i32));
      ctx.emit(Instruction::I64ExtendI32U);
      ctx.emit(Instruction::I64Sub);
      ctx.emit(Instruction::I64Const(1));
      ctx.emit(Instruction::I64Add);
      ctx.emit(Instruction::LocalTee(rem_plus_1_i64));
      ctx.emit(Instruction::LocalGet(max_chunk_i32));
      ctx.emit(Instruction::I64ExtendI32U);
      ctx.emit(Instruction::I64LtU);
      ctx.emit(Instruction::If(BlockType::Result(ValType::I64)));
      ctx.emit(Instruction::LocalGet(rem_plus_1_i64));
      ctx.emit(Instruction::Else);
      ctx.emit(Instruction::LocalGet(max_chunk_i32));
      ctx.emit(Instruction::I64ExtendI32U);
      ctx.emit(Instruction::End);
      ctx.emit(Instruction::LocalSet(read_len_i64));

      ctx.emit(Instruction::LocalGet(in_stream));
      ctx.emit(Instruction::LocalGet(read_len_i64));
      ctx.emit(Instruction::LocalGet(retptr));
      ctx.emit_raw(Instruction::Call(in_stream_read));

      ctx.emit(Instruction::LocalGet(retptr));
      ctx.emit(Instruction::I32Load8U(mem_u8(0)));
      ctx.emit(Instruction::I32Eqz);
      ctx.emit(Instruction::If(BlockType::Empty));
      {
        // Ok((raw_ptr, raw_len))
        ctx.emit(Instruction::LocalGet(retptr));
        ctx.emit(Instruction::I32Load(mem_i32(4)));
        ctx.emit(Instruction::LocalSet(raw_ptr));
        ctx.emit(Instruction::LocalGet(retptr));
        ctx.emit(Instruction::I32Load(mem_i32(8)));
        ctx.emit(Instruction::LocalTee(raw_len));
        ctx.emit(Instruction::LocalGet(max_total_i32));
        ctx.emit(Instruction::LocalGet(total_i32));
        ctx.emit(Instruction::I32Sub);
        ctx.emit(Instruction::I32GtU);
        ctx.emit(Instruction::If(BlockType::Empty));
        {
          ctx.emit(Instruction::LocalGet(raw_ptr));
          ctx.emit(Instruction::If(BlockType::Empty));
          ctx.emit(Instruction::LocalGet(raw_ptr));
          ctx.emit(Instruction::LocalGet(raw_len));
          ctx.emit_raw(Instruction::Call(free_idx));
          ctx.emit(Instruction::End);
          ctx.emit(Instruction::I32Const(2));
          ctx.emit(Instruction::LocalSet(status_i32));
          // Depths: 0=If(exceed), 1=If(Ok), 2=Loop, 3=Block
          ctx.emit(Instruction::Br(3));
        }
        ctx.emit(Instruction::End);

        ctx.emit(Instruction::LocalGet(raw_len));
        ctx.emit(Instruction::I32Const(0));
        ctx.emit(Instruction::I32GtU);
        ctx.emit(Instruction::If(BlockType::Empty));
        {
          ctx.emit(Instruction::LocalGet(total_i32));
          ctx.emit(Instruction::LocalGet(raw_len));
          ctx.emit(Instruction::I32Add);
          ctx.emit(Instruction::LocalSet(total_i32));

          // Copy CABI bytes into Perceus `Buffer` (`rc = 1`) and immediately free host CABI buffer.
          ctx.emit(Instruction::LocalGet(raw_ptr));
          ctx.emit(Instruction::LocalGet(raw_len));
          ctx.emit_raw(Instruction::Call(buf_copy_idx));
          ctx.emit(Instruction::LocalSet(buf_ptr));

          ctx.emit(Instruction::LocalGet(raw_ptr));
          ctx.emit(Instruction::If(BlockType::Empty));
          ctx.emit(Instruction::LocalGet(raw_ptr));
          ctx.emit(Instruction::LocalGet(raw_len));
          ctx.emit_raw(Instruction::Call(free_idx));
          ctx.emit(Instruction::End);

          // Invoke `on_chunk(buf_ptr)` (each closure call consumes 1 ref to `on_chunk_ptr` and 1 ref to `buf_ptr`).
          if has_func_table {
            ctx.emit(Instruction::LocalGet(on_chunk_ptr));
            ctx.emit(Instruction::Call(FN_RC_DUP));
            ctx.emit(Instruction::LocalGet(on_chunk_ptr));
            ctx.emit(Instruction::LocalGet(buf_ptr));
            ctx.emit(Instruction::LocalGet(on_chunk_ptr));
            ctx.emit(Instruction::I32Load(mem_i32(8)));
            ctx.emit(Instruction::CallIndirect {
              type_index: cb_sig_idx,
              table_index: 0,
            });
            ctx.emit(Instruction::LocalSet(keep_going_i32));
          } else {
            ctx.emit(Instruction::LocalGet(buf_ptr));
            ctx.emit(Instruction::Call(FN_RC_DROP));
            ctx.emit(Instruction::Unreachable);
          }

          ctx.emit(Instruction::LocalGet(keep_going_i32));
          ctx.emit(Instruction::I32Eqz);
          ctx.emit(Instruction::If(BlockType::Empty));
          {
            ctx.emit(Instruction::I32Const(0));
            ctx.emit(Instruction::LocalSet(status_i32));
            // Depths: 0=If(stop), 1=If(raw_len>0), 2=If(Ok), 3=Loop, 4=Block
            ctx.emit(Instruction::Br(4));
          }
          ctx.emit(Instruction::End);
        }
        ctx.emit(Instruction::Else);
        {
          ctx.emit(Instruction::LocalGet(raw_ptr));
          ctx.emit(Instruction::If(BlockType::Empty));
          ctx.emit(Instruction::LocalGet(raw_ptr));
          ctx.emit(Instruction::I32Const(0));
          ctx.emit_raw(Instruction::Call(free_idx));
          ctx.emit(Instruction::End);
        }
        ctx.emit(Instruction::End);
      }
      ctx.emit(Instruction::Else);
      {
        // Err(stream-error): 0 = last-operation-failed(error), 1 = closed (EOF)
        ctx.emit(Instruction::LocalGet(retptr));
        ctx.emit(Instruction::I32Load8U(mem_u8(4)));
        ctx.emit(Instruction::I32Eqz);
        ctx.emit(Instruction::If(BlockType::Empty));
        ctx.emit(Instruction::LocalGet(retptr));
        ctx.emit(Instruction::I32Load(mem_i32(8)));
        ctx.emit_raw(Instruction::Call(error_drop));
        ctx.emit(Instruction::I32Const(1));
        ctx.emit(Instruction::LocalSet(status_i32));
        ctx.emit(Instruction::End);
        // Depths: 0=If(Ok/Else), 1=Loop, 2=Block
        ctx.emit(Instruction::Br(2));
      }
      ctx.emit(Instruction::End);

      ctx.emit(Instruction::Br(0));
    }
    ctx.emit(Instruction::End);
    ctx.emit(Instruction::End);

    ctx.emit(Instruction::LocalGet(retptr));
    ctx.emit(Instruction::I32Const(16));
    ctx.emit_raw(Instruction::Call(free_idx));

    ctx.emit(Instruction::I32Const(0));
    ctx.emit(Instruction::GlobalSet(sg.active));
    ctx.emit(Instruction::LocalGet(in_stream));
    ctx.emit_raw(Instruction::Call(in_stream_drop));
    ctx.emit(Instruction::LocalGet(in_body));
    ctx.emit_raw(Instruction::Call(in_body_drop));
  }
  ctx.emit(Instruction::End);

  // Drop consumed Perceus heap arguments (`on_chunk_ptr` and `stream_ptr`).
  ctx.emit(Instruction::LocalGet(on_chunk_ptr));
  ctx.emit(Instruction::Call(FN_RC_DROP));
  ctx.emit(Instruction::LocalGet(stream_ptr));
  ctx.emit(Instruction::Call(FN_RC_DROP));

  // Construct `Result<Unit, StreamConsumeError>` (`rc = 1`).
  let res_ok_idx = res_layout.resolve_variant_index(&EdnTag::new("ok"), None).expect("Result :ok") as i32;
  let res_ok_off = EnumLayout::payload_offset(0);
  let res_err_idx = res_layout.resolve_variant_index(&EdnTag::new("err"), None).expect("Result :err") as i32;
  let res_err_off = EnumLayout::payload_offset(0);
  let sce_limit_idx = sce_layout
    .resolve_variant_index(&EdnTag::new("total-limit"), None)
    .expect("StreamConsumeError :total-limit") as i32;

  let res_ptr = ctx.alloc_local(ValType::I32);
  let err_ptr = ctx.alloc_local(ValType::I32);

  ctx.emit(Instruction::LocalGet(status_i32));
  ctx.emit(Instruction::I32Eqz);
  ctx.emit(Instruction::If(BlockType::Result(ValType::I32)));
  {
    ctx.emit(Instruction::I32Const(res_layout.total_bytes));
    ctx.emit(Instruction::Call(FN_ALLOC));
    ctx.emit(Instruction::LocalTee(res_ptr));
    ctx.emit(Instruction::I32Const(1));
    ctx.emit(Instruction::I32Store(mem_i32(0)));
    ctx.emit(Instruction::LocalGet(res_ptr));
    ctx.emit(Instruction::I32Const(res_layout.kind_and_size));
    ctx.emit(Instruction::I32Store(mem_i32(4)));
    ctx.emit(Instruction::LocalGet(res_ptr));
    ctx.emit(Instruction::I32Const(res_ok_idx));
    ctx.emit(Instruction::I32Store(mem_i32(8)));
    ctx.emit(Instruction::LocalGet(res_ptr));
    ctx.emit(Instruction::I32Const(0));
    ctx.emit(Instruction::I32Store(mem_i32(res_ok_off)));
    ctx.emit(Instruction::LocalGet(res_ptr));
  }
  ctx.emit(Instruction::Else);
  {
    ctx.emit(Instruction::LocalGet(status_i32));
    ctx.emit(Instruction::I32Const(2));
    ctx.emit(Instruction::I32Eq);
    ctx.emit(Instruction::If(BlockType::Result(ValType::I32)));
    {
      ctx.emit(Instruction::I32Const(sce_layout.total_bytes));
      ctx.emit(Instruction::Call(FN_ALLOC));
      ctx.emit(Instruction::LocalTee(err_ptr));
      ctx.emit(Instruction::I32Const(1));
      ctx.emit(Instruction::I32Store(mem_i32(0)));
      ctx.emit(Instruction::LocalGet(err_ptr));
      ctx.emit(Instruction::I32Const(sce_layout.kind_and_size));
      ctx.emit(Instruction::I32Store(mem_i32(4)));
      ctx.emit(Instruction::LocalGet(err_ptr));
      ctx.emit(Instruction::I32Const(sce_limit_idx));
      ctx.emit(Instruction::I32Store(mem_i32(8)));

      ctx.emit(Instruction::I32Const(res_layout.total_bytes));
      ctx.emit(Instruction::Call(FN_ALLOC));
      ctx.emit(Instruction::LocalTee(res_ptr));
      ctx.emit(Instruction::I32Const(1));
      ctx.emit(Instruction::I32Store(mem_i32(0)));
      ctx.emit(Instruction::LocalGet(res_ptr));
      ctx.emit(Instruction::I32Const(res_layout.kind_and_size));
      ctx.emit(Instruction::I32Store(mem_i32(4)));
      ctx.emit(Instruction::LocalGet(res_ptr));
      ctx.emit(Instruction::I32Const(res_err_idx));
      ctx.emit(Instruction::I32Store(mem_i32(8)));
      ctx.emit(Instruction::LocalGet(res_ptr));
      ctx.emit(Instruction::LocalGet(err_ptr));
      ctx.emit(Instruction::I32Store(mem_i32(res_err_off)));
      ctx.emit(Instruction::LocalGet(res_ptr));
    }
    ctx.emit(Instruction::Else);
    {
      ctx.emit(Instruction::Unreachable);
    }
    ctx.emit(Instruction::End);
  }
  ctx.emit(Instruction::End);

  Ok(())
}
