//! Perceus-native Cirru tree formatters (`format-cirru`, `format-cirru-one-liner`)
//! operating on closed `List<CirruNode>` values.

use wasm_encoder::{BlockType, Function, Instruction, ValType};

use crate::perceus_codegen::{DESC_STRING, FN_RC_DROP, mem_i32, mem_u8};

use super::CodecModulePlan;

const KIND_NIL: i32 = -1;
const KIND_LEAF: i32 = 0;
const KIND_SIMPLE: i32 = 1;
const KIND_BOXED: i32 = 2;
const KIND_EXPR: i32 = 3;

fn emit_is_string_desc(f: &mut Function, ptr_local: u32) {
  f.instruction(&Instruction::LocalGet(ptr_local));
  f.instruction(&Instruction::I32Load(mem_i32(4)));
  f.instruction(&Instruction::I32Const(0xFFFF));
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::I32Const(DESC_STRING));
  f.instruction(&Instruction::I32Eq);
}

fn emit_list_elem_load(f: &mut Function, list_local: u32, idx_local: u32) {
  f.instruction(&Instruction::LocalGet(list_local));
  f.instruction(&Instruction::LocalGet(idx_local));
  f.instruction(&Instruction::I32Const(3));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::I32Load(mem_i32(16)));
}

/// `$cirru_push_leaf(sb: i32, str_ptr: i32)` (borrows `str_ptr`).
pub(super) fn build_fn_cirru_push_leaf(plan: &CodecModulePlan) -> Function {
  // Params: 0=sb, 1=str_ptr; Locals: 2=len, 3=i, 4=b, 5=bare
  let mut f = Function::new([(4, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalSet(2));

  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::LocalSet(5));

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Eqz);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(5));
  }
  f.instruction(&Instruction::Else);
  {
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Load8U(mem_u8(12)));
    f.instruction(&Instruction::LocalSet(4));

    // Reject single "$", leading ";", or leading ","
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(b'$' as i32));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(b';' as i32));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(b',' as i32));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::LocalSet(5));
    }
    f.instruction(&Instruction::Else);
    {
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
        f.instruction(&Instruction::I32Load8U(mem_u8(12)));
        f.instruction(&Instruction::LocalSet(4));

        // Bare leaf chars: printable ASCII 0x21..=0x7E excluding '"', '(', ')', '`'
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Const(0x21));
        f.instruction(&Instruction::I32LtU);
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Const(0x7E));
        f.instruction(&Instruction::I32GtU);
        f.instruction(&Instruction::I32Or);
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Const(b'"' as i32));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::I32Or);
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Const(b'(' as i32));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::I32Or);
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Const(b')' as i32));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::I32Or);
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Const(b'`' as i32));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::I32Or);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::LocalSet(5));
          f.instruction(&Instruction::Br(2));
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
    }
    f.instruction(&Instruction::End);
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(12));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::Call(plan.fn_sb_push_bytes));
  }
  f.instruction(&Instruction::Else);
  {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(b'"' as i32));
    f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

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
      f.instruction(&Instruction::I32Load8U(mem_u8(12)));
      f.instruction(&Instruction::LocalSet(4));

      for (raw, esc) in [(b'\n', b'n'), (b'\t', b't'), (b'\r', b'r'), (b'"', b'"'), (b'\\', b'\\')] {
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Const(raw as i32));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(b'\\' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(esc as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          f.instruction(&Instruction::LocalGet(3));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalSet(3));
          f.instruction(&Instruction::Br(1));
        }
        f.instruction(&Instruction::End);
      }

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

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
    f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::End);
  f
}

/// `$cirru_push_inline(sb: i32, list_ptr: i32)` (borrows `list_ptr`).
pub(super) fn build_fn_cirru_push_inline(plan: &CodecModulePlan) -> Function {
  // Params: 0=sb, 1=list_ptr; Locals: 2=len, 3=i, 4=item
  let mut f = Function::new([(3, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(b'(' as i32));
  f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalSet(2));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(3));

  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b' ' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
    }
    f.instruction(&Instruction::End);

    emit_list_elem_load(&mut f, 1, 3);
    f.instruction(&Instruction::LocalSet(4));

    emit_is_string_desc(&mut f, 4);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::Call(plan.fn_cirru_push_leaf));
    }
    f.instruction(&Instruction::Else);
    {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::Call(plan.fn_cirru_push_inline));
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
  f.instruction(&Instruction::I32Const(b')' as i32));
  f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

  f.instruction(&Instruction::End);
  f
}

/// `$cirru_one_liner(sb: i32, list_ptr: i32)` (borrows `list_ptr`).
pub(super) fn build_fn_cirru_one_liner(plan: &CodecModulePlan) -> Function {
  // Params: 0=sb, 1=list_ptr; Locals: 2=len, 3=i, 4=item, 5=limit, 6=tail, 7=has_tail_list
  let mut f = Function::new([(6, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalTee(2));
  f.instruction(&Instruction::I32Eqz);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::LocalSet(5));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(7));

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(2));
  f.instruction(&Instruction::I32GeU);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::LocalSet(3));
    emit_list_elem_load(&mut f, 1, 3);
    f.instruction(&Instruction::LocalSet(6));

    emit_is_string_desc(&mut f, 6);
    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Sub);
      f.instruction(&Instruction::LocalSet(5));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::LocalSet(7));
    }
    f.instruction(&Instruction::End);
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(3));
  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b' ' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
    }
    f.instruction(&Instruction::End);

    emit_list_elem_load(&mut f, 1, 3);
    f.instruction(&Instruction::LocalSet(4));
    emit_is_string_desc(&mut f, 4);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::Call(plan.fn_cirru_push_leaf));
    }
    f.instruction(&Instruction::Else);
    {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::Call(plan.fn_cirru_push_inline));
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

  f.instruction(&Instruction::LocalGet(7));
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(b' ' as i32));
    f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(b'$' as i32));
    f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b' ' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::Call(plan.fn_cirru_one_liner));
    }
    f.instruction(&Instruction::End);
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::End);
  f
}

/// `$cirru_node_kind(node_ptr: i32) -> i32` (0=leaf, 1=simple, 2=boxed, 3=expr).
pub(super) fn build_fn_cirru_node_kind() -> Function {
  // Param: 0=node_ptr; Locals: 1=len, 2=i, 3=item, 4=all_simple, 5=all_boxed
  let mut f = Function::new([(5, ValType::I32)]);

  emit_is_string_desc(&mut f, 0);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(KIND_LEAF));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalTee(1));
  f.instruction(&Instruction::I32Eqz);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(KIND_LEAF));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Const(8));
  f.instruction(&Instruction::I32LeU);
  f.instruction(&Instruction::LocalSet(4));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::LocalSet(5));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(2));

  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    emit_list_elem_load(&mut f, 0, 2);
    f.instruction(&Instruction::LocalSet(3));

    emit_is_string_desc(&mut f, 3);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::LocalSet(5));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::I32GtU);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(4));
      }
      f.instruction(&Instruction::End);
    }
    f.instruction(&Instruction::Else);
    {
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::LocalSet(4));
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(2));
    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(KIND_SIMPLE));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(KIND_BOXED));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::I32Const(KIND_EXPR));
  f.instruction(&Instruction::End);
  f
}

/// `$cirru_write_tree(sb: i32, xs: i32, insist_head: i32, use_inline: i32, base_level: i32, tail_folds: i32)`
pub(super) fn build_fn_cirru_write_tree(plan: &CodecModulePlan) -> Function {
  // Params: 0=sb, 1=xs, 2=insist_head, 3=use_inline, 4=base_level, 5=tail_folds
  // Locals:
  // 6=prev_kind, 7=level, 8=len, 9=index, 10=cursor, 11=kind, 12=next_level,
  // 13=child_insist_head, 14=at_tail, 15=bended, 16=child_sb, 17=tmp_sb,
  // 18=tmp_buf, 19=tmp_len
  let mut f = Function::new([(14, ValType::I32)]);

  f.instruction(&Instruction::I32Const(KIND_NIL));
  f.instruction(&Instruction::LocalSet(6));
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::LocalSet(7));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalSet(8));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(9));

  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    emit_list_elem_load(&mut f, 1, 9);
    f.instruction(&Instruction::LocalTee(10));
    f.instruction(&Instruction::Call(plan.fn_cirru_node_kind));
    f.instruction(&Instruction::LocalSet(11));

    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(12));

    // child_insist_head = prev_kind == BOXED || prev_kind == EXPR || index > 1
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(KIND_BOXED));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(KIND_EXPR));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::LocalSet(13));

    // at_tail = index != 0 && tail_folds < 2 && prev_kind == LEAF && index == len - 1
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32Ne);
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32LtS);
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(KIND_LEAF));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::LocalSet(14));

    // Format child into child_sb
    f.instruction(&Instruction::Call(plan.fn_sb_new));
    f.instruction(&Instruction::LocalSet(16));

    emit_is_string_desc(&mut f, 10);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(16));
      f.instruction(&Instruction::LocalGet(10));
      f.instruction(&Instruction::Call(plan.fn_cirru_push_leaf));
    }
    f.instruction(&Instruction::Else);
    {
      f.instruction(&Instruction::LocalGet(14));
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        // at_tail
        f.instruction(&Instruction::LocalGet(10));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(16));
          f.instruction(&Instruction::I32Const(b'$' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
        }
        f.instruction(&Instruction::Else);
        {
          f.instruction(&Instruction::Call(plan.fn_sb_new));
          f.instruction(&Instruction::LocalTee(17));
          f.instruction(&Instruction::LocalGet(10));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::LocalGet(3));
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::LocalGet(5));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::Call(plan.fn_cirru_write_tree));

          f.instruction(&Instruction::LocalGet(17));
          f.instruction(&Instruction::I32Load(mem_i32(8)));
          f.instruction(&Instruction::LocalSet(18));
          f.instruction(&Instruction::LocalGet(17));
          f.instruction(&Instruction::I32Load(mem_i32(12)));
          f.instruction(&Instruction::LocalSet(19));

          f.instruction(&Instruction::LocalGet(16));
          f.instruction(&Instruction::I32Const(b'$' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

          f.instruction(&Instruction::LocalGet(19));
          f.instruction(&Instruction::If(BlockType::Empty));
          {
            f.instruction(&Instruction::LocalGet(18));
            f.instruction(&Instruction::I32Load8U(mem_u8(12)));
            f.instruction(&Instruction::I32Const(b'\n' as i32));
            f.instruction(&Instruction::I32Ne);
            f.instruction(&Instruction::If(BlockType::Empty));
            {
              f.instruction(&Instruction::LocalGet(16));
              f.instruction(&Instruction::I32Const(b' ' as i32));
              f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
            }
            f.instruction(&Instruction::End);
          }
          f.instruction(&Instruction::Else);
          {
            f.instruction(&Instruction::LocalGet(16));
            f.instruction(&Instruction::I32Const(b' ' as i32));
            f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          }
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::LocalGet(16));
          f.instruction(&Instruction::LocalGet(18));
          f.instruction(&Instruction::I32Const(12));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalGet(19));
          f.instruction(&Instruction::Call(plan.fn_sb_push_bytes));

          f.instruction(&Instruction::LocalGet(17));
          f.instruction(&Instruction::Call(plan.fn_sb_free));
        }
        f.instruction(&Instruction::End);
      }
      f.instruction(&Instruction::Else);
      {
        // index == 0 && insist_head
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32And);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(16));
          f.instruction(&Instruction::LocalGet(10));
          f.instruction(&Instruction::Call(plan.fn_cirru_push_inline));
        }
        f.instruction(&Instruction::Else);
        {
          // kind == LEAF (empty list)
          f.instruction(&Instruction::LocalGet(11));
          f.instruction(&Instruction::I32Const(KIND_LEAF));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::If(BlockType::Empty));
          {
            f.instruction(&Instruction::LocalGet(9));
            f.instruction(&Instruction::I32Eqz);
            f.instruction(&Instruction::If(BlockType::Empty));
            {
              f.instruction(&Instruction::LocalGet(16));
              f.instruction(&Instruction::I32Const(b'\n' as i32));
              f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
              f.instruction(&Instruction::LocalGet(16));
              f.instruction(&Instruction::LocalGet(7));
              f.instruction(&Instruction::Call(plan.fn_sb_push_indent));
            }
            f.instruction(&Instruction::End);
            f.instruction(&Instruction::LocalGet(16));
            f.instruction(&Instruction::I32Const(b'(' as i32));
            f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
            f.instruction(&Instruction::LocalGet(16));
            f.instruction(&Instruction::I32Const(b')' as i32));
            f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          }
          f.instruction(&Instruction::Else);
          {
            // kind == SIMPLE
            f.instruction(&Instruction::LocalGet(11));
            f.instruction(&Instruction::I32Const(KIND_SIMPLE));
            f.instruction(&Instruction::I32Eq);
            f.instruction(&Instruction::If(BlockType::Empty));
            {
              f.instruction(&Instruction::LocalGet(6));
              f.instruction(&Instruction::I32Const(KIND_LEAF));
              f.instruction(&Instruction::I32Eq);
              f.instruction(&Instruction::If(BlockType::Empty));
              {
                f.instruction(&Instruction::LocalGet(16));
                f.instruction(&Instruction::LocalGet(10));
                f.instruction(&Instruction::Call(plan.fn_cirru_push_inline));
              }
              f.instruction(&Instruction::Else);
              {
                f.instruction(&Instruction::LocalGet(3));
                f.instruction(&Instruction::LocalGet(6));
                f.instruction(&Instruction::I32Const(KIND_SIMPLE));
                f.instruction(&Instruction::I32Eq);
                f.instruction(&Instruction::I32And);
                f.instruction(&Instruction::If(BlockType::Empty));
                {
                  f.instruction(&Instruction::LocalGet(16));
                  f.instruction(&Instruction::I32Const(b' ' as i32));
                  f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
                  f.instruction(&Instruction::LocalGet(16));
                  f.instruction(&Instruction::LocalGet(10));
                  f.instruction(&Instruction::Call(plan.fn_cirru_push_inline));
                }
                f.instruction(&Instruction::Else);
                {
                  f.instruction(&Instruction::LocalGet(16));
                  f.instruction(&Instruction::I32Const(b'\n' as i32));
                  f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
                  f.instruction(&Instruction::LocalGet(16));
                  f.instruction(&Instruction::LocalGet(12));
                  f.instruction(&Instruction::Call(plan.fn_sb_push_indent));
                  f.instruction(&Instruction::LocalGet(16));
                  f.instruction(&Instruction::LocalGet(10));
                  f.instruction(&Instruction::LocalGet(13));
                  f.instruction(&Instruction::LocalGet(3));
                  f.instruction(&Instruction::LocalGet(12));
                  f.instruction(&Instruction::I32Const(0));
                  f.instruction(&Instruction::Call(plan.fn_cirru_write_tree));
                }
                f.instruction(&Instruction::End);
              }
              f.instruction(&Instruction::End);
            }
            f.instruction(&Instruction::Else);
            {
              // kind == EXPR
              f.instruction(&Instruction::LocalGet(11));
              f.instruction(&Instruction::I32Const(KIND_EXPR));
              f.instruction(&Instruction::I32Eq);
              f.instruction(&Instruction::If(BlockType::Empty));
              {
                f.instruction(&Instruction::Call(plan.fn_sb_new));
                f.instruction(&Instruction::LocalTee(17));
                f.instruction(&Instruction::LocalGet(10));
                f.instruction(&Instruction::LocalGet(13));
                f.instruction(&Instruction::LocalGet(3));
                f.instruction(&Instruction::LocalGet(12));
                f.instruction(&Instruction::I32Const(0));
                f.instruction(&Instruction::Call(plan.fn_cirru_write_tree));

                f.instruction(&Instruction::LocalGet(17));
                f.instruction(&Instruction::I32Load(mem_i32(8)));
                f.instruction(&Instruction::LocalSet(18));
                f.instruction(&Instruction::LocalGet(17));
                f.instruction(&Instruction::I32Load(mem_i32(12)));
                f.instruction(&Instruction::LocalSet(19));

                f.instruction(&Instruction::LocalGet(19));
                f.instruction(&Instruction::If(BlockType::Empty));
                {
                  f.instruction(&Instruction::LocalGet(18));
                  f.instruction(&Instruction::I32Load8U(mem_u8(12)));
                  f.instruction(&Instruction::I32Const(b'\n' as i32));
                  f.instruction(&Instruction::I32Ne);
                  f.instruction(&Instruction::If(BlockType::Empty));
                  {
                    f.instruction(&Instruction::LocalGet(16));
                    f.instruction(&Instruction::I32Const(b'\n' as i32));
                    f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
                    f.instruction(&Instruction::LocalGet(16));
                    f.instruction(&Instruction::LocalGet(12));
                    f.instruction(&Instruction::Call(plan.fn_sb_push_indent));
                  }
                  f.instruction(&Instruction::End);
                }
                f.instruction(&Instruction::Else);
                {
                  f.instruction(&Instruction::LocalGet(16));
                  f.instruction(&Instruction::I32Const(b'\n' as i32));
                  f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
                  f.instruction(&Instruction::LocalGet(16));
                  f.instruction(&Instruction::LocalGet(12));
                  f.instruction(&Instruction::Call(plan.fn_sb_push_indent));
                }
                f.instruction(&Instruction::End);

                f.instruction(&Instruction::LocalGet(16));
                f.instruction(&Instruction::LocalGet(18));
                f.instruction(&Instruction::I32Const(12));
                f.instruction(&Instruction::I32Add);
                f.instruction(&Instruction::LocalGet(19));
                f.instruction(&Instruction::Call(plan.fn_sb_push_bytes));

                f.instruction(&Instruction::LocalGet(17));
                f.instruction(&Instruction::Call(plan.fn_sb_free));
              }
              f.instruction(&Instruction::Else);
              {
                // kind == BOXED
                // Add newline+indent if child_insist_head || !(prev_kind in {NIL, LEAF, SIMPLE})
                f.instruction(&Instruction::LocalGet(13));
                f.instruction(&Instruction::LocalGet(6));
                f.instruction(&Instruction::I32Const(KIND_BOXED));
                f.instruction(&Instruction::I32Eq);
                f.instruction(&Instruction::LocalGet(6));
                f.instruction(&Instruction::I32Const(KIND_EXPR));
                f.instruction(&Instruction::I32Eq);
                f.instruction(&Instruction::I32Or);
                f.instruction(&Instruction::I32Or);
                f.instruction(&Instruction::If(BlockType::Empty));
                {
                  f.instruction(&Instruction::LocalGet(16));
                  f.instruction(&Instruction::I32Const(b'\n' as i32));
                  f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
                  f.instruction(&Instruction::LocalGet(16));
                  f.instruction(&Instruction::LocalGet(12));
                  f.instruction(&Instruction::Call(plan.fn_sb_push_indent));
                }
                f.instruction(&Instruction::End);

                f.instruction(&Instruction::LocalGet(16));
                f.instruction(&Instruction::LocalGet(10));
                f.instruction(&Instruction::LocalGet(13));
                f.instruction(&Instruction::LocalGet(3));
                f.instruction(&Instruction::LocalGet(12));
                f.instruction(&Instruction::I32Const(0));
                f.instruction(&Instruction::Call(plan.fn_cirru_write_tree));
              }
              f.instruction(&Instruction::End);
            }
            f.instruction(&Instruction::End);
          }
          f.instruction(&Instruction::End);
        }
        f.instruction(&Instruction::End);
      }
      f.instruction(&Instruction::End);
    }
    f.instruction(&Instruction::End);

    // bended = kind == LEAF && (prev_kind == BOXED || prev_kind == EXPR)
    f.instruction(&Instruction::LocalGet(11));
    f.instruction(&Instruction::I32Const(KIND_LEAF));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(KIND_BOXED));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(KIND_EXPR));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::LocalSet(15));

    // Separator before child:
    // if at_tail || (prev_kind == LEAF && (kind == LEAF || kind == SIMPLE)) || (prev_kind == SIMPLE && kind == LEAF)
    f.instruction(&Instruction::LocalGet(14));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(KIND_LEAF));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::LocalGet(11));
    f.instruction(&Instruction::I32Const(KIND_LEAF));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::LocalGet(11));
    f.instruction(&Instruction::I32Const(KIND_SIMPLE));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(KIND_SIMPLE));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::LocalGet(11));
    f.instruction(&Instruction::I32Const(KIND_LEAF));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b' ' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
    }
    f.instruction(&Instruction::Else);
    {
      f.instruction(&Instruction::LocalGet(15));
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b'\n' as i32));
        f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(12));
        f.instruction(&Instruction::Call(plan.fn_sb_push_indent));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b',' as i32));
        f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b' ' as i32));
        f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      }
      f.instruction(&Instruction::End);
    }
    f.instruction(&Instruction::End);

    // Append child_sb to sb and free child_sb
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(16));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::I32Const(12));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(16));
    f.instruction(&Instruction::I32Load(mem_i32(12)));
    f.instruction(&Instruction::Call(plan.fn_sb_push_bytes));
    f.instruction(&Instruction::LocalGet(16));
    f.instruction(&Instruction::Call(plan.fn_sb_free));

    // Update prev_kind
    f.instruction(&Instruction::LocalGet(11));
    f.instruction(&Instruction::I32Const(KIND_SIMPLE));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(9));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32And);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::I32Const(KIND_SIMPLE));
        f.instruction(&Instruction::LocalSet(6));
      }
      f.instruction(&Instruction::Else);
      {
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Const(KIND_LEAF));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Const(KIND_SIMPLE));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::I32Or);
        f.instruction(&Instruction::I32And);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
          f.instruction(&Instruction::I32Const(KIND_SIMPLE));
          f.instruction(&Instruction::LocalSet(6));
        }
        f.instruction(&Instruction::Else);
        {
          f.instruction(&Instruction::I32Const(KIND_EXPR));
          f.instruction(&Instruction::LocalSet(6));
        }
        f.instruction(&Instruction::End);
      }
      f.instruction(&Instruction::End);
    }
    f.instruction(&Instruction::Else);
    {
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::LocalSet(6));
    }
    f.instruction(&Instruction::End);

    // if bended { level += 1; }
    f.instruction(&Instruction::LocalGet(15));
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(7));
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(9));
    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::End);
  f
}

/// `$cirru_format_entry(tree_ptr: i32, use_inline: i32) -> str_ptr: i32` (consumes `tree_ptr`).
pub(super) fn build_fn_cirru_format_entry(plan: &CodecModulePlan, io: u32) -> Function {
  // Params: 0=tree_ptr, 1=use_inline; Locals: 2=sb, 3=len, 4=i, 5=line
  let mut f = Function::new([(4, ValType::I32)]);

  emit_is_string_desc(&mut f, 0);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::Call(io + FN_RC_DROP));
  f.instruction(&Instruction::Unreachable);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::Call(plan.fn_sb_new));
  f.instruction(&Instruction::LocalSet(2));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalTee(3));
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(b'\n' as i32));
    f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(4));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Const(b'\n' as i32));
        f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Const(b'\n' as i32));
        f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      }
      f.instruction(&Instruction::End);

      emit_list_elem_load(&mut f, 0, 4);
      f.instruction(&Instruction::LocalSet(5));
      emit_is_string_desc(&mut f, 5);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::Call(plan.fn_sb_free));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::Call(io + FN_RC_DROP));
        f.instruction(&Instruction::Unreachable);
      }
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Call(plan.fn_cirru_write_tree));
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

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(b'\n' as i32));
    f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::Call(io + FN_RC_DROP));
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::Call(plan.fn_sb_finish));
  f.instruction(&Instruction::End);
  f
}

/// `$cirru_one_liner_entry(expr_ptr: i32) -> str_ptr: i32` (consumes `expr_ptr`).
pub(super) fn build_fn_cirru_one_liner_entry(plan: &CodecModulePlan, io: u32) -> Function {
  // Param: 0=expr_ptr; Local: 1=sb
  let mut f = Function::new([(1, ValType::I32)]);

  emit_is_string_desc(&mut f, 0);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::Call(io + FN_RC_DROP));
  f.instruction(&Instruction::Unreachable);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::Call(plan.fn_sb_new));
  f.instruction(&Instruction::LocalTee(1));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::Call(plan.fn_cirru_one_liner));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::Call(io + FN_RC_DROP));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::Call(plan.fn_sb_finish));
  f.instruction(&Instruction::End);
  f
}
