//! Number slice parsers and RFC 8259 JSON parser.

use std::sync::Arc;

use calcit_core::calcit::CalcitTypeAnnotation;
use cirru_edn::EdnTag;
use wasm_encoder::{BlockType, Function, Ieee64, Instruction, ValType};

use crate::perceus_codegen::{
  CompileEnv, DESC_LIST_HEAP, FN_ALLOC, FN_FREE, FN_LIST_PREPARE_APPEND, FN_MAP_PREPARE_INSERT, FN_MAP_PREPARE_OVERWRITE, FN_RC_DROP,
  FN_STR_EQ_BORROW, FN_STR_FROM_RODATA, PerceusCodegenError, map_desc_id, mem_f64, mem_i32, mem_u8,
};

use super::{CodecModulePlan, result_str_err_type};

pub(super) fn build_fn_parse_num_slice(parse: u32) -> Function {
  let mut f = Function::new([(3, ValType::I32), (1, ValType::F64)]);
  let pos = 3;
  let byte = 4;
  let start = 5;
  let value = 6;

  let fail = |f: &mut Function| {
    f.instruction(&Instruction::I32Const(-1));
    f.instruction(&Instruction::Return);
  };
  // An out-of-input byte is not a number character.
  let peek = |f: &mut Function| {
    f.instruction(&Instruction::LocalGet(pos));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32LtU);
    f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(pos));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem_u8(0)));
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::LocalSet(byte));
  };
  let bump = |f: &mut Function| {
    f.instruction(&Instruction::LocalGet(pos));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(pos));
    peek(f);
  };
  let digit = |f: &mut Function| {
    f.instruction(&Instruction::LocalGet(byte));
    f.instruction(&Instruction::I32Const(b'0' as i32));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::I32Const(9));
    f.instruction(&Instruction::I32LeU);
  };
  let accept_any = |f: &mut Function, first: u8, second: u8| {
    f.instruction(&Instruction::LocalGet(byte));
    f.instruction(&Instruction::I32Const(i32::from(first)));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::LocalGet(byte));
    f.instruction(&Instruction::I32Const(i32::from(second)));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32Or);
  };
  let digits = |f: &mut Function| {
    f.instruction(&Instruction::LocalGet(pos));
    f.instruction(&Instruction::LocalSet(start));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    digit(f);
    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::BrIf(1));
    bump(f);
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::LocalGet(pos));
    f.instruction(&Instruction::LocalGet(start));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    fail(f);
    f.instruction(&Instruction::End);
  };

  peek(&mut f);
  f.instruction(&Instruction::LocalGet(byte));
  f.instruction(&Instruction::I32Const(b'-' as i32));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  bump(&mut f);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(byte));
  f.instruction(&Instruction::I32Const(b'0' as i32));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  bump(&mut f);
  digit(&mut f);
  f.instruction(&Instruction::If(BlockType::Empty));
  fail(&mut f);
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::Else);
  digits(&mut f);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(byte));
  f.instruction(&Instruction::I32Const(b'.' as i32));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  bump(&mut f);
  digits(&mut f);
  f.instruction(&Instruction::End);

  accept_any(&mut f, b'e', b'E');
  f.instruction(&Instruction::If(BlockType::Empty));
  bump(&mut f);
  accept_any(&mut f, b'+', b'-');
  f.instruction(&Instruction::If(BlockType::Empty));
  bump(&mut f);
  f.instruction(&Instruction::End);
  digits(&mut f);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::LocalGet(pos));
  f.instruction(&Instruction::Call(parse));
  f.instruction(&Instruction::LocalTee(value));
  f.instruction(&Instruction::LocalGet(value));
  f.instruction(&Instruction::F64Sub);
  f.instruction(&Instruction::F64Const(Ieee64::from(0.0)));
  f.instruction(&Instruction::F64Ne);
  f.instruction(&Instruction::If(BlockType::Empty));
  fail(&mut f);
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::LocalGet(value));
  f.instruction(&Instruction::F64Store(mem_f64(0)));
  f.instruction(&Instruction::LocalGet(pos));
  f.instruction(&Instruction::End);
  f
}

/// Validate the complete EDN leaf with the native float grammar.
pub(super) fn build_fn_parse_edn_number(validate: u32, parse: u32) -> Function {
  let mut f = Function::new([]);
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::Call(validate));
  f.instruction(&Instruction::F64Const(Ieee64::from(0.0)));
  f.instruction(&Instruction::F64Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::Call(parse));
  f.instruction(&Instruction::F64Store(mem_f64(0)));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::End);
  f
}

/// `$json_skip_ws(base: i32, s_len: i32, pos: i32) -> new_pos: i32`
pub(super) fn build_fn_json_skip_ws() -> Function {
  // Params: 0=base, 1=s_len, 2=pos; Local 3=b
  let mut f = Function::new([(1, ValType::I32)]);
  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem_u8(0)));
    f.instruction(&Instruction::LocalTee(3));
    f.instruction(&Instruction::I32Const(b' ' as i32));
    f.instruction(&Instruction::I32Eq);
    for ws in *b"\n\r\t" {
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Const(ws as i32));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::I32Or);
    }
    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(2));
    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::End);
  f
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_parse_hex_digits(
  f: &mut Function,
  base: u32,
  s_len: u32,
  pos: u32,
  d_tmp: u32,
  acc: u32,
  cnt: u32,
  ok: u32,
  digits: i32,
) {
  // Parses a fixed number of hex digits starting at `base + pos` and advances `pos`. Sets `ok = 1` or `0`.
  f.instruction(&Instruction::LocalGet(pos));
  f.instruction(&Instruction::I32Const(digits));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalGet(s_len));
  f.instruction(&Instruction::I32GtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(ok));
  }
  f.instruction(&Instruction::Else);
  {
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::LocalSet(ok));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(acc));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(cnt));

    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(cnt));
      f.instruction(&Instruction::I32Const(digits));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(base));
      f.instruction(&Instruction::LocalGet(pos));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load8U(mem_u8(0)));
      f.instruction(&Instruction::LocalSet(d_tmp));

      // '0'..'9'
      f.instruction(&Instruction::LocalGet(d_tmp));
      f.instruction(&Instruction::I32Const(b'0' as i32));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::LocalGet(d_tmp));
      f.instruction(&Instruction::I32Const(b'9' as i32));
      f.instruction(&Instruction::I32LeU);
      f.instruction(&Instruction::I32And);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(d_tmp));
        f.instruction(&Instruction::I32Const(b'0' as i32));
        f.instruction(&Instruction::I32Sub);
        f.instruction(&Instruction::LocalSet(d_tmp));
      }
      f.instruction(&Instruction::Else);
      {
        // 'a'..'f'
        f.instruction(&Instruction::LocalGet(d_tmp));
        f.instruction(&Instruction::I32Const(b'a' as i32));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::LocalGet(d_tmp));
        f.instruction(&Instruction::I32Const(b'f' as i32));
        f.instruction(&Instruction::I32LeU);
        f.instruction(&Instruction::I32And);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(d_tmp));
          f.instruction(&Instruction::I32Const((b'a' - 10) as i32));
          f.instruction(&Instruction::I32Sub);
          f.instruction(&Instruction::LocalSet(d_tmp));
        }
        f.instruction(&Instruction::Else);
        {
          // 'A'..'F'
          f.instruction(&Instruction::LocalGet(d_tmp));
          f.instruction(&Instruction::I32Const(b'A' as i32));
          f.instruction(&Instruction::I32GeU);
          f.instruction(&Instruction::LocalGet(d_tmp));
          f.instruction(&Instruction::I32Const(b'F' as i32));
          f.instruction(&Instruction::I32LeU);
          f.instruction(&Instruction::I32And);
          f.instruction(&Instruction::If(BlockType::Empty));
          {
            f.instruction(&Instruction::LocalGet(d_tmp));
            f.instruction(&Instruction::I32Const((b'A' - 10) as i32));
            f.instruction(&Instruction::I32Sub);
            f.instruction(&Instruction::LocalSet(d_tmp));
          }
          f.instruction(&Instruction::Else);
          {
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::LocalSet(ok));
            f.instruction(&Instruction::Br(4));
          }
          f.instruction(&Instruction::End);
        }
        f.instruction(&Instruction::End);
      }
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(acc));
      f.instruction(&Instruction::I32Const(4));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::LocalGet(d_tmp));
      f.instruction(&Instruction::I32Or);
      f.instruction(&Instruction::LocalSet(acc));

      f.instruction(&Instruction::LocalGet(pos));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(pos));
      f.instruction(&Instruction::LocalGet(cnt));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(cnt));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);
  }
  f.instruction(&Instruction::End);
}

/// `$json_parse_str(base: i32, s_len: i32, state_box: i32, out_str_offset: i32) -> ok: i32`
/// Reads `pos` from `state_box + 8` (must point at `'"'`), writes updated `pos` to `state_box + 8`
/// and newly allocated `DESC_STRING` (`rc = 1`) to `state_box + out_str_offset`.
pub(super) fn build_fn_json_parse_str(plan: &CodecModulePlan) -> Function {
  // Params: 0=base, 1=s_len, 2=state_box, 3=out_off
  // Locals: 4=pos, 5=sb, 6=b, 7=u1, 8=u2, 9=d_tmp, 10=cnt, 11=ok, 12=cp
  let mut f = Function::new([(9, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalTee(4));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32GeU);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::I32Load8U(mem_u8(0)));
  f.instruction(&Instruction::I32Const(b'"' as i32));
  f.instruction(&Instruction::I32Ne);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalSet(4));

  f.instruction(&Instruction::Call(plan.fn_sb_new));
  f.instruction(&Instruction::LocalSet(5));

  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::Call(plan.fn_sb_free));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem_u8(0)));
    f.instruction(&Instruction::LocalSet(6));

    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(4));

    // Closing quote
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(b'"' as i32));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Store(mem_i32(8)));

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::Call(plan.fn_sb_finish));
      f.instruction(&Instruction::I32Store(mem_i32(0)));

      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::Return);
    }
    f.instruction(&Instruction::End);

    // Reject unescaped control chars < 0x20
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(0x20));
    f.instruction(&Instruction::I32LtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::Call(plan.fn_sb_free));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(b'\\' as i32));
    f.instruction(&Instruction::I32Ne);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
    }
    f.instruction(&Instruction::Else);
    {
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::Call(plan.fn_sb_free));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load8U(mem_u8(0)));
      f.instruction(&Instruction::LocalSet(6));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(4));

      let mut esc_open = 0usize;
      for (ch, out_b) in [
        (b'"', b'"'),
        (b'\\', b'\\'),
        (b'/', b'/'),
        (b'b', 0x08),
        (b'f', 0x0C),
        (b'n', b'\n'),
        (b'r', b'\r'),
        (b't', b'\t'),
      ] {
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Const(ch as i32));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Empty));
        esc_open += 1;
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Const(out_b as i32));
        f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
        f.instruction(&Instruction::Else);
      }

      // '\uXXXX'
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(b'u' as i32));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        emit_parse_hex_digits(&mut f, 0, 1, 4, 9, 7, 10, 11, 4);
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::Call(plan.fn_sb_free));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        // Surrogate check
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(0xD800));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(0xDBFF));
        f.instruction(&Instruction::I32LeU);
        f.instruction(&Instruction::I32And);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
          // High surrogate: require `\uDC00..DFFF`
          f.instruction(&Instruction::LocalGet(4));
          f.instruction(&Instruction::I32Const(2));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::I32GtU);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(5));
          f.instruction(&Instruction::Call(plan.fn_sb_free));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::LocalGet(4));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::I32Load8U(mem_u8(0)));
          f.instruction(&Instruction::I32Const(b'\\' as i32));
          f.instruction(&Instruction::I32Ne);
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::LocalGet(4));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::I32Load8U(mem_u8(1)));
          f.instruction(&Instruction::I32Const(b'u' as i32));
          f.instruction(&Instruction::I32Ne);
          f.instruction(&Instruction::I32Or);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(5));
          f.instruction(&Instruction::Call(plan.fn_sb_free));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::LocalGet(4));
          f.instruction(&Instruction::I32Const(2));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalSet(4));
          emit_parse_hex_digits(&mut f, 0, 1, 4, 9, 8, 10, 11, 4);
          f.instruction(&Instruction::LocalGet(11));
          f.instruction(&Instruction::I32Eqz);
          f.instruction(&Instruction::LocalGet(8));
          f.instruction(&Instruction::I32Const(0xDC00));
          f.instruction(&Instruction::I32LtU);
          f.instruction(&Instruction::I32Or);
          f.instruction(&Instruction::LocalGet(8));
          f.instruction(&Instruction::I32Const(0xDFFF));
          f.instruction(&Instruction::I32GtU);
          f.instruction(&Instruction::I32Or);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(5));
          f.instruction(&Instruction::Call(plan.fn_sb_free));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);

          // cp = 0x10000 + (((u1 - 0xD800) << 10) | (u2 - 0xDC00))
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(0xD800));
          f.instruction(&Instruction::I32Sub);
          f.instruction(&Instruction::I32Const(10));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::LocalGet(8));
          f.instruction(&Instruction::I32Const(0xDC00));
          f.instruction(&Instruction::I32Sub);
          f.instruction(&Instruction::I32Or);
          f.instruction(&Instruction::I32Const(0x10000));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalSet(12));
        }
        f.instruction(&Instruction::Else);
        {
          // Reject lone low surrogate
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(0xDC00));
          f.instruction(&Instruction::I32GeU);
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(0xDFFF));
          f.instruction(&Instruction::I32LeU);
          f.instruction(&Instruction::I32And);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(5));
          f.instruction(&Instruction::Call(plan.fn_sb_free));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::LocalSet(12));
        }
        f.instruction(&Instruction::End);

        // Push UTF-8 encoded `cp` (1..4 bytes)
        f.instruction(&Instruction::LocalGet(12));
        f.instruction(&Instruction::I32Const(0x7F));
        f.instruction(&Instruction::I32LeU);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(5));
          f.instruction(&Instruction::LocalGet(12));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
        }
        f.instruction(&Instruction::Else);
        {
          f.instruction(&Instruction::LocalGet(12));
          f.instruction(&Instruction::I32Const(0x7FF));
          f.instruction(&Instruction::I32LeU);
          f.instruction(&Instruction::If(BlockType::Empty));
          {
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::LocalGet(12));
            f.instruction(&Instruction::I32Const(6));
            f.instruction(&Instruction::I32ShrU);
            f.instruction(&Instruction::I32Const(0xC0));
            f.instruction(&Instruction::I32Or);
            f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::LocalGet(12));
            f.instruction(&Instruction::I32Const(0x3F));
            f.instruction(&Instruction::I32And);
            f.instruction(&Instruction::I32Const(0x80));
            f.instruction(&Instruction::I32Or);
            f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          }
          f.instruction(&Instruction::Else);
          {
            f.instruction(&Instruction::LocalGet(12));
            f.instruction(&Instruction::I32Const(0xFFFF));
            f.instruction(&Instruction::I32LeU);
            f.instruction(&Instruction::If(BlockType::Empty));
            {
              f.instruction(&Instruction::LocalGet(5));
              f.instruction(&Instruction::LocalGet(12));
              f.instruction(&Instruction::I32Const(12));
              f.instruction(&Instruction::I32ShrU);
              f.instruction(&Instruction::I32Const(0xE0));
              f.instruction(&Instruction::I32Or);
              f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

              f.instruction(&Instruction::LocalGet(5));
              f.instruction(&Instruction::LocalGet(12));
              f.instruction(&Instruction::I32Const(6));
              f.instruction(&Instruction::I32ShrU);
              f.instruction(&Instruction::I32Const(0x3F));
              f.instruction(&Instruction::I32And);
              f.instruction(&Instruction::I32Const(0x80));
              f.instruction(&Instruction::I32Or);
              f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

              f.instruction(&Instruction::LocalGet(5));
              f.instruction(&Instruction::LocalGet(12));
              f.instruction(&Instruction::I32Const(0x3F));
              f.instruction(&Instruction::I32And);
              f.instruction(&Instruction::I32Const(0x80));
              f.instruction(&Instruction::I32Or);
              f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
            }
            f.instruction(&Instruction::Else);
            {
              f.instruction(&Instruction::LocalGet(5));
              f.instruction(&Instruction::LocalGet(12));
              f.instruction(&Instruction::I32Const(18));
              f.instruction(&Instruction::I32ShrU);
              f.instruction(&Instruction::I32Const(0xF0));
              f.instruction(&Instruction::I32Or);
              f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

              f.instruction(&Instruction::LocalGet(5));
              f.instruction(&Instruction::LocalGet(12));
              f.instruction(&Instruction::I32Const(12));
              f.instruction(&Instruction::I32ShrU);
              f.instruction(&Instruction::I32Const(0x3F));
              f.instruction(&Instruction::I32And);
              f.instruction(&Instruction::I32Const(0x80));
              f.instruction(&Instruction::I32Or);
              f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

              f.instruction(&Instruction::LocalGet(5));
              f.instruction(&Instruction::LocalGet(12));
              f.instruction(&Instruction::I32Const(6));
              f.instruction(&Instruction::I32ShrU);
              f.instruction(&Instruction::I32Const(0x3F));
              f.instruction(&Instruction::I32And);
              f.instruction(&Instruction::I32Const(0x80));
              f.instruction(&Instruction::I32Or);
              f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

              f.instruction(&Instruction::LocalGet(5));
              f.instruction(&Instruction::LocalGet(12));
              f.instruction(&Instruction::I32Const(0x3F));
              f.instruction(&Instruction::I32And);
              f.instruction(&Instruction::I32Const(0x80));
              f.instruction(&Instruction::I32Or);
              f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
            }
            f.instruction(&Instruction::End);
          }
          f.instruction(&Instruction::End);
        }
        f.instruction(&Instruction::End);
      }
      f.instruction(&Instruction::Else);
      {
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::Call(plan.fn_sb_free));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
      }
      f.instruction(&Instruction::End);

      for _ in 0..esc_open {
        f.instruction(&Instruction::End);
      }
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::End);
  f
}

/// `$json_parse_val(base: i32, s_len: i32, state_box: i32, depth: i32) -> ok: i32`
/// `state_box`: 24-byte block `[rc, size, pos @ +8, out_jv @ +12, f64_scratch @ +16]`.
pub(super) fn build_fn_json_parse_val(plan: &CodecModulePlan, env: &CompileEnv<'_>) -> Result<Function, PerceusCodegenError> {
  let io = env.import_offset;
  let jv_ty = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/JsonValue"), Arc::new(Vec::new()));
  let layout = env
    .registry
    .lookup_enum_spec(None, &jv_ty, None)
    .ok_or_else(|| PerceusCodegenError::new("$json_parse_val", "missing JsonValue layout"))?;
  let v_null = layout.resolve_variant_index(&EdnTag::new("null"), None).unwrap_or(0) as i32;
  let v_bool = layout.resolve_variant_index(&EdnTag::new("bool"), None).unwrap_or(1) as i32;
  let v_num = layout.resolve_variant_index(&EdnTag::new("number"), None).unwrap_or(2) as i32;
  let v_str = layout.resolve_variant_index(&EdnTag::new("string"), None).unwrap_or(3) as i32;
  let v_arr = layout.resolve_variant_index(&EdnTag::new("array"), None).unwrap_or(4) as i32;
  let v_obj = layout.resolve_variant_index(&EdnTag::new("object"), None).unwrap_or(5) as i32;

  // Params: 0=base, 1=s_len, 2=state_box, 3=depth
  // Locals: 4=pos, 5=b, 6=jv, 7=coll, 8=elem_or_val, 9=key_str, 10=i, 11=len, 12=found_idx, 13=consumed
  let mut f = Function::new([(10, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Const(64));
  f.instruction(&Instruction::I32GtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::Call(plan.fn_json_skip_ws));
  f.instruction(&Instruction::LocalTee(4));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32GeU);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Store(mem_i32(8)));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::I32Load8U(mem_u8(0)));
  f.instruction(&Instruction::LocalSet(5));

  // 'n' -> null
  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::I32Const(b'n' as i32));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    for (off, ch) in [(1, b'u'), (2, b'l'), (3, b'l')] {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load8U(mem_u8(off)));
      f.instruction(&Instruction::I32Const(ch as i32));
      f.instruction(&Instruction::I32Ne);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);
    }

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Store(mem_i32(8)));

    f.instruction(&Instruction::I32Const(layout.total_bytes));
    f.instruction(&Instruction::Call(io + FN_ALLOC));
    f.instruction(&Instruction::LocalTee(6));
    f.instruction(&Instruction::I32Const(layout.kind_and_size));
    f.instruction(&Instruction::I32Store(mem_i32(4)));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(v_null));
    f.instruction(&Instruction::I32Store(mem_i32(8)));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Store(mem_i32(12)));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // 't' -> true
  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::I32Const(b't' as i32));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    for (off, ch) in [(1, b'r'), (2, b'u'), (3, b'e')] {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load8U(mem_u8(off)));
      f.instruction(&Instruction::I32Const(ch as i32));
      f.instruction(&Instruction::I32Ne);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);
    }

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Store(mem_i32(8)));

    f.instruction(&Instruction::I32Const(layout.total_bytes));
    f.instruction(&Instruction::Call(io + FN_ALLOC));
    f.instruction(&Instruction::LocalTee(6));
    f.instruction(&Instruction::I32Const(layout.kind_and_size));
    f.instruction(&Instruction::I32Store(mem_i32(4)));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(v_bool));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Store(mem_i32(16)));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Store(mem_i32(12)));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // 'f' -> false
  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::I32Const(b'f' as i32));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(5));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    for (off, ch) in [(1, b'a'), (2, b'l'), (3, b's'), (4, b'e')] {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load8U(mem_u8(off)));
      f.instruction(&Instruction::I32Const(ch as i32));
      f.instruction(&Instruction::I32Ne);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);
    }

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(5));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Store(mem_i32(8)));

    f.instruction(&Instruction::I32Const(layout.total_bytes));
    f.instruction(&Instruction::Call(io + FN_ALLOC));
    f.instruction(&Instruction::LocalTee(6));
    f.instruction(&Instruction::I32Const(layout.kind_and_size));
    f.instruction(&Instruction::I32Store(mem_i32(4)));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(v_bool));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32Store(mem_i32(16)));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Store(mem_i32(12)));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // '"' -> string
  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::I32Const(b'"' as i32));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(12));
    f.instruction(&Instruction::Call(plan.fn_json_parse_str));
    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Load(mem_i32(12)));
    f.instruction(&Instruction::LocalSet(9));

    f.instruction(&Instruction::I32Const(layout.total_bytes));
    f.instruction(&Instruction::Call(io + FN_ALLOC));
    f.instruction(&Instruction::LocalTee(6));
    f.instruction(&Instruction::I32Const(layout.kind_and_size));
    f.instruction(&Instruction::I32Store(mem_i32(4)));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(v_str));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Store(mem_i32(16)));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Store(mem_i32(12)));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // '[' -> array
  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::I32Const(b'[' as i32));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    // Allocate empty List<JsonValue> (16 bytes, DESC_LIST_HEAP)
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::Call(io + FN_ALLOC));
    f.instruction(&Instruction::LocalTee(7));
    f.instruction(&Instruction::I32Const((16 << 16) | DESC_LIST_HEAP));
    f.instruction(&Instruction::I32Store(mem_i32(4)));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32Store(mem_i32(12)));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::Call(plan.fn_json_skip_ws));
    f.instruction(&Instruction::LocalTee(4));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::Call(io + FN_RC_DROP));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    // Empty array `[]`
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem_u8(0)));
    f.instruction(&Instruction::I32Const(b']' as i32));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Store(mem_i32(8)));
    }
    f.instruction(&Instruction::Else);
    {
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Store(mem_i32(8)));

      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::Call(plan.fn_json_parse_val));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::Call(io + FN_RC_DROP));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Load(mem_i32(12)));
        f.instruction(&Instruction::LocalSet(8));

        // Append elem `8` to list `7`
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(11));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(DESC_LIST_HEAP));
        f.instruction(&Instruction::Call(io + FN_LIST_PREPARE_APPEND));
        f.instruction(&Instruction::LocalTee(7));
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::I32Const(3));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32Store(mem_i32(16)));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::Call(plan.fn_json_skip_ws));
        f.instruction(&Instruction::LocalTee(4));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::Call(io + FN_RC_DROP));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load8U(mem_u8(0)));
        f.instruction(&Instruction::LocalTee(5));
        f.instruction(&Instruction::I32Const(b',' as i32));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Store(mem_i32(8)));
        f.instruction(&Instruction::Br(1));
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Const(b']' as i32));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Store(mem_i32(8)));
        f.instruction(&Instruction::Br(2));
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::Call(io + FN_RC_DROP));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::I32Const(layout.total_bytes));
    f.instruction(&Instruction::Call(io + FN_ALLOC));
    f.instruction(&Instruction::LocalTee(6));
    f.instruction(&Instruction::I32Const(layout.kind_and_size));
    f.instruction(&Instruction::I32Store(mem_i32(4)));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(v_arr));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Store(mem_i32(16)));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Store(mem_i32(12)));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // '{' -> object Map<String, JsonValue>
  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::I32Const(b'{' as i32));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    let m_desc = map_desc_id(true, true);
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::Call(io + FN_ALLOC));
    f.instruction(&Instruction::LocalTee(7));
    f.instruction(&Instruction::I32Const((16 << 16) | (m_desc & 0xFFFF)));
    f.instruction(&Instruction::I32Store(mem_i32(4)));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32Store(mem_i32(12)));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::Call(plan.fn_json_skip_ws));
    f.instruction(&Instruction::LocalTee(4));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::Call(io + FN_RC_DROP));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem_u8(0)));
    f.instruction(&Instruction::I32Const(b'}' as i32));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Store(mem_i32(8)));
    }
    f.instruction(&Instruction::Else);
    {
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Store(mem_i32(8)));

      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::Call(plan.fn_json_skip_ws));
        f.instruction(&Instruction::LocalSet(4));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Store(mem_i32(8)));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Const(12));
        f.instruction(&Instruction::Call(plan.fn_json_parse_str));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::Call(io + FN_RC_DROP));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Load(mem_i32(12)));
        f.instruction(&Instruction::LocalSet(9));

        // Expect ':'
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::Call(plan.fn_json_skip_ws));
        f.instruction(&Instruction::LocalTee(4));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::Call(io + FN_RC_DROP));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::Call(io + FN_RC_DROP));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load8U(mem_u8(0)));
        f.instruction(&Instruction::I32Const(b':' as i32));
        f.instruction(&Instruction::I32Ne);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::Call(io + FN_RC_DROP));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::Call(io + FN_RC_DROP));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Store(mem_i32(8)));

        // Parse value
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::Call(plan.fn_json_parse_val));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::Call(io + FN_RC_DROP));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::Call(io + FN_RC_DROP));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Load(mem_i32(12)));
        f.instruction(&Instruction::LocalSet(8));

        // Insert or overwrite `(key_str=9, val=8)` in `map=7`
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(11));
        f.instruction(&Instruction::I32Const(-1));
        f.instruction(&Instruction::LocalSet(12));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(10));
        f.instruction(&Instruction::Block(BlockType::Empty));
        f.instruction(&Instruction::Loop(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(10));
          f.instruction(&Instruction::LocalGet(11));
          f.instruction(&Instruction::I32GeU);
          f.instruction(&Instruction::BrIf(1));

          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::LocalGet(10));
          f.instruction(&Instruction::I32Const(4));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::I32Load(mem_i32(16)));
          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::Call(io + FN_STR_EQ_BORROW));
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(10));
          f.instruction(&Instruction::LocalSet(12));
          f.instruction(&Instruction::Br(2));
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::LocalGet(10));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalSet(10));
          f.instruction(&Instruction::Br(0));
        }
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(12));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32GeS);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::LocalGet(12));
          f.instruction(&Instruction::I32Const(m_desc));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::Call(io + FN_MAP_PREPARE_OVERWRITE));
          f.instruction(&Instruction::LocalTee(7));
          f.instruction(&Instruction::LocalGet(12));
          f.instruction(&Instruction::I32Const(4));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalTee(10));
          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::I32Store(mem_i32(16)));
          f.instruction(&Instruction::LocalGet(10));
          f.instruction(&Instruction::LocalGet(8));
          f.instruction(&Instruction::I32Store(mem_i32(24)));
        }
        f.instruction(&Instruction::Else);
        {
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(m_desc));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::Call(io + FN_MAP_PREPARE_INSERT));
          f.instruction(&Instruction::LocalTee(7));
          f.instruction(&Instruction::LocalGet(11));
          f.instruction(&Instruction::I32Const(4));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalTee(10));
          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::I32Store(mem_i32(16)));
          f.instruction(&Instruction::LocalGet(10));
          f.instruction(&Instruction::LocalGet(8));
          f.instruction(&Instruction::I32Store(mem_i32(24)));
        }
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::Call(plan.fn_json_skip_ws));
        f.instruction(&Instruction::LocalTee(4));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::Call(io + FN_RC_DROP));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load8U(mem_u8(0)));
        f.instruction(&Instruction::LocalTee(5));
        f.instruction(&Instruction::I32Const(b',' as i32));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Store(mem_i32(8)));
        f.instruction(&Instruction::Br(1));
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Const(b'}' as i32));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Store(mem_i32(8)));
        f.instruction(&Instruction::Br(2));
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::Call(io + FN_RC_DROP));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::I32Const(layout.total_bytes));
    f.instruction(&Instruction::Call(io + FN_ALLOC));
    f.instruction(&Instruction::LocalTee(6));
    f.instruction(&Instruction::I32Const(layout.kind_and_size));
    f.instruction(&Instruction::I32Store(mem_i32(4)));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(v_obj));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Store(mem_i32(16)));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Store(mem_i32(12)));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // Number: '-' or '0'..'9'
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Sub);
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(16));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::Call(plan.fn_parse_num_slice));
  f.instruction(&Instruction::LocalTee(13));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32LeS);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::LocalGet(13));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::I32Store(mem_i32(8)));

  f.instruction(&Instruction::I32Const(layout.total_bytes));
  f.instruction(&Instruction::Call(io + FN_ALLOC));
  f.instruction(&Instruction::LocalTee(6));
  f.instruction(&Instruction::I32Const(layout.kind_and_size));
  f.instruction(&Instruction::I32Store(mem_i32(4)));
  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::I32Const(v_num));
  f.instruction(&Instruction::I32Store(mem_i32(8)));
  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::F64Load(mem_f64(16)));
  f.instruction(&Instruction::F64Store(mem_f64(16)));

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::I32Store(mem_i32(12)));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::End);
  Ok(f)
}

/// `$json_parse_entry(str_ptr: i32) -> Result<JsonValue, String>: i32`
/// Consumes `str_ptr` (`FN_RC_DROP`) before returning!
pub(super) fn build_fn_json_parse_entry(plan: &CodecModulePlan, env: &CompileEnv<'_>) -> Result<Function, PerceusCodegenError> {
  let io = env.import_offset;
  let jv_ty = Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("calcit.core/JsonValue"),
    Arc::new(Vec::new()),
  ));
  let res_ty = result_str_err_type(jv_ty);
  let r_layout = env
    .registry
    .lookup_enum_spec(None, res_ty.as_ref(), None)
    .ok_or_else(|| PerceusCodegenError::new("$json_parse_entry", "missing Result<JsonValue, String> layout"))?;
  let ok_idx = r_layout.resolve_variant_index(&EdnTag::new("ok"), None).unwrap_or(0) as i32;
  let err_idx = r_layout.resolve_variant_index(&EdnTag::new("err"), None).unwrap_or(1) as i32;
  let (err_addr, err_len) = env.registry.lookup_string(b"invalid JSON syntax");

  // Param 0: str_ptr; Locals: 1=state_box, 2=base, 3=s_len, 4=ok, 5=jv, 6=res_ptr, 7=end_pos
  let mut f = Function::new([(7, ValType::I32)]);

  f.instruction(&Instruction::I32Const(24));
  f.instruction(&Instruction::Call(io + FN_ALLOC));
  f.instruction(&Instruction::LocalTee(1));
  f.instruction(&Instruction::I32Const(24 << 16));
  f.instruction(&Instruction::I32Store(mem_i32(4)));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32Store(mem_i32(8)));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(12));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalSet(2));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalSet(3));

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::Call(plan.fn_json_parse_val));
  f.instruction(&Instruction::LocalTee(4));
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Load(mem_i32(12)));
    f.instruction(&Instruction::LocalSet(5));

    // Reject trailing non-whitespace tokens!
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::Call(plan.fn_json_skip_ws));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Ne);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::Call(io + FN_RC_DROP));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::LocalSet(4));
    }
    f.instruction(&Instruction::End);
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::Call(io + FN_FREE));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::Call(io + FN_RC_DROP));

  f.instruction(&Instruction::I32Const(r_layout.total_bytes));
  f.instruction(&Instruction::Call(io + FN_ALLOC));
  f.instruction(&Instruction::LocalTee(6));
  f.instruction(&Instruction::I32Const(r_layout.kind_and_size));
  f.instruction(&Instruction::I32Store(mem_i32(4)));

  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(ok_idx));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Store(mem_i32(16)));
  }
  f.instruction(&Instruction::Else);
  {
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(err_idx));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(err_addr));
    f.instruction(&Instruction::I32Const(err_len));
    f.instruction(&Instruction::Call(io + FN_STR_FROM_RODATA));
    f.instruction(&Instruction::I32Store(mem_i32(16)));
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::End);
  Ok(f)
}
