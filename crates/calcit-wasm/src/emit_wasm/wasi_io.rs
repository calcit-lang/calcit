use super::*;

/// Emit a call to a host-imported function by name.
pub(super) fn emit_host_call(ctx: &mut WasmGenCtx, name: &str, args: &[Calcit]) -> Result<(), String> {
  let import = core_host_import(name).ok_or_else(|| format!("unknown host import: {name}"))?;
  let expected_arity = import.params.len();
  if args.len() != expected_arity {
    return Err(format!("{name} expects {expected_arity} args, got {}", args.len()));
  }
  for arg in args {
    emit_expr(ctx, arg)?;
  }
  ctx.emit(Instruction::Call(resolve_host_import(ctx, &import.module, &import.name)?));
  Ok(())
}

pub(super) fn emit_wasi_write_string(ctx: &mut WasmGenCtx, fd: i32, ptr: u32) {
  let len = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(ptr));
  ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::LocalSet(len));
  ctx.emit(Instruction::I32Const(fd));
  ctx.emit(Instruction::LocalGet(ptr));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(len));
  ctx.call_rt("__rt_wasi_write_all");
}

pub(super) fn emit_wasi_write_literal(ctx: &mut WasmGenCtx, fd: i32, text: &str) -> Result<(), String> {
  let ptr = *ctx
    .string_pool
    .get(text)
    .ok_or_else(|| format!("internal WASI output literal missing from string pool: {text:?}"))?;
  let ptr_local = ctx.alloc_i32(ptr as i32);
  emit_wasi_write_string(ctx, fd, ptr_local);
  Ok(())
}

/// Read a WASI clock and return milliseconds.
pub(super) fn emit_wasi_clock_ms(ctx: &mut WasmGenCtx, clock_id: i32, proc_name: &str) -> Result<(), String> {
  if ctx.target != WasmTarget::Wasi {
    return Err(format!("E_WASM_CAPABILITY: {proc_name} is unavailable for the core WASM target"));
  }
  if ctx.world == WasiWorld::Realtime {
    return Err(format!(
      "E_WASI_REALTIME_CAPABILITY: `{proc_name}` is not supported in `--world realtime` (`calcit:realtime/realtime`)"
    ));
  }
  if ctx.world == WasiWorld::Http && ctx.boundary != WasmBoundary::Component {
    return Err(format!(
      "E_WASI_HTTP_CAPABILITY: `{proc_name}` in `--world http` requires the Component boundary"
    ));
  }
  if ctx.boundary == WasmBoundary::Component {
    if ctx.world == WasiWorld::Http {
      if clock_id == 1 {
        let now_idx = resolve_host_import(ctx, "wasi:clocks/monotonic-clock@0.2.12", "now")
          .map_err(|_| format!("E_WASI_HTTP_CAPABILITY: `{proc_name}` needs a reachable WASI 0.2.12 clocks effect"))?;
        ctx.emit(Instruction::Call(now_idx));
        ctx.emit(Instruction::F64ConvertI64U);
        ctx.emit(f64_const(1_000_000.0));
        ctx.emit(Instruction::F64Div);
        return Ok(());
      }
      // `0..16` below `HEAP_BASE` is reserved scratch memory and unused by `http_proxy` handlers.
      let now_idx = resolve_host_import(ctx, "wasi:clocks/wall-clock@0.2.12", "now")
        .map_err(|_| format!("E_WASI_HTTP_CAPABILITY: `{proc_name}` needs a reachable WASI 0.2.12 clocks effect"))?;
      ctx.emit(Instruction::I32Const(0));
      ctx.emit(Instruction::Call(now_idx));
      ctx.emit(Instruction::I32Const(0));
      ctx.emit(Instruction::I64Load(mem_arg_f64(0)));
      ctx.emit(Instruction::F64ConvertI64U);
      ctx.emit(f64_const(1000.0));
      ctx.emit(Instruction::F64Mul);
      ctx.emit(Instruction::I32Const(0));
      ctx.emit(Instruction::I32Load(mem_arg_i32(8)));
      ctx.emit(Instruction::F64ConvertI32U);
      ctx.emit(f64_const(1_000_000.0));
      ctx.emit(Instruction::F64Div);
      ctx.emit(Instruction::F64Add);
      return Ok(());
    }
    if clock_id == 1 {
      let now_idx = resolve_host_import(ctx, "wasi:clocks/monotonic-clock@0.3.1", "now")
        .map_err(|_| format!("E_WASI_COMMAND_CAPABILITY: `{proc_name}` needs a reachable WASI 0.3 clocks effect"))?;
      ctx.emit(Instruction::Call(now_idx));
      ctx.emit(Instruction::F64ConvertI64U);
      ctx.emit(f64_const(1_000_000.0));
      ctx.emit(Instruction::F64Div);
      return Ok(());
    }
    let now_idx = resolve_host_import(ctx, "wasi:clocks/system-clock@0.3.1", "now")
      .map_err(|_| format!("E_WASI_COMMAND_CAPABILITY: `{proc_name}` needs a reachable WASI 0.3 clocks effect"))?;
    ctx.emit(Instruction::I32Const(0));
    ctx.emit(Instruction::Call(now_idx));
    ctx.emit(Instruction::I32Const(0));
    ctx.emit(Instruction::I64Load(mem_arg_f64(0)));
    ctx.emit(Instruction::F64ConvertI64S);
    ctx.emit(f64_const(1000.0));
    ctx.emit(Instruction::F64Mul);
    ctx.emit(Instruction::I32Const(0));
    ctx.emit(Instruction::I32Load(mem_arg_i32(8)));
    ctx.emit(Instruction::F64ConvertI32U);
    ctx.emit(f64_const(1_000_000.0));
    ctx.emit(Instruction::F64Div);
    ctx.emit(Instruction::F64Add);
    return Ok(());
  }
  ctx.emit(Instruction::I32Const(clock_id));
  ctx.emit(Instruction::I64Const(1_000_000));
  ctx.emit(Instruction::I32Const(0));
  ctx.emit(Instruction::Call(resolve_host_import(
    ctx,
    "wasi_snapshot_preview1",
    "clock_time_get",
  )?));
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Empty));
  ctx.emit(Instruction::Unreachable);
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::I32Const(0));
  ctx.emit(Instruction::I64Load(mem_arg_f64(0)));
  ctx.emit(Instruction::F64ConvertI64U);
  ctx.emit(f64_const(1_000_000.0));
  ctx.emit(Instruction::F64Div);
  Ok(())
}

/// Lower the typed synchronous wait boundary through `__rt_wasi_wait`.
pub(super) fn emit_wasi_wait_ms(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(3, args, "&wait-ms")?;
  if ctx.target != WasmTarget::Wasi {
    return Err("E_WASM_CAPABILITY: wait-ms is unavailable for the core WASM target".into());
  }
  if ctx.world == WasiWorld::Http {
    return Err(
      "E_WASI_HTTP_CAPABILITY: `&wait-ms` is not supported in `--world http` (`wasi:http/proxy`); only HTTP incoming requests, response building, and stdio logging are available"
        .into(),
    );
  }
  if ctx.world == WasiWorld::Realtime {
    return Err("E_WASI_REALTIME_CAPABILITY: `&wait-ms` is not supported in `--world realtime` (`calcit:realtime/realtime`)".into());
  }
  if ctx.boundary == WasmBoundary::Component && !ctx.runtime_fn_index.contains_key("__rt_wasi_wait") {
    return Err("E_WASI_COMMAND_CAPABILITY: `&wait-ms` needs a reachable WASI 0.3 clocks effect".into());
  }

  let milliseconds = ctx.alloc_local();
  emit_expr(ctx, &args[1])?;
  ctx.emit(Instruction::LocalSet(milliseconds));
  let host_error = ctx.alloc_local();
  emit_expr(ctx, &args[2])?;
  ctx.emit(Instruction::LocalSet(host_error));

  ctx.emit(Instruction::LocalGet(milliseconds));
  ctx.emit(Instruction::LocalGet(milliseconds));
  ctx.emit(Instruction::F64Trunc);
  ctx.emit(Instruction::F64Ne);
  ctx.emit(Instruction::LocalGet(milliseconds));
  ctx.emit(f64_const(0.0));
  ctx.emit(Instruction::F64Lt);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::LocalGet(milliseconds));
  ctx.emit(f64_const(u32::MAX as f64));
  ctx.emit(Instruction::F64Gt);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  emit_result_enum(ctx, "err", host_error)?;
  ctx.emit(Instruction::Else);

  let unit = ctx.alloc_local();
  ctx.emit(f64_const(0.0));
  ctx.emit(Instruction::LocalSet(unit));
  ctx.emit(Instruction::LocalGet(milliseconds));
  ctx.emit(f64_const(0.0));
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  emit_result_enum(ctx, "ok", unit)?;
  ctx.emit(Instruction::Else);
  ctx.emit(Instruction::LocalGet(milliseconds));
  ctx.emit(f64_const(1_000_000.0));
  ctx.emit(Instruction::F64Mul);
  ctx.emit(Instruction::I64TruncF64U);
  ctx.call_rt("__rt_wasi_wait");
  ctx.emit(Instruction::I32Eqz);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  emit_result_enum(ctx, "ok", unit)?;
  ctx.emit(Instruction::Else);
  emit_result_enum(ctx, "err", host_error)?;
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);
  Ok(())
}

/// Fill a managed Buffer through WASI random and wrap it in the caller's Result type.
pub(super) fn emit_wasi_secure_random_bytes(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(3, args, "&secure-random-bytes")?;
  if ctx.target != WasmTarget::Wasi {
    return Err("E_WASM_CAPABILITY: secure-random-bytes is unavailable for the core WASM target".into());
  }
  if ctx.world == WasiWorld::Realtime {
    return Err(
      "E_WASI_REALTIME_CAPABILITY: `&secure-random-bytes` is not supported in `--world realtime` (`calcit:realtime/realtime`)".into(),
    );
  }
  if ctx.world == WasiWorld::Http && ctx.boundary != WasmBoundary::Component {
    return Err("E_WASI_HTTP_CAPABILITY: `&secure-random-bytes` in `--world http` requires the Component boundary".into());
  }
  if ctx.boundary == WasmBoundary::Component && !ctx.runtime_fn_index.contains_key("__rt_wasi_component_random_get") {
    return Err(if ctx.world == WasiWorld::Http {
      "E_WASI_HTTP_CAPABILITY: `&secure-random-bytes` needs a reachable WASI 0.2.12 random effect".into()
    } else {
      "E_WASI_COMMAND_CAPABILITY: `&secure-random-bytes` needs a reachable WASI 0.3 random effect".into()
    });
  }

  let size = ctx.alloc_local();
  emit_expr(ctx, &args[1])?;
  ctx.emit(Instruction::LocalSet(size));
  let host_error = ctx.alloc_local();
  emit_expr(ctx, &args[2])?;
  ctx.emit(Instruction::LocalSet(host_error));

  ctx.emit(Instruction::LocalGet(size));
  ctx.emit(Instruction::LocalGet(size));
  ctx.emit(Instruction::F64Trunc);
  ctx.emit(Instruction::F64Ne);
  ctx.emit(Instruction::LocalGet(size));
  ctx.emit(f64_const(0.0));
  ctx.emit(Instruction::F64Lt);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::LocalGet(size));
  ctx.emit(f64_const(65_536.0));
  ctx.emit(Instruction::F64Gt);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  emit_result_enum(ctx, "err", host_error)?;
  ctx.emit(Instruction::Else);

  let size_i32 = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(size));
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::LocalSet(size_i32));
  let allocation_size = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(size_i32));
  ctx.emit(Instruction::I32Const(7));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::I32Const(-8));
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalSet(allocation_size));
  let buffer_ptr = ctx.alloc_local_typed(ValType::I32);
  emit_bump_alloc_dynamic(ctx, allocation_size, buffer_ptr, "buffer");
  ctx.emit(Instruction::LocalGet(buffer_ptr));
  ctx.emit(Instruction::LocalGet(size));
  ctx.emit(Instruction::F64Store(mem_arg_f64(0)));

  ctx.emit(Instruction::LocalGet(buffer_ptr));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(size_i32));
  if ctx.boundary == WasmBoundary::Component {
    ctx.call_rt("__rt_wasi_component_random_get");
  } else {
    ctx.emit(Instruction::Call(resolve_host_import(ctx, "wasi_snapshot_preview1", "random_get")?));
  }
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  emit_result_enum(ctx, "err", host_error)?;
  ctx.emit(Instruction::Else);
  let buffer = ctx.alloc_local();
  ctx.emit(Instruction::LocalGet(buffer_ptr));
  ctx.emit(Instruction::F64ConvertI32U);
  ctx.emit(Instruction::LocalSet(buffer));
  emit_result_enum(ctx, "ok", buffer)?;
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);
  Ok(())
}

/// Read bounded host bytes, validating UTF-8 only for the text APIs.
pub(super) fn emit_wasi_read(ctx: &mut WasmGenCtx, args: &[Calcit], proc: CalcitProc) -> Result<(), String> {
  let stdin = proc == CalcitProc::NativeReadStdinText;
  let binary = proc == CalcitProc::NativeFsReadBytes;
  let op = proc.to_string();
  expect_arity(if stdin { 2 } else { 3 }, args, &op)?;
  if ctx.target != WasmTarget::Wasi {
    return Err("E_WASM_CAPABILITY: host file and stdin reads are unavailable for the core WASM target".into());
  }
  if ctx.world == WasiWorld::Http {
    let op = if stdin { "read-stdin-text" } else { &op };
    return Err(format!(
      "E_WASI_HTTP_CAPABILITY: `{op}` is not supported in `--world http` (`wasi:http/proxy`); only HTTP incoming requests, response building, and stdio logging are available"
    ));
  }
  if ctx.world == WasiWorld::Realtime {
    let op = if stdin { "read-stdin-text" } else { &op };
    return Err(format!(
      "E_WASI_REALTIME_CAPABILITY: `{op}` is not supported in `--world realtime` (`calcit:realtime/realtime`)"
    ));
  }
  if (stdin || binary) && ctx.boundary != WasmBoundary::Component {
    return Err(format!(
      "E_WASI_COMMAND_CAPABILITY: {op} requires `calcit wasi --boundary component`"
    ));
  }
  if ctx.boundary == WasmBoundary::Component {
    let reader = if stdin {
      "__rt_wasi_component_stdin_bytes"
    } else {
      "__rt_wasi_component_read_bytes"
    };
    if !ctx.runtime_fn_index.contains_key(reader) {
      return Err("E_WASI_COMMAND_CAPABILITY: reading needs a reachable WASI 0.3 input effect".into());
    }
    let path = if stdin { None } else { Some(emit_ptr_to_i32(ctx, &args[1])?) };
    let host_error = ctx.alloc_local();
    emit_expr(ctx, args.last().expect("read error argument"))?;
    ctx.emit(Instruction::LocalSet(host_error));
    let output = ctx.alloc_local_typed(ValType::I32);
    let data = ctx.alloc_local_typed(ValType::I32);
    let length = ctx.alloc_local_typed(ValType::I32);
    let success = ctx.alloc_local_typed(ValType::I32);
    ctx.emit(Instruction::I32Const(0));
    ctx.emit(Instruction::I32Const(0));
    ctx.emit(Instruction::I32Const(4));
    ctx.emit(Instruction::I32Const(8));
    ctx.call_rt("__cabi_realloc");
    ctx.emit(Instruction::LocalSet(output));
    // This expression can be inlined into a loop, so a failed read must not reuse prior data.
    ctx.emit(Instruction::I32Const(0));
    ctx.emit(Instruction::LocalSet(data));
    if let Some(path) = path {
      ctx.emit(Instruction::LocalGet(path));
    }
    ctx.emit(Instruction::LocalGet(output));
    ctx.call_rt(reader);
    ctx.emit(Instruction::LocalSet(success));
    ctx.emit(Instruction::LocalGet(success));
    ctx.emit(Instruction::If(wasm_encoder::BlockType::Empty));
    ctx.emit(Instruction::LocalGet(output));
    ctx.emit(Instruction::I32Load(mem_arg_i32(0)));
    ctx.emit(Instruction::LocalSet(data));
    ctx.emit(Instruction::LocalGet(output));
    ctx.emit(Instruction::I32Load(mem_arg_i32(4)));
    ctx.emit(Instruction::LocalSet(length));
    if !binary {
      ctx.emit(Instruction::LocalGet(data));
      ctx.emit(Instruction::LocalGet(length));
      ctx.call_rt("__rt_utf8_valid");
      ctx.emit(Instruction::LocalSet(success));
    }
    ctx.emit(Instruction::End);
    ctx.emit(Instruction::LocalGet(success));
    ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
    ctx.emit(Instruction::LocalGet(data));
    ctx.emit(Instruction::LocalGet(length));
    ctx.call_rt(if binary { "__component_buffer_new" } else { "__str_new" });
    let content = ctx.alloc_local();
    ctx.emit(Instruction::LocalSet(content));
    ctx.emit(Instruction::LocalGet(data));
    ctx.emit(Instruction::I32Const(runtime::WASI_TEXT_FILE_LIMIT as i32 + 1));
    ctx.call_rt("__cabi_free");
    ctx.emit(Instruction::LocalGet(output));
    ctx.emit(Instruction::I32Const(8));
    ctx.call_rt("__cabi_free");
    emit_result_enum(ctx, "ok", content)?;
    ctx.emit(Instruction::Else);
    ctx.emit(Instruction::LocalGet(data));
    ctx.emit(Instruction::If(wasm_encoder::BlockType::Empty));
    ctx.emit(Instruction::LocalGet(data));
    ctx.emit(Instruction::I32Const(runtime::WASI_TEXT_FILE_LIMIT as i32 + 1));
    ctx.call_rt("__cabi_free");
    ctx.emit(Instruction::End);
    ctx.emit(Instruction::LocalGet(output));
    ctx.emit(Instruction::I32Const(8));
    ctx.call_rt("__cabi_free");
    emit_result_enum(ctx, "err", host_error)?;
    ctx.emit(Instruction::End);
    return Ok(());
  }
  let path = emit_ptr_to_i32(ctx, &args[1])?;
  let host_error = ctx.alloc_local();
  emit_expr(ctx, &args[2])?;
  ctx.emit(Instruction::LocalSet(host_error));
  ctx.emit(Instruction::LocalGet(path));
  ctx.call_rt("__rt_wasi_read_text");
  let content_ptr = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalTee(content_ptr));
  ctx.emit(Instruction::I32Eqz);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  emit_result_enum(ctx, "err", host_error)?;
  ctx.emit(Instruction::Else);
  let content = ctx.alloc_local();
  ctx.emit(Instruction::LocalGet(content_ptr));
  ctx.emit(Instruction::F64ConvertI32U);
  ctx.emit(Instruction::LocalSet(content));
  emit_result_enum(ctx, "ok", content)?;
  ctx.emit(Instruction::End);
  Ok(())
}

/// Lower the typed filesystem directory boundary through `__rt_wasi_read_dir`.
pub(super) fn emit_wasi_fs_read_dir(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  if !(4..=5).contains(&args.len()) {
    return Err(format!("&fs-read-dir expected 4 or 5 arguments, got {}", args.len()));
  }
  if ctx.target != WasmTarget::Wasi {
    return Err("E_WASM_CAPABILITY: filesystem directory reads are unavailable for the core WASM target".into());
  }
  if ctx.world == WasiWorld::Http {
    return Err(
      "E_WASI_HTTP_CAPABILITY: `&fs-read-dir` is not supported in `--world http` (`wasi:http/proxy`); only HTTP incoming requests, response building, and stdio logging are available"
        .into(),
    );
  }
  if ctx.world == WasiWorld::Realtime {
    return Err(
      "E_WASI_REALTIME_CAPABILITY: `&fs-read-dir` is not supported in `--world realtime` (`calcit:realtime/realtime`)".into(),
    );
  }
  if ctx.boundary == WasmBoundary::Component && !ctx.runtime_fn_index.contains_key("__rt_wasi_read_dir") {
    return Err("E_WASI_COMMAND_CAPABILITY: `&fs-read-dir` needs a reachable WASI 0.3 filesystem effect".into());
  }
  emit_expr(ctx, &args[0])?;
  ctx.emit(Instruction::Drop);
  let path_type = ctx.alloc_local();
  emit_expr(ctx, &args[1])?;
  ctx.emit(Instruction::LocalSet(path_type));
  let path = emit_ptr_to_i32(ctx, &args[2])?;
  let host_error = ctx.alloc_local();
  emit_expr(ctx, &args[3])?;
  ctx.emit(Instruction::LocalSet(host_error));
  ctx.emit(Instruction::LocalGet(path));
  if let Some(recursive) = args.get(4) {
    emit_if_condition(ctx, recursive)?;
  } else {
    ctx.emit(Instruction::I32Const(0));
  }
  ctx.call_rt("__rt_wasi_read_dir");
  let list = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalTee(list));
  ctx.emit(Instruction::I32Eqz);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  emit_result_enum(ctx, "err", host_error)?;
  ctx.emit(Instruction::Else);

  let count = emit_load_container_count_i32(ctx, list);
  let index = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::I32Const(0));
  ctx.emit(Instruction::LocalSet(index));
  ctx.emit(Instruction::Block(wasm_encoder::BlockType::Empty));
  ctx.emit(Instruction::Loop(wasm_encoder::BlockType::Empty));
  ctx.emit(Instruction::LocalGet(index));
  ctx.emit(Instruction::LocalGet(count));
  ctx.emit(Instruction::I32GeU);
  ctx.emit(Instruction::BrIf(1));
  let value = ctx.alloc_local();
  emit_list_load_elem(ctx, list, index);
  ctx.emit(Instruction::LocalSet(value));
  let fs_path_layout = ctx
    .struct_layouts
    .ids
    .iter()
    .find(|(id, _)| id.name == "FsPath" && id.definition.as_deref() == Some("calcit.core/FsPath"))
    .or_else(|| ctx.struct_layouts.ids.iter().find(|(id, _)| id.name == "FsPath"))
    .and_then(|(_, layout_id)| ctx.struct_layouts.layouts.get(layout_id).cloned());
  let (fs_path_bytes, fs_path_field) = match fs_path_layout {
    Some(layout) if !layout.fields.is_empty() => (layout.payload_bytes as i32, layout.fields[0]),
    _ => (
      16,
      StructFieldLayout {
        offset: 8,
        kind: StructFieldKind::HeapPtrI32,
      },
    ),
  };
  let struct_ptr = ctx.alloc_local_typed(ValType::I32);
  emit_bump_alloc(ctx, fs_path_bytes, struct_ptr, "struct");
  ctx.emit(Instruction::LocalGet(struct_ptr));
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::I32Store(mem_arg_i32(0)));
  ctx.emit(Instruction::LocalGet(struct_ptr));
  ctx.emit(Instruction::LocalGet(path_type));
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::I32Store(mem_arg_i32(4)));
  emit_store_struct_field_from_f64_local(ctx, struct_ptr, fs_path_field, value);
  ctx.emit(Instruction::LocalGet(list));
  ctx.emit(Instruction::LocalGet(index));
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(struct_ptr));
  ctx.emit(Instruction::F64ConvertI32U);
  ctx.emit(Instruction::F64Store(mem_arg_f64(0)));
  ctx.emit(Instruction::LocalGet(index));
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalSet(index));
  ctx.emit(Instruction::Br(0));
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);
  let list_value = ctx.alloc_local();
  ctx.emit(Instruction::LocalGet(list));
  ctx.emit(Instruction::F64ConvertI32U);
  ctx.emit(Instruction::LocalSet(list_value));
  emit_result_enum(ctx, "ok", list_value)?;
  ctx.emit(Instruction::End);
  Ok(())
}

/// Text and Buffer payloads both store the byte length followed by the host bytes.
pub(super) fn emit_wasi_fs_write(ctx: &mut WasmGenCtx, args: &[Calcit], proc: CalcitProc) -> Result<(), String> {
  let op = proc.to_string();
  expect_arity(4, args, &op)?;
  if ctx.target != WasmTarget::Wasi {
    return Err("E_WASM_CAPABILITY: filesystem writes are unavailable for the core WASM target".into());
  }
  if ctx.world == WasiWorld::Http {
    return Err(format!(
      "E_WASI_HTTP_CAPABILITY: `{op}` is not supported in `--world http` (`wasi:http/proxy`); only HTTP incoming requests, response building, and stdio logging are available"
    ));
  }
  if ctx.world == WasiWorld::Realtime {
    return Err(format!(
      "E_WASI_REALTIME_CAPABILITY: `{op}` is not supported in `--world realtime` (`calcit:realtime/realtime`)"
    ));
  }
  if proc == CalcitProc::NativeFsWriteBytes && ctx.boundary != WasmBoundary::Component {
    return Err(format!(
      "E_WASI_COMMAND_CAPABILITY: {op} requires `calcit wasi --boundary component`"
    ));
  }
  if ctx.boundary == WasmBoundary::Component {
    if !ctx.runtime_fn_index.contains_key("__rt_wasi_component_write_bytes") {
      return Err(format!(
        "E_WASI_COMMAND_CAPABILITY: `{op}` needs a reachable WASI 0.3 filesystem effect"
      ));
    }
    let path = emit_ptr_to_i32(ctx, &args[1])?;
    let content = emit_ptr_to_i32(ctx, &args[2])?;
    let host_error = ctx.alloc_local();
    emit_expr(ctx, &args[3])?;
    ctx.emit(Instruction::LocalSet(host_error));
    ctx.emit(Instruction::LocalGet(path));
    ctx.emit(Instruction::LocalGet(content));
    ctx.call_rt("__rt_wasi_component_write_bytes");
    ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
    let unit = ctx.alloc_local();
    ctx.emit(f64_const(0.0));
    ctx.emit(Instruction::LocalSet(unit));
    emit_result_enum(ctx, "ok", unit)?;
    ctx.emit(Instruction::Else);
    emit_result_enum(ctx, "err", host_error)?;
    ctx.emit(Instruction::End);
    return Ok(());
  }
  let path = emit_ptr_to_i32(ctx, &args[1])?;
  let content = emit_ptr_to_i32(ctx, &args[2])?;
  let host_error = ctx.alloc_local();
  emit_expr(ctx, &args[3])?;
  ctx.emit(Instruction::LocalSet(host_error));
  ctx.emit(Instruction::LocalGet(path));
  ctx.emit(Instruction::LocalGet(content));
  ctx.call_rt("__rt_wasi_write_text");
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  let unit = ctx.alloc_local();
  ctx.emit(f64_const(0.0));
  ctx.emit(Instruction::LocalSet(unit));
  emit_result_enum(ctx, "ok", unit)?;
  ctx.emit(Instruction::Else);
  emit_result_enum(ctx, "err", host_error)?;
  ctx.emit(Instruction::End);
  Ok(())
}

/// Preserve call evaluation before any logging side effect begins.
pub(super) fn emit_print_arguments(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<Vec<u32>, String> {
  let mut values = Vec::with_capacity(args.len());
  for arg in args {
    emit_expr(ctx, arg)?;
    let value = ctx.alloc_local();
    ctx.emit(Instruction::LocalSet(value));
    values.push(value);
  }
  Ok(values)
}

pub(super) const TRAP_WRITER: &str = "__rt_trap_stderr_write";

pub(super) fn build_trap_writer(env: &WasmCompileEnv) -> Result<CompiledFn, String> {
  let mut ctx = WasmGenCtx::new(1, env.clone());
  emit_wasi_component_write_string(&mut ctx, "stderr", 0)?;
  Ok(CompiledFn {
    export_name: None,
    params: vec![ValType::I32],
    results: vec![],
    locals: ctx.extra_locals,
    instructions: ctx.instructions,
  })
}

pub(super) fn emit_trap_text(ctx: &mut WasmGenCtx, text: &str) -> Result<(), String> {
  let ptr = ctx
    .string_pool
    .get(text)
    .ok_or_else(|| format!("missing trap diagnostic text: {text:?}"))?;
  ctx.emit(Instruction::I32Const(*ptr as i32));
  ctx.call_rt(TRAP_WRITER);
  Ok(())
}

/// Evaluate every argument before invoking the embedded host logger.
pub(super) fn emit_core_print(ctx: &mut WasmGenCtx, name: &str, args: &[Calcit]) -> Result<(), String> {
  let log_idx = resolve_host_import(ctx, "io", "log_line")?;
  let type_infos = args
    .iter()
    .map(|arg| infer_wasm_static_type(ctx, arg).unwrap_or_else(|| DYNAMIC_TYPE.clone()))
    .collect::<Vec<_>>();
  let values = emit_print_arguments(ctx, args)?;
  let visible_values = values.into_iter().zip(type_infos).collect::<Vec<_>>();
  let line = emit_str_spaced_locals(ctx, &visible_values)?;
  ctx.emit(f64_const(if name == "eprintln" { 2.0 } else { 1.0 }));
  ctx.emit(Instruction::LocalGet(line));
  ctx.emit(Instruction::F64ConvertI32U);
  ctx.emit(Instruction::Call(log_idx));
  ctx.emit(f64_const(0.0)); // Unit
  Ok(())
}

/// Lower Calcit console output through a private Preview 1 adapter.
pub(super) fn emit_wasi_print(ctx: &mut WasmGenCtx, name: &str, args: &[Calcit]) -> Result<(), String> {
  let fd = if name == "eprintln" { 2 } else { 1 };
  let type_infos = args
    .iter()
    .map(|arg| infer_wasm_static_type(ctx, arg).unwrap_or_else(|| DYNAMIC_TYPE.clone()))
    .collect::<Vec<_>>();
  let values = emit_print_arguments(ctx, args)?;
  for (index, (value, type_info)) in values.into_iter().zip(type_infos).enumerate() {
    if index > 0 {
      emit_wasi_write_literal(ctx, fd, " ")?;
    }
    let ptr = emit_print_string_from_local_with_type(ctx, value, type_info)?;
    emit_wasi_write_string(ctx, fd, ptr);
  }
  emit_wasi_write_literal(ctx, fd, "\n")?;
  ctx.emit(f64_const(0.0));
  Ok(())
}

/// Evaluate every argument before writing the diagnostic, including on targets
/// that have no stderr capability. Open values cannot safely be read as strings.
pub(super) fn emit_trap_arguments(ctx: &mut WasmGenCtx, proc: CalcitProc, args: &[Calcit]) -> Result<(), String> {
  if !ctx.runtime_fn_index.contains_key(TRAP_WRITER) {
    for arg in args {
      emit_expr(ctx, arg)?;
      ctx.emit(Instruction::Drop);
    }
    return Ok(());
  }
  let values = emit_print_arguments(ctx, args)?;
  let label = if proc == CalcitProc::Raise {
    "Calcit raise"
  } else {
    "Calcit unreachable"
  };
  emit_trap_text(ctx, label)?;
  for (arg, value) in args.iter().zip(values) {
    emit_trap_text(ctx, " ")?;
    if let Some(ty) = infer_wasm_static_type(ctx, arg)
      && matches!(
        expand_wasm_value_type(&ty).as_ref(),
        CalcitTypeAnnotation::String | CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_) | CalcitTypeAnnotation::Bool
      )
    {
      let ptr = emit_print_string_from_local_with_type(ctx, value, ty)?;
      ctx.emit(Instruction::LocalGet(ptr));
      ctx.call_rt(TRAP_WRITER);
    } else {
      emit_trap_text(ctx, "<value>")?;
    }
  }
  emit_trap_text(ctx, "\n")
}

pub(super) fn emit_wasi_component_print(ctx: &mut WasmGenCtx, name: &str, args: &[Calcit]) -> Result<(), String> {
  let interface = if name == "eprintln" { "stderr" } else { "stdout" };
  let type_infos = args
    .iter()
    .map(|arg| infer_wasm_static_type(ctx, arg).unwrap_or_else(|| DYNAMIC_TYPE.clone()))
    .collect::<Vec<_>>();
  let values = emit_print_arguments(ctx, args)?;
  for (index, (value, type_info)) in values.into_iter().zip(type_infos).enumerate() {
    if index > 0 {
      emit_wasi_component_write_literal(ctx, interface, " ")?;
    }
    let ptr = emit_print_string_from_local_with_type(ctx, value, type_info)?;
    emit_wasi_component_write_string(ctx, interface, ptr)?;
  }
  emit_wasi_component_write_literal(ctx, interface, "\n")?;
  ctx.emit(f64_const(0.0));
  Ok(())
}

pub(super) fn emit_wasi_component_write_literal(ctx: &mut WasmGenCtx, interface: &str, text: &str) -> Result<(), String> {
  let ptr = *ctx
    .string_pool
    .get(text)
    .ok_or_else(|| format!("internal WASI output literal missing from string pool: {text:?}"))?;
  let ptr_local = ctx.alloc_i32(ptr as i32);
  emit_wasi_component_write_string(ctx, interface, ptr_local)
}

pub(super) fn emit_wasi_component_write_string(ctx: &mut WasmGenCtx, interface: &str, ptr: u32) -> Result<(), String> {
  if ctx.world == WasiWorld::Realtime {
    return Err(
      "E_WASI_REALTIME_CAPABILITY: `println` / `eprintln` / `echo` are not supported in `--world realtime` (`calcit:realtime/realtime`)"
        .into(),
    );
  }
  if ctx.world == WasiWorld::Http {
    let cli_module = format!("wasi:cli/{interface}@0.2.12");
    let map_missing = |_| {
      "E_WASI_HTTP_CAPABILITY: stdio logging requires a reachable `println` / `eprintln` / `echo` call from the HTTP handler".to_owned()
    };
    let get_stream = resolve_host_import(ctx, &cli_module, &format!("get-{interface}")).map_err(map_missing)?;
    let drop_stream = resolve_host_import(ctx, "wasi:io/streams@0.2.12", "[resource-drop]output-stream").map_err(map_missing)?;
    let stream = ctx.alloc_local_typed(ValType::I32);
    let retptr = ctx.alloc_local_typed(ValType::I32);
    ctx.emit(Instruction::Call(get_stream));
    ctx.emit(Instruction::LocalSet(stream));
    ctx.emit(Instruction::I32Const(16));
    ctx.call_rt("__rt_arena_alloc");
    ctx.emit(Instruction::LocalSet(retptr));
    ctx.emit(Instruction::LocalGet(stream));
    ctx.emit(Instruction::LocalGet(ptr));
    ctx.emit(Instruction::I32Const(8));
    ctx.emit(Instruction::I32Add);
    ctx.emit(Instruction::LocalGet(ptr));
    ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
    ctx.emit(Instruction::I32TruncF64U);
    ctx.emit(Instruction::LocalGet(retptr));
    ctx.call_rt("__rt_wasi_http_write_all");
    ctx.emit(Instruction::LocalGet(stream));
    ctx.emit(Instruction::Call(drop_stream));
    ctx.emit(Instruction::If(wasm_encoder::BlockType::Empty));
    ctx.emit(Instruction::Unreachable);
    ctx.emit(Instruction::End);
    return Ok(());
  }
  let module = format!("wasi:cli/{interface}@0.3.1");
  let new = resolve_host_import(ctx, &module, "[stream-new-0]write-via-stream")?;
  let write = resolve_host_import(ctx, &module, "[stream-write-0]write-via-stream")?;
  let drop_writer = resolve_host_import(ctx, &module, "[stream-drop-writable-0]write-via-stream")?;
  let read_future = resolve_host_import(ctx, &module, "[future-read-1]write-via-stream")?;
  let drop_future = resolve_host_import(ctx, &module, "[future-drop-readable-1]write-via-stream")?;
  let output = resolve_host_import(ctx, &module, "write-via-stream")?;
  let pair = ctx.alloc_local_typed(ValType::I64);
  let writer = ctx.alloc_local_typed(ValType::I32);
  let future = ctx.alloc_local_typed(ValType::I32);
  let offset = ctx.alloc_local_typed(ValType::I32);
  let remaining = ctx.alloc_local_typed(ValType::I32);
  let count = ctx.alloc_local_typed(ValType::I32);
  let result = ctx.alloc_local_typed(ValType::I32);
  let completion = ctx.alloc_local_typed(ValType::I32);

  ctx.emit(Instruction::LocalGet(ptr));
  ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::LocalSet(remaining));
  ctx.emit(Instruction::LocalGet(ptr));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalSet(offset));
  ctx.emit(Instruction::Call(new));
  ctx.emit(Instruction::LocalSet(pair));
  ctx.emit(Instruction::LocalGet(pair));
  ctx.emit(Instruction::I32WrapI64);
  ctx.emit(Instruction::Call(output));
  ctx.emit(Instruction::LocalSet(future));
  ctx.emit(Instruction::LocalGet(pair));
  ctx.emit(Instruction::I64Const(32));
  ctx.emit(Instruction::I64ShrU);
  ctx.emit(Instruction::I32WrapI64);
  ctx.emit(Instruction::LocalSet(writer));

  ctx.emit(Instruction::Block(wasm_encoder::BlockType::Empty));
  ctx.emit(Instruction::Loop(wasm_encoder::BlockType::Empty));
  ctx.emit(Instruction::LocalGet(remaining));
  ctx.emit(Instruction::I32Eqz);
  ctx.emit(Instruction::BrIf(1));
  ctx.emit(Instruction::LocalGet(writer));
  ctx.emit(Instruction::LocalGet(offset));
  ctx.emit(Instruction::LocalGet(remaining));
  ctx.emit(Instruction::I32Const(1 << 28));
  ctx.emit(Instruction::I32GtU);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::I32)));
  ctx.emit(Instruction::I32Const(1 << 28));
  ctx.emit(Instruction::Else);
  ctx.emit(Instruction::LocalGet(remaining));
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::Call(write));
  ctx.emit(Instruction::LocalTee(result));
  ctx.emit(Instruction::I32Const(15));
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Empty));
  ctx.emit(Instruction::Unreachable);
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::LocalGet(result));
  ctx.emit(Instruction::I32Const(4));
  ctx.emit(Instruction::I32ShrU);
  ctx.emit(Instruction::LocalTee(count));
  ctx.emit(Instruction::I32Eqz);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Empty));
  ctx.emit(Instruction::Unreachable);
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::LocalGet(offset));
  ctx.emit(Instruction::LocalGet(count));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalSet(offset));
  ctx.emit(Instruction::LocalGet(remaining));
  ctx.emit(Instruction::LocalGet(count));
  ctx.emit(Instruction::I32Sub);
  ctx.emit(Instruction::LocalSet(remaining));
  ctx.emit(Instruction::Br(0));
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::LocalGet(writer));
  ctx.emit(Instruction::Call(drop_writer));
  // The host completes the write only after the writable end closes.
  ctx.emit(Instruction::I32Const(0));
  ctx.emit(Instruction::I32Const(0));
  ctx.emit(Instruction::I32Const(4));
  ctx.emit(Instruction::I32Const(8));
  ctx.call_rt("__cabi_realloc");
  ctx.emit(Instruction::LocalSet(completion));
  ctx.emit(Instruction::LocalGet(future));
  ctx.emit(Instruction::LocalGet(completion));
  ctx.emit(Instruction::Call(read_future));
  ctx.emit(Instruction::I32Const(0));
  ctx.emit(Instruction::I32Ne);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Empty));
  ctx.emit(Instruction::Unreachable);
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::LocalGet(completion));
  ctx.emit(Instruction::I32Load8U(mem_arg_byte(0)));
  ctx.emit(Instruction::I32Const(0));
  ctx.emit(Instruction::I32Ne);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Empty));
  ctx.emit(Instruction::Unreachable);
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::LocalGet(completion));
  ctx.emit(Instruction::I32Const(8));
  ctx.call_rt("__cabi_free");
  ctx.emit(Instruction::LocalGet(future));
  ctx.emit(Instruction::Call(drop_future));
  Ok(())
}

pub(super) fn resolve_host_import(ctx: &WasmGenCtx, module: &str, name: &str) -> Result<u32, String> {
  ctx
    .host_imports
    .get(&(module.to_owned(), name.to_owned()))
    .copied()
    .ok_or_else(|| format!("E_WASM_CAPABILITY: host capability `{module}/{name}` is unavailable for this WASM target"))
}

pub(super) fn index_host_imports(imports: &[HostImport]) -> HashMap<(String, String), u32> {
  let mut indices = HashMap::new();
  for (index, import) in imports.iter().enumerate() {
    indices.entry((import.module.clone(), import.name.clone())).or_insert(index as u32);
  }
  indices
}
