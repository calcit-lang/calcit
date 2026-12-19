//! Inline Cirru item and token parser (`$cirru_parse_items`).

use wasm_encoder::{BlockType, Function, Instruction, ValType};

use crate::perceus_codegen::{mem_i32, mem_u8};

use super::super::CodecModulePlan;

/// `$cirru_parse_items(arena: i32, base: i32, line_end: i32, stop_char: i32, depth: i32) -> list_node_idx_or_neg1: i32`
/// Reads/updates cursor at `arena + 44`.
pub(in crate::perceus_codecs) fn build_fn_cirru_parse_items(plan: &CodecModulePlan) -> Function {
  // Params: 0=arena, 1=base, 2=line_end, 3=stop_char, 4=depth
  // Locals: 5=list_idx, 6=pos, 7=b, 8=child_idx, 9=tok_start, 10=sb, 11=sb_start, 12=slot_addr
  let mut f = Function::new([(8, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(64));
  f.instruction(&Instruction::I32GtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(-1));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::Call(plan.fn_cirru_alloc_node));
  f.instruction(&Instruction::LocalSet(5));

  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    // Skip spaces
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_i32(44)));
    f.instruction(&Instruction::LocalSet(6));

    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load8U(mem_u8(0)));
      f.instruction(&Instruction::I32Const(b' ' as i32));
      f.instruction(&Instruction::I32Ne);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(6));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Store(mem_i32(44)));

    // End of line
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Const(b')' as i32));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(-1));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::Br(2));
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem_u8(0)));
    f.instruction(&Instruction::LocalSet(7));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(i32::from(b',')));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    // The root slot is available as a flag until parsing completes.
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Store(mem_i32(36)));
    f.instruction(&Instruction::End);

    // ')'
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(b')' as i32));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Const(b')' as i32));
      f.instruction(&Instruction::I32Ne);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(-1));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Store(mem_i32(44)));
      f.instruction(&Instruction::Br(2));
    }
    f.instruction(&Instruction::End);

    // '('
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(b'(' as i32));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Store(mem_i32(44)));

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(b')' as i32));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::Call(plan.fn_cirru_parse_items));
      f.instruction(&Instruction::LocalTee(8));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32LtS);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(-1));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::Call(plan.fn_cirru_push_child));
      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::I32Store(mem_i32(0)));
      f.instruction(&Instruction::Br(1));
    }
    f.instruction(&Instruction::End);

    // '$' followed by space or EOL -> tail list!
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(b'$' as i32));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::Else);
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load8U(mem_u8(1)));
      f.instruction(&Instruction::I32Const(b' ' as i32));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Store(mem_i32(44)));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::Call(plan.fn_cirru_parse_items));
        f.instruction(&Instruction::LocalTee(8));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32LtS);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::I32Const(-1));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::Call(plan.fn_cirru_push_child));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32Store(mem_i32(0)));

        // Record tail_idx in `aux` (`node + 20`) so indented blocks attach to `$` tail!
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32Store(mem_i32(20)));

        f.instruction(&Instruction::Br(3));
      }
      f.instruction(&Instruction::End);
    }
    f.instruction(&Instruction::End);

    // '"' -> quoted Cirru string token
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(b'"' as i32));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(32)));
      f.instruction(&Instruction::LocalTee(10));
      f.instruction(&Instruction::I32Load(mem_i32(12)));
      f.instruction(&Instruction::LocalSet(11));

      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(6));

      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::I32Const(-1));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load8U(mem_u8(0)));
        f.instruction(&Instruction::LocalSet(7));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(6));

        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(b'"' as i32));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::BrIf(1));

        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(b'\\' as i32));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32GeU);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::I32Const(-1));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::I32Load8U(mem_u8(0)));
          f.instruction(&Instruction::LocalSet(7));
          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalSet(6));

          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(b'n' as i32));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(10));
          f.instruction(&Instruction::I32Const(b'\n' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          f.instruction(&Instruction::Else);

          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(b't' as i32));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(10));
          f.instruction(&Instruction::I32Const(b'\t' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          f.instruction(&Instruction::Else);

          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(b'r' as i32));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(10));
          f.instruction(&Instruction::I32Const(b'\r' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          f.instruction(&Instruction::Else);

          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(b'"' as i32));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(b'\'' as i32));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::I32Or);
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(b'\\' as i32));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::I32Or);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(10));
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          f.instruction(&Instruction::Else);
          f.instruction(&Instruction::I32Const(-1));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::End);
          f.instruction(&Instruction::End);
          f.instruction(&Instruction::End);
        }
        f.instruction(&Instruction::Else);
        {
          f.instruction(&Instruction::LocalGet(10));
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
        }
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Store(mem_i32(44)));

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::LocalGet(10));
      f.instruction(&Instruction::I32Load(mem_i32(12)));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Sub);
      f.instruction(&Instruction::Call(plan.fn_cirru_alloc_node));
      f.instruction(&Instruction::LocalSet(8));

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::Call(plan.fn_cirru_push_child));
      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::I32Store(mem_i32(0)));
      f.instruction(&Instruction::Br(1));
    }
    f.instruction(&Instruction::End);

    // Bare token
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::LocalSet(9));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load8U(mem_u8(0)));
      f.instruction(&Instruction::LocalTee(7));
      f.instruction(&Instruction::I32Const(b' ' as i32));
      f.instruction(&Instruction::I32Eq);
      for delim in *b"()\"" {
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(delim as i32));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::I32Or);
      }
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(6));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Store(mem_i32(44)));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::Call(plan.fn_cirru_alloc_node));
    f.instruction(&Instruction::LocalSet(8));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::Call(plan.fn_cirru_push_child));
    f.instruction(&Instruction::LocalSet(12));
    f.instruction(&Instruction::LocalGet(12));
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::I32Store(mem_i32(0)));

    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::End);
  f
}
