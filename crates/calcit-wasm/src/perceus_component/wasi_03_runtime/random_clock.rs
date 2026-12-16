use cirru_edn::EdnTag;
use wasm_encoder::{BlockType, Function, Ieee64, Instruction, ValType};

use crate::perceus_codegen::{DESC_BUFFER, FN_ALLOC, FN_RC_DROP, mem_i32};

use super::super::{ComponentModulePlan, RawFnBuilder};

impl ComponentModulePlan {
  /// `&secure-random-bytes(size: f64, err_str: i32) -> Result<Buffer, String>` (consumes `err_str`).
  pub(in super::super) fn build_wasi_random_bytes_fn(&self, import_offset: u32, rand_module: &str) -> Function {
    let get_rand_idx = self.imp(rand_module, "get-random-bytes");
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");
    let res_layout = self.res_buffer_string_layout.as_ref().expect("Result<Buffer, String> layout");
    let ok_idx = res_layout.resolve_variant_index(&EdnTag::new("ok"), None).unwrap_or(0) as i32;
    let err_idx = res_layout.resolve_variant_index(&EdnTag::new("err"), None).unwrap_or(1) as i32;

    // Params: 0=size(f64), 1=err_str(i32)
    // Locals: 2=size_i32, 3=aligned, 4=buf_ptr, 5=retptr, 6=offset, 7=rem, 8=chunk_ptr, 9=chunk_len, 10=res_ptr
    let mut f = Function::new([(9, ValType::I32)]);

    // Validate integer `size` in `0..=65536`.
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::F64Trunc);
    f.instruction(&Instruction::F64Ne);
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::F64Const(Ieee64::from(0.0)));
    f.instruction(&Instruction::F64Lt);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::F64Const(Ieee64::from(65_536.0)));
    f.instruction(&Instruction::F64Gt);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::I32Const(res_layout.total_bytes));
      f.instruction(&Instruction::Call(import_offset + FN_ALLOC));
      f.instruction(&Instruction::LocalTee(10));
      f.instruction(&Instruction::I32Const(res_layout.kind_and_size));
      f.instruction(&Instruction::I32Store(mem_i32(4)));
      f.instruction(&Instruction::LocalGet(10));
      f.instruction(&Instruction::I32Const(err_idx));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(10));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Store(mem_i32(16)));
      f.instruction(&Instruction::LocalGet(10));
      f.instruction(&Instruction::Return);
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32TruncF64U);
    f.instruction(&Instruction::LocalTee(2));
    f.instruction(&Instruction::I32Const(19));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Const(-8));
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::LocalTee(3));
    f.instruction(&Instruction::Call(import_offset + FN_ALLOC));
    f.instruction(&Instruction::LocalTee(4));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(crate::perceus_codegen::LARGE_BLOCK_SIZE_TAG));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(crate::perceus_codegen::FREE_LIST_MAX_BYTES));
    f.instruction(&Instruction::I32LtU);
    f.instruction(&Instruction::Select);
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Const(DESC_BUFFER));
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::I32Store(mem_i32(4)));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Store(mem_i32(8)));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Const(4));
      f.instruction(&Instruction::I32Const(8));
      f.instruction(&Instruction::Call(realloc_idx));
      f.instruction(&Instruction::LocalSet(5));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::LocalSet(6));

      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));

        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Sub);
        f.instruction(&Instruction::LocalTee(7));
        f.instruction(&Instruction::I64ExtendI32U);
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::Call(get_rand_idx));

        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Load(mem_i32(0)));
        f.instruction(&Instruction::LocalSet(8));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Load(mem_i32(4)));
        f.instruction(&Instruction::LocalTee(9));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32GtU);
        f.instruction(&Instruction::I32Or);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(8));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::I32Ne);
          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::I32GtU);
          f.instruction(&Instruction::I32And);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(8));
          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::Call(free_idx));
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::LocalGet(5));
          f.instruction(&Instruction::I32Const(8));
          f.instruction(&Instruction::Call(free_idx));

          f.instruction(&Instruction::LocalGet(4));
          f.instruction(&Instruction::Call(import_offset + FN_RC_DROP));

          f.instruction(&Instruction::I32Const(res_layout.total_bytes));
          f.instruction(&Instruction::Call(import_offset + FN_ALLOC));
          f.instruction(&Instruction::LocalTee(10));
          f.instruction(&Instruction::I32Const(res_layout.kind_and_size));
          f.instruction(&Instruction::I32Store(mem_i32(4)));
          f.instruction(&Instruction::LocalGet(10));
          f.instruction(&Instruction::I32Const(err_idx));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
          f.instruction(&Instruction::LocalGet(10));
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::I32Store(mem_i32(16)));
          f.instruction(&Instruction::LocalGet(10));
          f.instruction(&Instruction::Return);
        }
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Const(12));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::MemoryCopy { src_mem: 0, dst_mem: 0 });

        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::Call(free_idx));

        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(6));
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32Const(8));
      f.instruction(&Instruction::Call(free_idx));
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::Call(import_offset + FN_RC_DROP));

    f.instruction(&Instruction::I32Const(res_layout.total_bytes));
    f.instruction(&Instruction::Call(import_offset + FN_ALLOC));
    f.instruction(&Instruction::LocalTee(10));
    f.instruction(&Instruction::I32Const(res_layout.kind_and_size));
    f.instruction(&Instruction::I32Store(mem_i32(4)));
    f.instruction(&Instruction::LocalGet(10));
    f.instruction(&Instruction::I32Const(ok_idx));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(10));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Store(mem_i32(16)));
    f.instruction(&Instruction::LocalGet(10));
    f.instruction(&Instruction::End);
    f
  }

  /// Suspend WASI 0.3.1 command task for `ms` milliseconds (`(ms: f64, err_str: i32) -> Result<Unit, String>`).
  /// Consumes `err_str` (`rc` transferred on `:err`, or `FN_RC_DROP`ped on `:ok`).
  pub(in super::super) fn build_wasi_03_wait_fn(&self, import_offset: u32) -> Function {
    let wait_for_idx = self.imp("wasi:clocks/monotonic-clock@0.3.1", "[async-lower]wait-for");
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");
    let ws_new = self.imp("$root", "[waitable-set-new]");
    let ws_wait = self.imp("$root", "[waitable-set-wait]");
    let ws_drop = self.imp("$root", "[waitable-set-drop]");
    let w_join = self.imp("$root", "[waitable-join]");
    let sub_drop = self.imp("$root", "[subtask-drop]");
    let res_layout = self.res_unit_string_layout.as_ref().expect("Result<Unit, String>");
    let res_hdr = res_layout.kind_and_size;
    let ok_idx = res_layout.resolve_variant_index(&EdnTag::new("ok"), None).unwrap_or(0) as i32;
    let err_idx = res_layout.resolve_variant_index(&EdnTag::new("err"), None).unwrap_or(1) as i32;

    // params: 0 = ms (f64), 1 = err_str (i32)
    let mut b = RawFnBuilder::new(2);
    let status = b.i32();
    let subtask = b.i32();
    let ws = b.i32();
    let event = b.i32();
    let ok_flag = b.i32();
    let res_ptr = b.i32();

    b.extend([
      Instruction::I32Const(0),
      Instruction::LocalSet(ok_flag),
      Instruction::LocalGet(0),
      Instruction::LocalGet(0),
      Instruction::F64Trunc,
      Instruction::F64Ne,
      Instruction::LocalGet(0),
      Instruction::F64Const(Ieee64::from(0.0)),
      Instruction::F64Lt,
      Instruction::I32Or,
      Instruction::LocalGet(0),
      Instruction::F64Const(Ieee64::from(4_294_967_295.0)),
      Instruction::F64Gt,
      Instruction::I32Or,
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(0),
      Instruction::F64Const(Ieee64::from(0.0)),
      Instruction::F64Eq,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(1),
      Instruction::LocalSet(ok_flag),
      Instruction::Else,
      Instruction::LocalGet(0),
      Instruction::I64TruncF64U,
      Instruction::I64Const(1_000_000),
      Instruction::I64Mul,
      Instruction::Call(wait_for_idx),
      Instruction::LocalTee(status),
      Instruction::I32Const(15),
      Instruction::I32And,
      Instruction::I32Const(2),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(status),
      Instruction::I32Const(15),
      Instruction::I32And,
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
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(8),
      Instruction::I32Const(8),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(event),
      Instruction::Call(ws_new),
      Instruction::LocalSet(ws),
      Instruction::LocalGet(subtask),
      Instruction::LocalGet(ws),
      Instruction::Call(w_join),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(ws),
      Instruction::LocalGet(event),
      Instruction::Call(ws_wait),
      Instruction::I32Const(1),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(event),
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalGet(subtask),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(event),
      Instruction::I32Load(mem_i32(4)),
      Instruction::I32Const(2),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(1),
      Instruction::LocalSet(ok_flag),
      Instruction::Br(2),
      Instruction::End,
      Instruction::LocalGet(event),
      Instruction::I32Load(mem_i32(4)),
      Instruction::I32Const(1),
      Instruction::I32GtU,
      Instruction::BrIf(1),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(subtask),
      Instruction::I32Const(0),
      Instruction::Call(w_join),
      Instruction::LocalGet(subtask),
      Instruction::Call(sub_drop),
      Instruction::LocalGet(ws),
      Instruction::Call(ws_drop),
      Instruction::LocalGet(event),
      Instruction::I32Const(8),
      Instruction::Call(free_idx),
      Instruction::Else,
      Instruction::LocalGet(status),
      Instruction::I32Const(2),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::I32Const(1),
      Instruction::LocalSet(ok_flag),
      Instruction::End,
      Instruction::End,
      Instruction::End,
      Instruction::I32Const(res_layout.total_bytes),
      Instruction::Call(import_offset + FN_ALLOC),
      Instruction::LocalTee(res_ptr),
      Instruction::I32Const(1),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(res_ptr),
      Instruction::I32Const(res_hdr),
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(ok_flag),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(1),
      Instruction::Call(import_offset + FN_RC_DROP),
      Instruction::LocalGet(res_ptr),
      Instruction::I32Const(ok_idx),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(res_ptr),
      Instruction::I32Const(0),
      Instruction::I32Store(mem_i32(16)),
      Instruction::Else,
      Instruction::LocalGet(res_ptr),
      Instruction::I32Const(err_idx),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(res_ptr),
      Instruction::LocalGet(1),
      Instruction::I32Store(mem_i32(16)),
      Instruction::End,
      Instruction::LocalGet(res_ptr),
    ]);
    b.finish()
  }
}
