//! Scalar, leaf, buffer, and `MapOption` arms of monomorphized Cirru EDN decoding.

use calcit_core::calcit::CalcitNumericRefinement;
use cirru_edn::EdnTag;
use wasm_encoder::{BlockType, Function, Instruction, ValType};

use crate::perceus_codegen::{
  DESC_BUFFER, FN_ALLOC, FN_FREE, FREE_LIST_MAX_BYTES, LARGE_BLOCK_SIZE_TAG, PerceusCodegenError, mem_f64, mem_i32, mem_u8,
  wasm_val_type,
};

use super::super::cirru_parse::emit_cirru_load_leaf_ptr_len;
use super::super::data_shape::ShapeNode;
use super::super::emit_bytes_eq_const;
use super::super::json_parse::emit_parse_hex_digits;
use super::super::string_builder::emit_store_str_header;
use super::EdnDecodeNodeCtx;
use super::entry::emit_validate_numeric_refinement;

pub(super) fn emit_decode_scalar_or_option(
  f: &mut Function,
  ctx: &EdnDecodeNodeCtx<'_>,
  node: &ShapeNode,
) -> Result<(), PerceusCodegenError> {
  let EdnDecodeNodeCtx {
    plan,
    spec,
    node_ty,
    env,
    io,
    num_f64,
    ..
  } = *ctx;

  match node {
    ShapeNode::Nil | ShapeNode::Unit => {
      let lit = if matches!(node, ShapeNode::Nil) {
        b"nil".as_slice()
      } else {
        b"&unit".as_slice()
      };
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::If(BlockType::Empty));
      emit_bytes_eq_const(f, 5, 6, lit);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::I32Const(0));
    }
    ShapeNode::Bool => {
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::If(BlockType::Empty));
      emit_bytes_eq_const(f, 5, 6, b"true");
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      emit_bytes_eq_const(f, 5, 6, b"false");
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::I32Const(0));
    }
    ShapeNode::Number | ShapeNode::Numeric(_) => {
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::Call(plan.fn_parse_edn_number));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::F64Load(mem_f64(16)));
      f.instruction(&Instruction::LocalSet(num_f64));

      if let ShapeNode::Numeric(kind) = node {
        // Reject non-zero decimal fractions (without exponent) before f64 rounding can erase them
        // on large integers such as `9007199254740990.5`.
        if !matches!(kind, CalcitNumericRefinement::Float32 | CalcitNumericRefinement::Float64) {
          // local 9 = idx, local 10 = seen_dot (0/1), local 11 = byte
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::LocalSet(9));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::LocalSet(10));
          f.instruction(&Instruction::Block(BlockType::Empty));
          f.instruction(&Instruction::Loop(BlockType::Empty));
          {
            f.instruction(&Instruction::LocalGet(9));
            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::I32GeU);
            f.instruction(&Instruction::BrIf(1));

            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::LocalGet(9));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::I32Load8U(mem_u8(0)));
            f.instruction(&Instruction::LocalTee(11));
            // Stop check on exponent ('e' or 'E')
            f.instruction(&Instruction::I32Const(b'e' as i32));
            f.instruction(&Instruction::I32Eq);
            f.instruction(&Instruction::LocalGet(11));
            f.instruction(&Instruction::I32Const(b'E' as i32));
            f.instruction(&Instruction::I32Eq);
            f.instruction(&Instruction::I32Or);
            f.instruction(&Instruction::BrIf(1));

            f.instruction(&Instruction::LocalGet(10));
            f.instruction(&Instruction::If(BlockType::Empty));
            {
              // Inside fractional part: any digit '1'..='9' means non-integer value -> return 0
              f.instruction(&Instruction::LocalGet(11));
              f.instruction(&Instruction::I32Const(b'1' as i32));
              f.instruction(&Instruction::I32GeU);
              f.instruction(&Instruction::LocalGet(11));
              f.instruction(&Instruction::I32Const(b'9' as i32));
              f.instruction(&Instruction::I32LeU);
              f.instruction(&Instruction::I32And);
              f.instruction(&Instruction::If(BlockType::Empty));
              f.instruction(&Instruction::I32Const(0));
              f.instruction(&Instruction::Return);
              f.instruction(&Instruction::End);
            }
            f.instruction(&Instruction::Else);
            {
              f.instruction(&Instruction::LocalGet(11));
              f.instruction(&Instruction::I32Const(b'.' as i32));
              f.instruction(&Instruction::I32Eq);
              f.instruction(&Instruction::If(BlockType::Empty));
              f.instruction(&Instruction::I32Const(1));
              f.instruction(&Instruction::LocalSet(10));
              f.instruction(&Instruction::End);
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
        }
        emit_validate_numeric_refinement(f, *kind, num_f64);
      }

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(num_f64));
      f.instruction(&Instruction::F64Store(mem_f64(8)));
      f.instruction(&Instruction::I32Const(1));
    }
    ShapeNode::String | ShapeNode::Symbol => {
      let prefix = if matches!(node, ShapeNode::String) { b'|' } else { b'\'' };
      let min_len = if matches!(node, ShapeNode::String) { 1 } else { 2 };
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(min_len));
      f.instruction(&Instruction::I32LtU);
      f.instruction(&Instruction::I32Or);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32Load8U(mem_u8(0)));
      f.instruction(&Instruction::I32Const(prefix as i32));
      f.instruction(&Instruction::I32Ne);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Sub);
      f.instruction(&Instruction::LocalTee(12));
      f.instruction(&Instruction::I32Const(19));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Const(-8));
      f.instruction(&Instruction::I32And);
      f.instruction(&Instruction::LocalTee(13));
      f.instruction(&Instruction::Call(io + FN_ALLOC));
      f.instruction(&Instruction::LocalSet(11));
      emit_store_str_header(f, 11, 13, 12);

      f.instruction(&Instruction::LocalGet(12));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32GtU);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Const(12));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(12));
      f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::I32Const(1));
    }
    ShapeNode::CirruQuote => {
      // Cirru EDN represents a CirruQuote as a 2-element list `(quote <inner>)`.
      // Locals: 0=arena, 1=node_idx, 2=out_box, 3=slot, 4=is_leaf, 7=start, 8=count, 9=child_idx, 10=slot2, 11=leaf_flag, 12=ptr, 13=len
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Load(mem_i32(12)));
      f.instruction(&Instruction::LocalSet(7));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Load(mem_i32(16)));
      f.instruction(&Instruction::LocalTee(8));
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Ne);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      // Check child 0 is leaf "quote"
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(20)));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(9));
      emit_cirru_load_leaf_ptr_len(f, 0, 9, 10, 11, 12, 13);
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      emit_bytes_eq_const(f, 12, 13, b"quote");
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      // Convert child 1 to DESC_CIRRU_QUOTE
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(20)));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::Call(plan.fn_cirru_node_to_quote));
      f.instruction(&Instruction::LocalSet(11));

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::I32Const(1));
    }
    ShapeNode::Tag => {
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32LtU);
      f.instruction(&Instruction::I32Or);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32Load8U(mem_u8(0)));
      f.instruction(&Instruction::I32Const(b':' as i32));
      f.instruction(&Instruction::I32Ne);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      for (tname, &tid) in &env.registry.tag_ids {
        let full = format!(":{tname}");
        emit_bytes_eq_const(f, 5, 6, full.as_bytes());
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Const(tid));
        f.instruction(&Instruction::I32Store(mem_i32(8)));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);
      }
      // A runtime spelling without a module ID cannot preserve Tag equality.
      f.instruction(&Instruction::I32Const(0));
    }
    ShapeNode::Buffer => {
      // EDN buffers are written as `buf` followed by two-digit hexadecimal bytes.
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Load(mem_i32(12)));
      f.instruction(&Instruction::LocalSet(7));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Load(mem_i32(16)));
      f.instruction(&Instruction::LocalTee(8));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(20)));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(10));
      emit_cirru_load_leaf_ptr_len(f, 0, 10, 14, 4, 5, 6);
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
      emit_bytes_eq_const(f, 5, 6, b"buf");
      f.instruction(&Instruction::Else);
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      // Single-leaf compact hex `(buf cafe01)` / `(buf |cafe01)` / `(buf |)` (and 1-byte `(buf fe)`).
      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(20)));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(10));
        emit_cirru_load_leaf_ptr_len(f, 0, 10, 14, 4, 5, 6);
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32GtU);
        f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Load8U(mem_u8(0)));
        f.instruction(&Instruction::I32Const(b'|' as i32));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::Else);
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(5));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalSet(5));
          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Sub);
          f.instruction(&Instruction::LocalSet(6));
        }
        f.instruction(&Instruction::Else);
        {
          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::I32Eqz);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);
        }
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32And);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32ShrU);
        f.instruction(&Instruction::LocalTee(3));
        f.instruction(&Instruction::I32Const(19));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Const(-8));
        f.instruction(&Instruction::I32And);
        f.instruction(&Instruction::LocalTee(13));
        f.instruction(&Instruction::Call(io + FN_ALLOC));
        f.instruction(&Instruction::LocalSet(11));

        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::LocalGet(13));
        f.instruction(&Instruction::I32Const(LARGE_BLOCK_SIZE_TAG));
        f.instruction(&Instruction::LocalGet(13));
        f.instruction(&Instruction::I32Const(FREE_LIST_MAX_BYTES));
        f.instruction(&Instruction::I32LtU);
        f.instruction(&Instruction::Select);
        f.instruction(&Instruction::I32Const(16));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Const(DESC_BUFFER & 0xFFFF));
        f.instruction(&Instruction::I32Or);
        f.instruction(&Instruction::I32Store(mem_i32(4)));
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Store(mem_i32(8)));

        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(9));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(10));
        f.instruction(&Instruction::Block(BlockType::Empty));
        f.instruction(&Instruction::Loop(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::LocalGet(3));
          f.instruction(&Instruction::I32GeU);
          f.instruction(&Instruction::BrIf(1));

          emit_parse_hex_digits(f, 5, 6, 10, 12, 13, 14, 15, 2);
          f.instruction(&Instruction::LocalGet(15));
          f.instruction(&Instruction::I32Eqz);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(11));
          f.instruction(&Instruction::Call(io + FN_FREE));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::LocalGet(11));
          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalGet(13));
          f.instruction(&Instruction::I32Store8(mem_u8(12)));

          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalSet(9));
          f.instruction(&Instruction::Br(0));
        }
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::I32Store(mem_i32(8)));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::Return);
      }
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Sub);
      f.instruction(&Instruction::LocalTee(12));
      f.instruction(&Instruction::I32Const(19));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Const(-8));
      f.instruction(&Instruction::I32And);
      f.instruction(&Instruction::LocalTee(13));
      f.instruction(&Instruction::Call(io + FN_ALLOC));
      f.instruction(&Instruction::LocalSet(11));

      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::LocalGet(13));
      f.instruction(&Instruction::I32Const(LARGE_BLOCK_SIZE_TAG));
      f.instruction(&Instruction::LocalGet(13));
      f.instruction(&Instruction::I32Const(FREE_LIST_MAX_BYTES));
      f.instruction(&Instruction::I32LtU);
      f.instruction(&Instruction::Select);
      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Const(DESC_BUFFER & 0xFFFF));
      f.instruction(&Instruction::I32Or);
      f.instruction(&Instruction::I32Store(mem_i32(4)));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::LocalGet(12));
      f.instruction(&Instruction::I32Store(mem_i32(8)));

      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::LocalSet(9));
      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(20)));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(10));

        emit_cirru_load_leaf_ptr_len(f, 0, 10, 14, 4, 5, 6);
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Ne);
        f.instruction(&Instruction::I32Or);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::Call(io + FN_FREE));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(10));
        emit_parse_hex_digits(f, 5, 6, 10, 12, 13, 14, 15, 2);
        f.instruction(&Instruction::LocalGet(15));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::Call(io + FN_FREE));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(13));
        f.instruction(&Instruction::I32Store8(mem_u8(11)));

        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(9));
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::I32Const(1));
    }
    ShapeNode::MapOption { inner, .. } => {
      let opt_layout = env
        .registry
        .lookup_enum_spec(None, node_ty.as_ref(), None)
        .ok_or_else(|| PerceusCodegenError::new("$edn_dec", "missing Option layout"))?;
      let some_idx = opt_layout.resolve_variant_index(&EdnTag::new("some"), None).unwrap_or(0) as i32;
      let none_idx = opt_layout.resolve_variant_index(&EdnTag::new("none"), None).unwrap_or(1) as i32;
      let inner_vt = wasm_val_type(spec.node_types[*inner].as_ref());
      let inner_admits_nil = {
        fn check_nil(
          nodes: &[ShapeNode],
          node_types: &[std::sync::Arc<calcit_core::calcit::CalcitTypeAnnotation>],
          idx: usize,
          seen: &mut std::collections::HashSet<usize>,
        ) -> bool {
          if !seen.insert(idx) {
            return false;
          }
          match nodes.get(idx) {
            Some(ShapeNode::Nil | ShapeNode::MapOption { .. }) => true,
            Some(ShapeNode::Ref(i)) => check_nil(nodes, node_types, *i, seen),
            Some(ShapeNode::Enum { .. }) => node_types
              .get(idx)
              .is_some_and(|ty| super::super::is_nominal_named(ty.as_ref(), "EdnValue")),
            Some(ShapeNode::Union { members, .. }) => members.iter().any(|&m| check_nil(nodes, node_types, m, seen)),
            _ => false,
          }
        }
        check_nil(&spec.graph.nodes, &spec.node_types, *inner, &mut std::collections::HashSet::new())
      };

      // `nil` leaf -> Option::None (unless inner itself admits `nil`, such as `Option Nil` / `Option EdnValue`)
      if !inner_admits_nil {
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::If(BlockType::Empty));
        {
          emit_bytes_eq_const(f, 5, 6, b"nil");
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::I32Const(opt_layout.total_bytes));
          f.instruction(&Instruction::Call(io + FN_ALLOC));
          f.instruction(&Instruction::LocalTee(11));
          f.instruction(&Instruction::I32Const(opt_layout.kind_and_size));
          f.instruction(&Instruction::I32Store(mem_i32(4)));
          f.instruction(&Instruction::LocalGet(11));
          f.instruction(&Instruction::I32Const(none_idx));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::LocalGet(11));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);
        }
        f.instruction(&Instruction::End);
      }

      // Explicit `(%:: :Option :none)` / `(%:: 'Option :none)` / `(:: :none)` or `:some <inner>`
      let inner_has_opt_variant = |v_check: &str| -> bool {
        fn check_node(nodes: &[ShapeNode], idx: usize, v: &str) -> bool {
          match nodes.get(idx) {
            Some(ShapeNode::Ref(i)) => check_node(nodes, *i, v),
            Some(ShapeNode::Enum { variants, .. }) => variants.iter().any(|(vn, _)| vn == v),
            Some(ShapeNode::Union { members, .. }) => members.iter().any(|&m| check_node(nodes, m, v)),
            _ => false,
          }
        }
        check_node(&spec.graph.nodes, *inner, v_check)
      };
      let allow_anon_none = !inner_has_opt_variant("none");
      let allow_anon_some = !inner_has_opt_variant("some");
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Load(mem_i32(12)));
        f.instruction(&Instruction::LocalSet(7));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Load(mem_i32(16)));
        f.instruction(&Instruction::LocalTee(8));
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
          // Child 0 == `%::` or `::`
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Load(mem_i32(20)));
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(2));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::I32Load(mem_i32(8)));
          f.instruction(&Instruction::LocalSet(10));
          emit_cirru_load_leaf_ptr_len(f, 0, 10, 14, 4, 5, 6);
          f.instruction(&Instruction::LocalGet(4));
          f.instruction(&Instruction::If(BlockType::Empty));
          {
            if allow_anon_none || allow_anon_some {
              emit_bytes_eq_const(f, 5, 6, b"::");
              f.instruction(&Instruction::If(BlockType::Empty));
              {
                // Child 1 == `:none` / `'none` (c_count == 2) or `:some` / `'some` (c_count == 3)
                f.instruction(&Instruction::LocalGet(0));
                f.instruction(&Instruction::I32Load(mem_i32(20)));
                f.instruction(&Instruction::LocalGet(7));
                f.instruction(&Instruction::I32Const(1));
                f.instruction(&Instruction::I32Add);
                f.instruction(&Instruction::I32Const(2));
                f.instruction(&Instruction::I32Shl);
                f.instruction(&Instruction::I32Add);
                f.instruction(&Instruction::I32Load(mem_i32(8)));
                f.instruction(&Instruction::LocalSet(10));
                emit_cirru_load_leaf_ptr_len(f, 0, 10, 14, 4, 5, 6);
                f.instruction(&Instruction::LocalGet(4));
                f.instruction(&Instruction::If(BlockType::Empty));
                {
                  if allow_anon_none {
                    emit_bytes_eq_const(f, 5, 6, b":none");
                    emit_bytes_eq_const(f, 5, 6, b"'none");
                    f.instruction(&Instruction::I32Or);
                    f.instruction(&Instruction::LocalGet(8));
                    f.instruction(&Instruction::I32Const(2));
                    f.instruction(&Instruction::I32Eq);
                    f.instruction(&Instruction::I32And);
                    f.instruction(&Instruction::If(BlockType::Empty));
                    {
                      f.instruction(&Instruction::I32Const(opt_layout.total_bytes));
                      f.instruction(&Instruction::Call(io + FN_ALLOC));
                      f.instruction(&Instruction::LocalTee(11));
                      f.instruction(&Instruction::I32Const(opt_layout.kind_and_size));
                      f.instruction(&Instruction::I32Store(mem_i32(4)));
                      f.instruction(&Instruction::LocalGet(11));
                      f.instruction(&Instruction::I32Const(none_idx));
                      f.instruction(&Instruction::I32Store(mem_i32(8)));
                      f.instruction(&Instruction::LocalGet(2));
                      f.instruction(&Instruction::LocalGet(11));
                      f.instruction(&Instruction::I32Store(mem_i32(8)));
                      f.instruction(&Instruction::I32Const(1));
                      f.instruction(&Instruction::Return);
                    }
                    f.instruction(&Instruction::End);
                  }
                  if allow_anon_some {
                    emit_bytes_eq_const(f, 5, 6, b":some");
                    emit_bytes_eq_const(f, 5, 6, b"'some");
                    f.instruction(&Instruction::I32Or);
                    f.instruction(&Instruction::LocalGet(8));
                    f.instruction(&Instruction::I32Const(3));
                    f.instruction(&Instruction::I32Eq);
                    f.instruction(&Instruction::I32And);
                    f.instruction(&Instruction::If(BlockType::Empty));
                    {
                      f.instruction(&Instruction::LocalGet(0));
                      f.instruction(&Instruction::I32Load(mem_i32(20)));
                      f.instruction(&Instruction::LocalGet(7));
                      f.instruction(&Instruction::I32Const(2));
                      f.instruction(&Instruction::I32Add);
                      f.instruction(&Instruction::I32Const(2));
                      f.instruction(&Instruction::I32Shl);
                      f.instruction(&Instruction::I32Add);
                      f.instruction(&Instruction::I32Load(mem_i32(8)));
                      f.instruction(&Instruction::LocalSet(1));
                    }
                    f.instruction(&Instruction::End);
                  }
                }
                f.instruction(&Instruction::End);
                // Re-load leaf flag for child 0 before `%::` check below in case we fell through
                f.instruction(&Instruction::I32Const(0));
                f.instruction(&Instruction::LocalSet(6));
              }
              f.instruction(&Instruction::End);
            }
            emit_bytes_eq_const(f, 5, 6, b"%::");
            f.instruction(&Instruction::LocalGet(8));
            f.instruction(&Instruction::I32Const(3));
            f.instruction(&Instruction::I32GeU);
            f.instruction(&Instruction::I32And);
            f.instruction(&Instruction::If(BlockType::Empty));
            {
              // Child 1 == `:Option` / `'Option` / `:calcit.core/Option` / `'calcit.core/Option`
              f.instruction(&Instruction::LocalGet(0));
              f.instruction(&Instruction::I32Load(mem_i32(20)));
              f.instruction(&Instruction::LocalGet(7));
              f.instruction(&Instruction::I32Const(1));
              f.instruction(&Instruction::I32Add);
              f.instruction(&Instruction::I32Const(2));
              f.instruction(&Instruction::I32Shl);
              f.instruction(&Instruction::I32Add);
              f.instruction(&Instruction::I32Load(mem_i32(8)));
              f.instruction(&Instruction::LocalSet(10));
              emit_cirru_load_leaf_ptr_len(f, 0, 10, 14, 4, 5, 6);
              f.instruction(&Instruction::LocalGet(4));
              f.instruction(&Instruction::If(BlockType::Empty));
              {
                emit_bytes_eq_const(f, 5, 6, b":Option");
                emit_bytes_eq_const(f, 5, 6, b"'Option");
                f.instruction(&Instruction::I32Or);
                emit_bytes_eq_const(f, 5, 6, b":calcit.core/Option");
                f.instruction(&Instruction::I32Or);
                emit_bytes_eq_const(f, 5, 6, b"'calcit.core/Option");
                f.instruction(&Instruction::I32Or);
                f.instruction(&Instruction::If(BlockType::Empty));
                {
                  // Child 2 == `:none` / `'none` or `:some` / `'some`
                  f.instruction(&Instruction::LocalGet(0));
                  f.instruction(&Instruction::I32Load(mem_i32(20)));
                  f.instruction(&Instruction::LocalGet(7));
                  f.instruction(&Instruction::I32Const(2));
                  f.instruction(&Instruction::I32Add);
                  f.instruction(&Instruction::I32Const(2));
                  f.instruction(&Instruction::I32Shl);
                  f.instruction(&Instruction::I32Add);
                  f.instruction(&Instruction::I32Load(mem_i32(8)));
                  f.instruction(&Instruction::LocalSet(10));
                  emit_cirru_load_leaf_ptr_len(f, 0, 10, 14, 4, 5, 6);
                  f.instruction(&Instruction::LocalGet(4));
                  f.instruction(&Instruction::I32Eqz);
                  f.instruction(&Instruction::If(BlockType::Empty));
                  f.instruction(&Instruction::I32Const(0));
                  f.instruction(&Instruction::Return);
                  f.instruction(&Instruction::End);

                  emit_bytes_eq_const(f, 5, 6, b":none");
                  emit_bytes_eq_const(f, 5, 6, b"'none");
                  f.instruction(&Instruction::I32Or);
                  f.instruction(&Instruction::LocalGet(8));
                  f.instruction(&Instruction::I32Const(3));
                  f.instruction(&Instruction::I32Eq);
                  f.instruction(&Instruction::I32And);
                  f.instruction(&Instruction::If(BlockType::Empty));
                  {
                    f.instruction(&Instruction::I32Const(opt_layout.total_bytes));
                    f.instruction(&Instruction::Call(io + FN_ALLOC));
                    f.instruction(&Instruction::LocalTee(11));
                    f.instruction(&Instruction::I32Const(opt_layout.kind_and_size));
                    f.instruction(&Instruction::I32Store(mem_i32(4)));
                    f.instruction(&Instruction::LocalGet(11));
                    f.instruction(&Instruction::I32Const(none_idx));
                    f.instruction(&Instruction::I32Store(mem_i32(8)));
                    f.instruction(&Instruction::LocalGet(2));
                    f.instruction(&Instruction::LocalGet(11));
                    f.instruction(&Instruction::I32Store(mem_i32(8)));
                    f.instruction(&Instruction::I32Const(1));
                    f.instruction(&Instruction::Return);
                  }
                  f.instruction(&Instruction::End);

                  emit_bytes_eq_const(f, 5, 6, b":some");
                  emit_bytes_eq_const(f, 5, 6, b"'some");
                  f.instruction(&Instruction::I32Or);
                  f.instruction(&Instruction::LocalGet(8));
                  f.instruction(&Instruction::I32Const(4));
                  f.instruction(&Instruction::I32Eq);
                  f.instruction(&Instruction::I32And);
                  f.instruction(&Instruction::If(BlockType::Empty));
                  {
                    // Decode child 3 as `inner` and fall through to wrap in `Option::Some`.
                    f.instruction(&Instruction::LocalGet(0));
                    f.instruction(&Instruction::I32Load(mem_i32(20)));
                    f.instruction(&Instruction::LocalGet(7));
                    f.instruction(&Instruction::I32Const(3));
                    f.instruction(&Instruction::I32Add);
                    f.instruction(&Instruction::I32Const(2));
                    f.instruction(&Instruction::I32Shl);
                    f.instruction(&Instruction::I32Add);
                    f.instruction(&Instruction::I32Load(mem_i32(8)));
                    f.instruction(&Instruction::LocalSet(1));
                  }
                  f.instruction(&Instruction::Else);
                  {
                    f.instruction(&Instruction::I32Const(0));
                    f.instruction(&Instruction::Return);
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
      }
      f.instruction(&Instruction::End);

      // Else decode as `inner` and wrap in `Option::Some` (or fall back to `None` if `inner_admits_nil` was true
      // and the input was a `nil` leaf that `inner` rejected).
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::Call(spec.node_fn_indices[*inner]));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      if inner_admits_nil {
        emit_cirru_load_leaf_ptr_len(f, 0, 1, 3, 4, 5, 6);
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::If(BlockType::Empty));
        {
          emit_bytes_eq_const(f, 5, 6, b"nil");
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::I32Const(opt_layout.total_bytes));
          f.instruction(&Instruction::Call(io + FN_ALLOC));
          f.instruction(&Instruction::LocalTee(11));
          f.instruction(&Instruction::I32Const(opt_layout.kind_and_size));
          f.instruction(&Instruction::I32Store(mem_i32(4)));
          f.instruction(&Instruction::LocalGet(11));
          f.instruction(&Instruction::I32Const(none_idx));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::LocalGet(11));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);
        }
        f.instruction(&Instruction::End);
      }
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      match inner_vt {
        ValType::F64 => {
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::F64Load(mem_f64(8)));
          f.instruction(&Instruction::LocalSet(num_f64));
        }
        _ => {
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Load(mem_i32(8)));
          f.instruction(&Instruction::LocalSet(12));
        }
      }

      f.instruction(&Instruction::I32Const(opt_layout.total_bytes));
      f.instruction(&Instruction::Call(io + FN_ALLOC));
      f.instruction(&Instruction::LocalTee(11));
      f.instruction(&Instruction::I32Const(opt_layout.kind_and_size));
      f.instruction(&Instruction::I32Store(mem_i32(4)));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Const(some_idx));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(11));
      match inner_vt {
        ValType::F64 => {
          f.instruction(&Instruction::LocalGet(num_f64));
          f.instruction(&Instruction::F64Store(mem_f64(16)));
        }
        _ => {
          f.instruction(&Instruction::LocalGet(12));
          f.instruction(&Instruction::I32Store(mem_i32(16)));
        }
      }
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::I32Const(1));
    }
    _ => unreachable!("non-scalar node dispatched to emit_decode_scalar_or_option"),
  }
  Ok(())
}
