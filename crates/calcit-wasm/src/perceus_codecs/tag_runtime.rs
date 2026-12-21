//! Runtime dynamic tag interning (`&turn-tag` / `to-tag`) and Unicode scalar tag comparison.

use wasm_encoder::{BlockType, Function, Ieee64, Instruction, ValType};

use crate::perceus_codegen::{CompileEnv, DYN_TAG_COUNT_ADDR, DYN_TAG_HEAD_ADDR, FN_ALLOC, GLOBAL_LIVE_ALLOCS, mem_i32, mem_u8};

fn emit_bytes_eq_slice(f: &mut Function, ptr_a: u32, ptr_b: u32, len: u32, idx: u32, eq_out: u32) {
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::LocalSet(eq_out));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(idx));
  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(idx));
    f.instruction(&Instruction::LocalGet(len));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(ptr_a));
    f.instruction(&Instruction::LocalGet(idx));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem_u8(0)));
    f.instruction(&Instruction::LocalGet(ptr_b));
    f.instruction(&Instruction::LocalGet(idx));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem_u8(0)));
    f.instruction(&Instruction::I32Ne);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(eq_out));
    f.instruction(&Instruction::Br(2));
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(idx));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(idx));
    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);
}

/// `$rt_turn_tag(str_ptr: i32) -> tag_id: i32` (borrows `str_ptr`; caller drops if owned).
/// Matches against static interned tags first, then the runtime dynamic tag linked list,
/// and finally interns a new immortal tag node without increasing `GLOBAL_LIVE_ALLOCS`.
pub(super) fn build_fn_turn_tag(env: &CompileEnv<'_>) -> Function {
  let io = env.import_offset;
  let static_tag_count = env.registry.tag_ids.len() as i32;

  // Param 0: str_ptr
  // Locals: 1=s_ptr, 2=s_len, 3=node, 4=cmp_ptr, 5=idx, 6=eq, 7=total_bytes, 8=new_tid
  let mut f = Function::new([(8, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(12));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalSet(1));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalSet(2));

  // 1. Check static interned tags
  for (name, &tid) in &env.registry.tag_ids {
    let (addr, len) = env.registry.lookup_string(name.as_bytes());
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(len));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::I32Const(addr));
      f.instruction(&Instruction::LocalSet(4));
      emit_bytes_eq_slice(&mut f, 1, 4, 2, 5, 6);
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(tid));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);
    }
    f.instruction(&Instruction::End);
  }

  // 2. Walk dynamic tag linked list at DYN_TAG_HEAD_ADDR
  // Node layout: [next: i32 @ 0][tag_id: i32 @ 4][len: i32 @ 8][bytes @ 12..]
  f.instruction(&Instruction::I32Const(DYN_TAG_HEAD_ADDR));
  f.instruction(&Instruction::I32Load(mem_i32(0)));
  f.instruction(&Instruction::LocalSet(3));
  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Const(12));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(4));
      emit_bytes_eq_slice(&mut f, 1, 4, 2, 5, 6);
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Load(mem_i32(4)));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Load(mem_i32(0)));
    f.instruction(&Instruction::LocalSet(3));
    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  // 3. Allocate new immortal dynamic tag node (12-byte header + len bytes, 8-byte aligned, always >= 16)
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(19));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::I32Const(-8));
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::LocalTee(7));
  f.instruction(&Instruction::Call(io + FN_ALLOC));
  f.instruction(&Instruction::LocalSet(3));

  // Immortal symbol interning does not count against per-turn RC live_allocs
  f.instruction(&Instruction::GlobalGet(GLOBAL_LIVE_ALLOCS));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Sub);
  f.instruction(&Instruction::GlobalSet(GLOBAL_LIVE_ALLOCS));

  // Assign next dynamic tag_id = static_tag_count + 1 + dyn_count
  f.instruction(&Instruction::I32Const(DYN_TAG_COUNT_ADDR));
  f.instruction(&Instruction::I32Load(mem_i32(0)));
  f.instruction(&Instruction::LocalTee(5));
  f.instruction(&Instruction::I32Const(static_tag_count + 1));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalSet(8));

  f.instruction(&Instruction::I32Const(DYN_TAG_COUNT_ADDR));
  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::I32Store(mem_i32(0)));

  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Const(DYN_TAG_HEAD_ADDR));
  f.instruction(&Instruction::I32Load(mem_i32(0)));
  f.instruction(&Instruction::I32Store(mem_i32(0)));

  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::LocalGet(8));
  f.instruction(&Instruction::I32Store(mem_i32(4)));

  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Store(mem_i32(8)));

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32GtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Const(12));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::I32Const(DYN_TAG_HEAD_ADDR));
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Store(mem_i32(0)));

  f.instruction(&Instruction::LocalGet(8));
  f.instruction(&Instruction::End);
  f
}

fn emit_lookup_tag_ptr_len(f: &mut Function, env: &CompileEnv<'_>, tid_local: u32, ptr_out: u32, len_out: u32, node_tmp: u32) {
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(ptr_out));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(len_out));

  let mut open = 0usize;
  for (name, &tid) in &env.registry.tag_ids {
    let (addr, len) = env.registry.lookup_string(name.as_bytes());
    f.instruction(&Instruction::LocalGet(tid_local));
    f.instruction(&Instruction::I32Const(tid));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    open += 1;
    f.instruction(&Instruction::I32Const(addr));
    f.instruction(&Instruction::LocalSet(ptr_out));
    f.instruction(&Instruction::I32Const(len));
    f.instruction(&Instruction::LocalSet(len_out));
    f.instruction(&Instruction::Else);
  }

  // Fallback: walk dynamic tag list
  f.instruction(&Instruction::I32Const(DYN_TAG_HEAD_ADDR));
  f.instruction(&Instruction::I32Load(mem_i32(0)));
  f.instruction(&Instruction::LocalSet(node_tmp));
  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(node_tmp));
    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(node_tmp));
    f.instruction(&Instruction::I32Load(mem_i32(4)));
    f.instruction(&Instruction::LocalGet(tid_local));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(node_tmp));
    f.instruction(&Instruction::I32Const(12));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(ptr_out));
    f.instruction(&Instruction::LocalGet(node_tmp));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::LocalSet(len_out));
    f.instruction(&Instruction::Br(2));
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(node_tmp));
    f.instruction(&Instruction::I32Load(mem_i32(0)));
    f.instruction(&Instruction::LocalSet(node_tmp));
    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  for _ in 0..open {
    f.instruction(&Instruction::End);
  }
}

/// `$rt_tag_compare(a_tid: i32, b_tid: i32) -> f64` (-1.0, 0.0, or 1.0 in UTF-8 / Unicode scalar order).
pub(super) fn build_fn_tag_compare(env: &CompileEnv<'_>) -> Function {
  // Params: 0=a_tid, 1=b_tid
  // Locals: 2=ptr_a, 3=len_a, 4=ptr_b, 5=len_b, 6=node, 7=min_len, 8=i, 9=ba, 10=bb
  let mut f = Function::new([(9, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::F64Const(Ieee64::from(0.0)));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  emit_lookup_tag_ptr_len(&mut f, env, 0, 2, 3, 6);
  emit_lookup_tag_ptr_len(&mut f, env, 1, 4, 5, 6);

  // min_len = len_a < len_b ? len_a : len_b
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::I32LtU);
  f.instruction(&Instruction::Select);
  f.instruction(&Instruction::LocalSet(7));

  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(8));
  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem_u8(0)));
    f.instruction(&Instruction::LocalSet(9));

    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem_u8(0)));
    f.instruction(&Instruction::LocalSet(10));

    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::LocalGet(10));
    f.instruction(&Instruction::I32LtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::F64Const(Ieee64::from(-1.0)));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::LocalGet(10));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::F64Const(Ieee64::from(1.0)));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(8));
    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::I32LtU);
  f.instruction(&Instruction::If(BlockType::Result(ValType::F64)));
  f.instruction(&Instruction::F64Const(Ieee64::from(-1.0)));
  f.instruction(&Instruction::Else);
  f.instruction(&Instruction::F64Const(Ieee64::from(1.0)));
  f.instruction(&Instruction::F64Const(Ieee64::from(0.0)));
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::I32GtU);
  f.instruction(&Instruction::Select);
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);
  f
}
