//! Growable Perceus `StringBuilder` helpers (`$sb_*`).

use wasm_encoder::{BlockType, Function, Ieee64, Instruction, ValType};

use crate::number_format;
use crate::perceus_codegen::{
  DESC_STRING, FN_ALLOC, FN_F64_TO_STR, FN_FREE, FN_RC_DROP, FREE_LIST_MAX_BYTES, LARGE_BLOCK_SIZE_TAG, mem_i32, mem_u8,
};

pub(super) fn emit_store_str_header(f: &mut Function, ptr_local: u32, aligned_local: u32, len_local: u32) {
  f.instruction(&Instruction::LocalGet(ptr_local));
  f.instruction(&Instruction::LocalGet(aligned_local));
  f.instruction(&Instruction::I32Const(LARGE_BLOCK_SIZE_TAG));
  f.instruction(&Instruction::LocalGet(aligned_local));
  f.instruction(&Instruction::I32Const(FREE_LIST_MAX_BYTES));
  f.instruction(&Instruction::I32LtU);
  f.instruction(&Instruction::Select);
  f.instruction(&Instruction::I32Const(16));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::I32Const(DESC_STRING & 0xFFFF));
  f.instruction(&Instruction::I32Or);
  f.instruction(&Instruction::I32Store(mem_i32(4)));

  f.instruction(&Instruction::LocalGet(ptr_local));
  f.instruction(&Instruction::LocalGet(len_local));
  f.instruction(&Instruction::I32Store(mem_i32(8)));
}

pub(super) const SB_FAILED_OFFSET: u64 = 20;

/// `$sb_new() -> sb_ptr: i32`
/// Layout of 24-byte `sb` block: `[rc=1, size=24<<16, buf_ptr @ +8, len @ +12, cap @ +16, failed @ +20]`
pub(super) fn build_fn_sb_new(io: u32) -> Function {
  // Local 0: buf_ptr, Local 1: sb_ptr
  let mut f = Function::new([(2, ValType::I32)]);
  f.instruction(&Instruction::I32Const(64));
  f.instruction(&Instruction::Call(io + FN_ALLOC));
  f.instruction(&Instruction::LocalTee(0));
  f.instruction(&Instruction::I32Const((64 << 16) | DESC_STRING));
  f.instruction(&Instruction::I32Store(mem_i32(4)));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32Store(mem_i32(8)));

  f.instruction(&Instruction::I32Const(24));
  f.instruction(&Instruction::Call(io + FN_ALLOC));
  f.instruction(&Instruction::LocalTee(1));
  f.instruction(&Instruction::I32Const(24 << 16));
  f.instruction(&Instruction::I32Store(mem_i32(4)));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Store(mem_i32(8)));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32Store(mem_i32(12)));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Const(52));
  f.instruction(&Instruction::I32Store(mem_i32(16)));

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32Store(mem_i32(SB_FAILED_OFFSET)));

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::End);
  f
}

/// `$sb_ensure(sb: i32, add_len: i32)`
pub(super) fn build_fn_sb_ensure(io: u32) -> Function {
  // Param 0: sb, Param 1: add_len
  // Locals: 2=len, 3=cap, 4=req, 5=new_cap, 6=aligned, 7=old_buf, 8=new_buf
  let mut f = Function::new([(7, ValType::I32)]);
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(12)));
  f.instruction(&Instruction::LocalTee(2));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalTee(4));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::LocalTee(3));
  f.instruction(&Instruction::I32GtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    // new_cap = max(cap * 2, req)
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::LocalTee(5));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::Select);
    f.instruction(&Instruction::LocalSet(5));

    // aligned = (new_cap + 19) & !7
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(19));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Const(-8));
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::LocalTee(6));
    f.instruction(&Instruction::Call(io + FN_ALLOC));
    f.instruction(&Instruction::LocalSet(8));

    emit_store_str_header(&mut f, 8, 6, 2);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::LocalSet(7));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::I32Const(12));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(12));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::Call(io + FN_FREE));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::I32Store(mem_i32(8)));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(12));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::I32Store(mem_i32(16)));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);
  f
}

/// `$sb_push_u8(sb: i32, byte: i32)`
pub(super) fn build_fn_sb_push_u8(fn_sb_ensure: u32) -> Function {
  // Param 0: sb, Param 1: byte; Local 2: len
  let mut f = Function::new([(1, ValType::I32)]);
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::Call(fn_sb_ensure));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(12)));
  f.instruction(&Instruction::LocalSet(2));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Store8(mem_u8(12)));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::I32Store(mem_i32(12)));
  f.instruction(&Instruction::End);
  f
}

/// `$sb_push_bytes(sb: i32, src_ptr: i32, src_len: i32)`
pub(super) fn build_fn_sb_push_bytes(fn_sb_ensure: u32) -> Function {
  // Param 0: sb, Param 1: src_ptr, Param 2: src_len; Local 3: len
  let mut f = Function::new([(1, ValType::I32)]);
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32GtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::Call(fn_sb_ensure));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_i32(12)));
    f.instruction(&Instruction::LocalSet(3));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::I32Const(12));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Store(mem_i32(12)));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);
  f
}

/// `$sb_push_indent(sb: i32, depth: i32)` -> pushes `depth * 2` spaces
pub(super) fn build_fn_sb_push_indent(fn_sb_push_u8: u32) -> Function {
  // Param 0: sb, Param 1: depth; Local 2: count, Local 3: i
  let mut f = Function::new([(2, ValType::I32)]);
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::LocalSet(2));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(3));

  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32GeS);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(b' ' as i32));
    f.instruction(&Instruction::Call(fn_sb_push_u8));

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(3));
    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);
  f
}

fn emit_hex_nibble_char(f: &mut Function, val_local: u32, shift: i32) {
  // pushes lowercase ASCII hex char for `(val >> shift) & 0xF`
  f.instruction(&Instruction::LocalGet(val_local));
  if shift > 0 {
    f.instruction(&Instruction::I32Const(shift));
    f.instruction(&Instruction::I32ShrU);
  }
  f.instruction(&Instruction::I32Const(0xF));
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::I32Const(b'0' as i32));
  f.instruction(&Instruction::I32Add);
  // if > '9', add 39 ('a' - '9' - 1)
  f.instruction(&Instruction::LocalGet(val_local));
  if shift > 0 {
    f.instruction(&Instruction::I32Const(shift));
    f.instruction(&Instruction::I32ShrU);
  }
  f.instruction(&Instruction::I32Const(0xF));
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::I32Const(10));
  f.instruction(&Instruction::I32GeU);
  f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
  f.instruction(&Instruction::I32Const(39));
  f.instruction(&Instruction::Else);
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::I32Add);
}

/// `$sb_push_json_str(sb: i32, src_ptr: i32, src_len: i32)`
pub(super) fn build_fn_sb_push_json_str(fn_sb_push_u8: u32) -> Function {
  // Param 0: sb, Param 1: src_ptr, Param 2: src_len; Local 3: i, Local 4: b
  let mut f = Function::new([(2, ValType::I32)]);
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(b'"' as i32));
  f.instruction(&Instruction::Call(fn_sb_push_u8));

  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(3));
  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem_u8(0)));
    f.instruction(&Instruction::LocalSet(4));

    // '"' or '\\'
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(b'"' as i32));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(b'\\' as i32));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b'\\' as i32));
      f.instruction(&Instruction::Call(fn_sb_push_u8));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::Call(fn_sb_push_u8));
    }
    f.instruction(&Instruction::Else);
    {
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Const(0x20));
      f.instruction(&Instruction::I32LtU);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b'\\' as i32));
        f.instruction(&Instruction::Call(fn_sb_push_u8));

        // \b (8), \t (9), \n (10), \f (12), \r (13), else \u00XX
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Const(0x0A));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b'n' as i32));
        f.instruction(&Instruction::Call(fn_sb_push_u8));
        f.instruction(&Instruction::Else);

        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Const(0x0D));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b'r' as i32));
        f.instruction(&Instruction::Call(fn_sb_push_u8));
        f.instruction(&Instruction::Else);

        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Const(0x09));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b't' as i32));
        f.instruction(&Instruction::Call(fn_sb_push_u8));
        f.instruction(&Instruction::Else);

        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Const(0x08));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b'b' as i32));
        f.instruction(&Instruction::Call(fn_sb_push_u8));
        f.instruction(&Instruction::Else);

        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Const(0x0C));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b'f' as i32));
        f.instruction(&Instruction::Call(fn_sb_push_u8));
        f.instruction(&Instruction::Else);

        for c in *b"u00" {
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(c as i32));
          f.instruction(&Instruction::Call(fn_sb_push_u8));
        }
        f.instruction(&Instruction::LocalGet(0));
        emit_hex_nibble_char(&mut f, 4, 4);
        f.instruction(&Instruction::Call(fn_sb_push_u8));
        f.instruction(&Instruction::LocalGet(0));
        emit_hex_nibble_char(&mut f, 4, 0);
        f.instruction(&Instruction::Call(fn_sb_push_u8));

        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);
      }
      f.instruction(&Instruction::Else);
      {
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::Call(fn_sb_push_u8));
      }
      f.instruction(&Instruction::End);
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(3));
    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(b'"' as i32));
  f.instruction(&Instruction::Call(fn_sb_push_u8));
  f.instruction(&Instruction::End);
  f
}

/// `$sb_push_cirru_token(sb: i32, src_ptr: i32, src_len: i32, prefix: i32)`
/// `prefix`: low byte is `b'|'` for String, `b':'` for Tag, `b'\''` for Symbol;
/// bit 8 (`0x100`) opts into leaving non-ASCII UTF-8 bytes (`>= 0x80`) unquoted for `str` display.
pub(super) fn build_fn_sb_push_cirru_token(fn_sb_push_u8: u32, fn_sb_push_bytes: u32) -> Function {
  // Param 0: sb, 1: src_ptr, 2: src_len, 3: prefix (low byte = prefix char, bit 8 = allow_non_ascii)
  // Locals: 4=i, 5=b, 6=needs_quote, 7=allow_non_ascii
  let mut f = Function::new([(4, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Const(0x100));
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::LocalSet(7));
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Const(0xFF));
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::LocalSet(3));

  // Empty string with `|` is valid bare `|`; empty `:tag` or `'sym` requires quotes.
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Eqz);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(b'|' as i32));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b'|' as i32));
      f.instruction(&Instruction::Call(fn_sb_push_u8));
    }
    f.instruction(&Instruction::Else);
    {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b'"' as i32));
      f.instruction(&Instruction::Call(fn_sb_push_u8));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::Call(fn_sb_push_u8));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b'"' as i32));
      f.instruction(&Instruction::Call(fn_sb_push_u8));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // Check if any byte requires quoting: b <= 0x20 || b == 0x7F || b in ['"', '\\', '(', ')', ';', ',', '$']
  // Non-ASCII UTF-8 bytes (>= 0x80) are valid in bare Cirru `|...` tokens.
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(6));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(4));
  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem_u8(0)));
    f.instruction(&Instruction::LocalTee(5));
    f.instruction(&Instruction::I32Const(0x20));
    f.instruction(&Instruction::I32LeU);
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(0x7F));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(0x80));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::I32Or);
    for special in *b"\"\\();,$" {
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32Const(special as i32));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::I32Or);
    }
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::LocalSet(6));
    f.instruction(&Instruction::Br(2));
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(4));
    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::I32Eqz);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::Call(fn_sb_push_u8));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::Call(fn_sb_push_bytes));
  }
  f.instruction(&Instruction::Else);
  {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(b'"' as i32));
    f.instruction(&Instruction::Call(fn_sb_push_u8));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::Call(fn_sb_push_u8));

    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(4));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load8U(mem_u8(0)));
      f.instruction(&Instruction::LocalSet(5));

      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32Const(b'"' as i32));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32Const(b'\\' as i32));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::I32Or);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b'\\' as i32));
        f.instruction(&Instruction::Call(fn_sb_push_u8));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::Call(fn_sb_push_u8));
      }
      f.instruction(&Instruction::Else);
      {
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Const(b'\n' as i32));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b'\\' as i32));
        f.instruction(&Instruction::Call(fn_sb_push_u8));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b'n' as i32));
        f.instruction(&Instruction::Call(fn_sb_push_u8));
        f.instruction(&Instruction::Else);

        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Const(b'\t' as i32));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b'\\' as i32));
        f.instruction(&Instruction::Call(fn_sb_push_u8));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b't' as i32));
        f.instruction(&Instruction::Call(fn_sb_push_u8));
        f.instruction(&Instruction::Else);

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::Call(fn_sb_push_u8));

        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);
      }
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(4));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(b'"' as i32));
    f.instruction(&Instruction::Call(fn_sb_push_u8));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);
  f
}

fn emit_decode_utf8_cp(f: &mut Function, ptr_local: u32, len_local: u32, i_local: u32, b0: u32, cp: u32, clen: u32) {
  f.instruction(&Instruction::LocalGet(ptr_local));
  f.instruction(&Instruction::LocalGet(i_local));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::I32Load8U(mem_u8(0)));
  f.instruction(&Instruction::LocalTee(b0));
  f.instruction(&Instruction::I32Const(0x80));
  f.instruction(&Instruction::I32LtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(b0));
    f.instruction(&Instruction::LocalSet(cp));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::LocalSet(clen));
  }
  f.instruction(&Instruction::Else);
  {
    // 2-byte UTF-8: (b0 & 0xE0) == 0xC0 && i + 1 < len
    f.instruction(&Instruction::LocalGet(b0));
    f.instruction(&Instruction::I32Const(0xE0));
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::I32Const(0xC0));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::LocalGet(i_local));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(len_local));
    f.instruction(&Instruction::I32LtU);
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(b0));
      f.instruction(&Instruction::I32Const(0x1F));
      f.instruction(&Instruction::I32And);
      f.instruction(&Instruction::I32Const(6));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::LocalGet(ptr_local));
      f.instruction(&Instruction::LocalGet(i_local));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load8U(mem_u8(1)));
      f.instruction(&Instruction::I32Const(0x3F));
      f.instruction(&Instruction::I32And);
      f.instruction(&Instruction::I32Or);
      f.instruction(&Instruction::LocalSet(cp));
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::LocalSet(clen));
    }
    f.instruction(&Instruction::Else);
    {
      // 3-byte UTF-8: (b0 & 0xF0) == 0xE0 && i + 2 < len
      f.instruction(&Instruction::LocalGet(b0));
      f.instruction(&Instruction::I32Const(0xF0));
      f.instruction(&Instruction::I32And);
      f.instruction(&Instruction::I32Const(0xE0));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::LocalGet(i_local));
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(len_local));
      f.instruction(&Instruction::I32LtU);
      f.instruction(&Instruction::I32And);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(b0));
        f.instruction(&Instruction::I32Const(0x0F));
        f.instruction(&Instruction::I32And);
        f.instruction(&Instruction::I32Const(12));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::LocalGet(ptr_local));
        f.instruction(&Instruction::LocalGet(i_local));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load8U(mem_u8(1)));
        f.instruction(&Instruction::I32Const(0x3F));
        f.instruction(&Instruction::I32And);
        f.instruction(&Instruction::I32Const(6));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Or);
        f.instruction(&Instruction::LocalGet(ptr_local));
        f.instruction(&Instruction::LocalGet(i_local));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load8U(mem_u8(2)));
        f.instruction(&Instruction::I32Const(0x3F));
        f.instruction(&Instruction::I32And);
        f.instruction(&Instruction::I32Or);
        f.instruction(&Instruction::LocalSet(cp));
        f.instruction(&Instruction::I32Const(3));
        f.instruction(&Instruction::LocalSet(clen));
      }
      f.instruction(&Instruction::Else);
      {
        // 4-byte UTF-8: (b0 & 0xF8) == 0xF0 && i + 3 < len
        f.instruction(&Instruction::LocalGet(b0));
        f.instruction(&Instruction::I32Const(0xF8));
        f.instruction(&Instruction::I32And);
        f.instruction(&Instruction::I32Const(0xF0));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::LocalGet(i_local));
        f.instruction(&Instruction::I32Const(3));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(len_local));
        f.instruction(&Instruction::I32LtU);
        f.instruction(&Instruction::I32And);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(b0));
          f.instruction(&Instruction::I32Const(0x07));
          f.instruction(&Instruction::I32And);
          f.instruction(&Instruction::I32Const(18));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::LocalGet(ptr_local));
          f.instruction(&Instruction::LocalGet(i_local));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::I32Load8U(mem_u8(1)));
          f.instruction(&Instruction::I32Const(0x3F));
          f.instruction(&Instruction::I32And);
          f.instruction(&Instruction::I32Const(12));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Or);
          f.instruction(&Instruction::LocalGet(ptr_local));
          f.instruction(&Instruction::LocalGet(i_local));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::I32Load8U(mem_u8(2)));
          f.instruction(&Instruction::I32Const(0x3F));
          f.instruction(&Instruction::I32And);
          f.instruction(&Instruction::I32Const(6));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Or);
          f.instruction(&Instruction::LocalGet(ptr_local));
          f.instruction(&Instruction::LocalGet(i_local));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::I32Load8U(mem_u8(3)));
          f.instruction(&Instruction::I32Const(0x3F));
          f.instruction(&Instruction::I32And);
          f.instruction(&Instruction::I32Or);
          f.instruction(&Instruction::LocalSet(cp));
          f.instruction(&Instruction::I32Const(4));
          f.instruction(&Instruction::LocalSet(clen));
        }
        f.instruction(&Instruction::Else);
        {
          f.instruction(&Instruction::LocalGet(b0));
          f.instruction(&Instruction::LocalSet(cp));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::LocalSet(clen));
        }
        f.instruction(&Instruction::End);
      }
      f.instruction(&Instruction::End);
    }
    f.instruction(&Instruction::End);
  }
  f.instruction(&Instruction::End);
}

fn emit_is_simple_cp(f: &mut Function, cp: u32) {
  let push_range = |f: &mut Function, lo: i32, hi: i32| {
    f.instruction(&Instruction::LocalGet(cp));
    f.instruction(&Instruction::I32Const(lo));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::LocalGet(cp));
    f.instruction(&Instruction::I32Const(hi));
    f.instruction(&Instruction::I32LeU);
    f.instruction(&Instruction::I32And);
  };
  push_range(f, b'0' as i32, b'9' as i32);
  push_range(f, b'A' as i32, b'Z' as i32);
  f.instruction(&Instruction::I32Or);
  push_range(f, b'a' as i32, b'z' as i32);
  f.instruction(&Instruction::I32Or);
  for ch in *b"-?.$,'" {
    f.instruction(&Instruction::LocalGet(cp));
    f.instruction(&Instruction::I32Const(ch as i32));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32Or);
  }
  for (lo, hi) in [
    (0x4E00, 0x9FFF),
    (0x3400, 0x4DBF),
    (0xF900, 0xFAFF),
    (0x20000, 0x2A6DF),
    (0x2A700, 0x2CEAF),
    (0x2F800, 0x2FA1F),
  ] {
    push_range(f, lo, hi);
    f.instruction(&Instruction::I32Or);
  }
}

/// `$sb_push_display_str(sb: i32, src_ptr: i32, src_len: i32)`
/// Formats a Calcit `String` matching Rust `Display for Calcit::Str`:
/// simple strings (`cirru_edn::is_simple_char` for every scalar) render as `|<text>`,
/// otherwise `"|<escaped>"` where simple scalars stay verbatim and others use `char::escape_default`.
pub(super) fn build_fn_sb_push_display_str(fn_sb_push_u8: u32, fn_sb_push_bytes: u32) -> Function {
  // Params: 0=sb, 1=src_ptr, 2=src_len
  // Locals: 3=i, 4=b0, 5=cp, 6=clen, 7=needs_quote, 8=shift, 9=nib, 10=started
  let mut f = Function::new([(8, ValType::I32)]);

  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(7));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(3));
  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    emit_decode_utf8_cp(&mut f, 1, 2, 3, 4, 5, 6);
    emit_is_simple_cp(&mut f, 5);
    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::LocalSet(7));
    f.instruction(&Instruction::Br(2));
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(3));
    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(7));
  f.instruction(&Instruction::I32Eqz);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(b'|' as i32));
    f.instruction(&Instruction::Call(fn_sb_push_u8));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::Call(fn_sb_push_bytes));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // Quoted display string: `"|..."`
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(b'"' as i32));
  f.instruction(&Instruction::Call(fn_sb_push_u8));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(b'|' as i32));
  f.instruction(&Instruction::Call(fn_sb_push_u8));

  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(3));
  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    emit_decode_utf8_cp(&mut f, 1, 2, 3, 4, 5, 6);
    emit_is_simple_cp(&mut f, 5);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::Call(fn_sb_push_bytes));
    }
    f.instruction(&Instruction::Else);
    {
      let emit_esc_char = |f: &mut Function, ch: u8| {
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b'\\' as i32));
        f.instruction(&Instruction::Call(fn_sb_push_u8));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(ch as i32));
        f.instruction(&Instruction::Call(fn_sb_push_u8));
      };
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32Const(b'\t' as i32));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::If(BlockType::Empty));
      emit_esc_char(&mut f, b't');
      f.instruction(&Instruction::Else);

      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32Const(b'\r' as i32));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::If(BlockType::Empty));
      emit_esc_char(&mut f, b'r');
      f.instruction(&Instruction::Else);

      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32Const(b'\n' as i32));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::If(BlockType::Empty));
      emit_esc_char(&mut f, b'n');
      f.instruction(&Instruction::Else);

      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32Const(b'\\' as i32));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::If(BlockType::Empty));
      emit_esc_char(&mut f, b'\\');
      f.instruction(&Instruction::Else);

      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32Const(b'"' as i32));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::If(BlockType::Empty));
      emit_esc_char(&mut f, b'"');
      f.instruction(&Instruction::Else);

      // Printable ASCII 0x20..=0x7E (note '\'' is already handled by is_simple_cp)
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32Const(0x20));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32Const(0x7E));
      f.instruction(&Instruction::I32LeU);
      f.instruction(&Instruction::I32And);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::Call(fn_sb_push_u8));
      }
      f.instruction(&Instruction::Else);
      {
        // Emit `\u{<hex>}`
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b'\\' as i32));
        f.instruction(&Instruction::Call(fn_sb_push_u8));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b'u' as i32));
        f.instruction(&Instruction::Call(fn_sb_push_u8));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b'{' as i32));
        f.instruction(&Instruction::Call(fn_sb_push_u8));

        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(b'0' as i32));
          f.instruction(&Instruction::Call(fn_sb_push_u8));
        }
        f.instruction(&Instruction::Else);
        {
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::LocalSet(10));
          f.instruction(&Instruction::I32Const(20));
          f.instruction(&Instruction::LocalSet(8));
          f.instruction(&Instruction::Block(BlockType::Empty));
          f.instruction(&Instruction::Loop(BlockType::Empty));
          {
            f.instruction(&Instruction::LocalGet(8));
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::I32LtS);
            f.instruction(&Instruction::BrIf(1));

            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::LocalGet(8));
            f.instruction(&Instruction::I32ShrU);
            f.instruction(&Instruction::I32Const(0xF));
            f.instruction(&Instruction::I32And);
            f.instruction(&Instruction::LocalTee(9));
            f.instruction(&Instruction::LocalGet(10));
            f.instruction(&Instruction::I32Or);
            f.instruction(&Instruction::If(BlockType::Empty));
            {
              f.instruction(&Instruction::I32Const(1));
              f.instruction(&Instruction::LocalSet(10));
              f.instruction(&Instruction::LocalGet(0));
              f.instruction(&Instruction::LocalGet(9));
              f.instruction(&Instruction::I32Const(b'0' as i32));
              f.instruction(&Instruction::I32Add);
              f.instruction(&Instruction::LocalGet(9));
              f.instruction(&Instruction::I32Const((b'a' as i32) - 10));
              f.instruction(&Instruction::I32Add);
              f.instruction(&Instruction::LocalGet(9));
              f.instruction(&Instruction::I32Const(10));
              f.instruction(&Instruction::I32LtU);
              f.instruction(&Instruction::Select);
              f.instruction(&Instruction::Call(fn_sb_push_u8));
            }
            f.instruction(&Instruction::End);

            f.instruction(&Instruction::LocalGet(8));
            f.instruction(&Instruction::I32Const(4));
            f.instruction(&Instruction::I32Sub);
            f.instruction(&Instruction::LocalSet(8));
            f.instruction(&Instruction::Br(0));
          }
          f.instruction(&Instruction::End);
          f.instruction(&Instruction::End);
        }
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b'}' as i32));
        f.instruction(&Instruction::Call(fn_sb_push_u8));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(3));
    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(b'"' as i32));
  f.instruction(&Instruction::Call(fn_sb_push_u8));
  f.instruction(&Instruction::End);
  f
}

/// `$sb_push_json_f64(sb: i32, val: f64)` -> marks NaN and infinity so the caller can clean up before trapping
pub(super) fn build_fn_sb_push_json_f64(fn_sb_push_bytes: u32, format: u32) -> Function {
  let mut f = Function::new([]);
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::F64Sub);
  f.instruction(&Instruction::F64Const(Ieee64::from(0.0)));
  f.instruction(&Instruction::F64Ne);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Store(mem_i32(SB_FAILED_OFFSET)));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);
  emit_push_finite_f64(&mut f, fn_sb_push_bytes, format, true);
  f.instruction(&Instruction::End);
  f
}

pub(super) fn build_fn_sb_push_edn_f64(io: u32, fn_sb_push_bytes: u32, format: u32) -> Function {
  let mut f = Function::new([(1, ValType::I32)]);
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::F64Abs);
  f.instruction(&Instruction::F64Const(Ieee64::from(f64::INFINITY)));
  f.instruction(&Instruction::F64Lt);
  f.instruction(&Instruction::If(BlockType::Empty));
  emit_push_finite_f64(&mut f, fn_sb_push_bytes, format, false);
  f.instruction(&Instruction::Else);
  // Preserve the EDN spellings for NaN and infinity.
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::Call(io + FN_F64_TO_STR));
  f.instruction(&Instruction::LocalSet(2));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(12));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::Call(fn_sb_push_bytes));
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::Call(io + FN_RC_DROP));
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);
  f
}

fn emit_push_finite_f64(f: &mut Function, fn_sb_push_bytes: u32, format: u32, normalize_zero: bool) {
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(number_format::NUMBER_SCRATCH));
  f.instruction(&Instruction::LocalGet(1));
  if normalize_zero {
    f.instruction(&Instruction::F64Const(Ieee64::from(0.0)));
    f.instruction(&Instruction::F64Add);
  }
  f.instruction(&Instruction::I32Const(number_format::NUMBER_SCRATCH));
  f.instruction(&Instruction::Call(format));
  f.instruction(&Instruction::Call(fn_sb_push_bytes));
}

/// `$sb_finish(sb: i32) -> str_ptr: i32`
/// Stores final `len` into `buf_ptr + 8`, frees the 24-byte `sb` wrapper, and returns `buf_ptr` (`rc = 1`).
pub(super) fn build_fn_sb_finish(io: u32) -> Function {
  // Param 0: sb; Local 1: buf_ptr
  let mut f = Function::new([(1, ValType::I32)]);
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalTee(1));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(12)));
  f.instruction(&Instruction::I32Store(mem_i32(8)));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::Call(io + FN_FREE));

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::End);
  f
}

/// `$sb_free(sb: i32)` -> frees both `buf_ptr` and `sb` on abort/error paths.
pub(super) fn build_fn_sb_free(io: u32) -> Function {
  let mut f = Function::new([]);
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Eqz);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::Call(io + FN_FREE));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::Call(io + FN_FREE));
  f.instruction(&Instruction::End);
  f
}
