//! Deterministic structural hashing runtime dispatch builder.

use super::*;

/// `$dispatch_hash_borrow(ptr: i32) -> i32`:
/// Deterministic 32-bit structural hash over heap objects (`DESC_STRING`, `DESC_BUFFER`,
/// `DESC_ANON_ENUM`, `DESC_ANY`, nominal `Struct`s, and nominal `Enum`s).
pub(in crate::perceus_codegen) fn build_rt_dispatch_hash_borrow(
  env: &CompileEnv<'_>,
  type_sec: &mut TypeSection,
  sig_cache: &mut HashMap<(Vec<ValType>, Vec<ValType>), u32>,
) -> Result<Function, PerceusCodegenError> {
  let any_ty = Arc::new(CalcitTypeAnnotation::Any);
  let dummy_fn = PerceusFn {
    params: vec![PerceusParam {
      sym: Arc::from("ptr"),
      idx: 0,
      ty: any_ty,
      ownership: RcOwnershipClass::HeapManaged,
      param_ownership: calcit_core::perceus_rc::ParamOwnership::Owned,
    }],
    rest_param: None,
    return_ty: Arc::new(CalcitTypeAnnotation::Bool),
    body: Vec::new(),
    export_kind: TypedExportKind::Normal,
    stats: Default::default(),
  };
  let mut cg = FnCodegen::new("$dispatch_hash_borrow", &dummy_fn, false, env, type_sec, sig_cache);
  let ptr = 0u32;

  cg.emit(Instruction::LocalGet(ptr));
  cg.emit(Instruction::I32Eqz);
  cg.emit(Instruction::If(BlockType::Empty));
  cg.block_depth += 1;
  cg.emit(Instruction::I32Const(0));
  cg.emit(Instruction::Return);
  cg.emit(Instruction::End);
  cg.block_depth -= 1;

  let desc = cg.alloc_local(ValType::I32);
  cg.emit(Instruction::LocalGet(ptr));
  cg.emit(Instruction::I32Load(mem_i32(4)));
  cg.emit(Instruction::I32Const(0xFFFF));
  cg.emit(Instruction::I32And);
  cg.emit(Instruction::LocalSet(desc));

  // String, Symbol & Buffer byte FNV-1a
  cg.emit(Instruction::LocalGet(desc));
  cg.emit(Instruction::I32Const(DESC_STRING));
  cg.emit(Instruction::I32Eq);
  cg.emit(Instruction::LocalGet(desc));
  cg.emit(Instruction::I32Const(DESC_SYMBOL));
  cg.emit(Instruction::I32Eq);
  cg.emit(Instruction::I32Or);
  cg.emit(Instruction::LocalGet(desc));
  cg.emit(Instruction::I32Const(DESC_BUFFER));
  cg.emit(Instruction::I32Eq);
  cg.emit(Instruction::I32Or);
  cg.emit(Instruction::If(BlockType::Empty));
  cg.block_depth += 1;
  {
    let h = cg.alloc_local(ValType::I32);
    let len = cg.alloc_local(ValType::I32);
    let idx = cg.alloc_local(ValType::I32);
    cg.emit(Instruction::LocalGet(desc));
    cg.emit(Instruction::I32Const(0x811C_9DC5u32 as i32));
    cg.emit(Instruction::I32Xor);
    cg.emit(Instruction::LocalSet(h));
    cg.emit(Instruction::LocalGet(ptr));
    cg.emit(Instruction::I32Load(mem_i32(8)));
    cg.emit(Instruction::LocalSet(len));
    cg.emit(Instruction::I32Const(0));
    cg.emit(Instruction::LocalSet(idx));
    cg.emit(Instruction::Block(BlockType::Empty));
    cg.emit(Instruction::Loop(BlockType::Empty));
    cg.block_depth += 2;
    {
      cg.emit(Instruction::LocalGet(idx));
      cg.emit(Instruction::LocalGet(len));
      cg.emit(Instruction::I32GeU);
      cg.emit(Instruction::BrIf(1));

      cg.emit(Instruction::LocalGet(h));
      cg.emit(Instruction::LocalGet(ptr));
      cg.emit(Instruction::LocalGet(idx));
      cg.emit(Instruction::I32Add);
      cg.emit(Instruction::I32Load8U(mem_u8(12)));
      cg.emit(Instruction::I32Xor);
      cg.emit(Instruction::I32Const(0x0100_0193));
      cg.emit(Instruction::I32Mul);
      cg.emit(Instruction::LocalSet(h));

      emit_cg_inc_i32(&mut cg, idx);
      cg.emit(Instruction::Br(0));
    }
    cg.emit(Instruction::End);
    cg.emit(Instruction::End);
    cg.block_depth -= 2;
    cg.emit(Instruction::LocalGet(h));
    cg.emit(Instruction::Return);
  }
  cg.emit(Instruction::End);
  cg.block_depth -= 1;

  // CirruQuote (DESC_CIRRU_QUOTE)
  cg.emit(Instruction::LocalGet(desc));
  cg.emit(Instruction::I32Const(DESC_CIRRU_QUOTE));
  cg.emit(Instruction::I32Eq);
  cg.emit(Instruction::If(BlockType::Empty));
  cg.block_depth += 1;
  {
    let h = cg.alloc_local(ValType::I32);
    let len = cg.alloc_local(ValType::I32);
    let idx = cg.alloc_local(ValType::I32);
    cg.emit(Instruction::LocalGet(ptr));
    cg.emit(Instruction::I32Load(mem_i32(8)));
    cg.emit(Instruction::I32Eqz);
    cg.emit(Instruction::If(BlockType::Empty));
    cg.block_depth += 1;
    {
      cg.emit(Instruction::I32Const(0x51A7_C101u32 as i32));
      cg.emit(Instruction::LocalGet(ptr));
      cg.emit(Instruction::I32Load(mem_i32(12)));
      cg.emit(Instruction::Call(FN_DISPATCH_HASH_BORROW));
      cg.emit(Instruction::I32Xor);
      cg.emit(Instruction::I32Const(0x0100_0193));
      cg.emit(Instruction::I32Mul);
      cg.emit(Instruction::Return);
    }
    cg.emit(Instruction::Else);
    {
      cg.emit(Instruction::LocalGet(ptr));
      cg.emit(Instruction::I32Load(mem_i32(12)));
      cg.emit(Instruction::LocalTee(len));
      cg.emit(Instruction::I32Const(0x51A7_C102u32 as i32));
      cg.emit(Instruction::I32Xor);
      cg.emit(Instruction::LocalSet(h));
      cg.emit(Instruction::I32Const(0));
      cg.emit(Instruction::LocalSet(idx));
      cg.emit(Instruction::Block(BlockType::Empty));
      cg.emit(Instruction::Loop(BlockType::Empty));
      cg.block_depth += 2;
      {
        cg.emit(Instruction::LocalGet(idx));
        cg.emit(Instruction::LocalGet(len));
        cg.emit(Instruction::I32GeU);
        cg.emit(Instruction::BrIf(1));

        cg.emit(Instruction::LocalGet(h));
        cg.emit(Instruction::LocalGet(ptr));
        cg.emit(Instruction::LocalGet(idx));
        cg.emit(Instruction::I32Const(3));
        cg.emit(Instruction::I32Shl);
        cg.emit(Instruction::I32Add);
        cg.emit(Instruction::I32Load(mem_i32(16)));
        cg.emit(Instruction::Call(FN_DISPATCH_HASH_BORROW));
        cg.emit(Instruction::I32Xor);
        cg.emit(Instruction::I32Const(0x0100_0193));
        cg.emit(Instruction::I32Mul);
        cg.emit(Instruction::LocalSet(h));

        emit_cg_inc_i32(&mut cg, idx);
        cg.emit(Instruction::Br(0));
      }
      cg.emit(Instruction::End);
      cg.emit(Instruction::End);
      cg.block_depth -= 2;
      cg.emit(Instruction::LocalGet(h));
      cg.emit(Instruction::Return);
    }
    cg.emit(Instruction::End);
    cg.block_depth -= 1;
  }
  cg.emit(Instruction::End);
  cg.block_depth -= 1;

  // AnonymousEnum
  if env.registry.uses_anon_enum {
    let number_any_tag = env.registry.any_type_ids.get("number").copied().unwrap_or(-1);
    cg.emit(Instruction::LocalGet(desc));
    cg.emit(Instruction::I32Const(DESC_ANON_ENUM));
    cg.emit(Instruction::I32Eq);
    cg.emit(Instruction::If(BlockType::Empty));
    cg.block_depth += 1;
    {
      let h = cg.alloc_local(ValType::I32);
      let arity = cg.alloc_local(ValType::I32);
      let idx = cg.alloc_local(ValType::I32);
      let slot = cg.alloc_local(ValType::I32);
      cg.emit(Instruction::LocalGet(ptr));
      cg.emit(Instruction::I32Load(mem_i32(8)));
      cg.emit(Instruction::I32Const(0x9E37_79B9u32 as i32));
      cg.emit(Instruction::I32Mul);
      cg.emit(Instruction::LocalGet(ptr));
      cg.emit(Instruction::I32Load(mem_i32(12)));
      cg.emit(Instruction::LocalTee(arity));
      cg.emit(Instruction::I32Xor);
      cg.emit(Instruction::LocalSet(h));
      cg.emit(Instruction::I32Const(0));
      cg.emit(Instruction::LocalSet(idx));

      cg.emit(Instruction::Block(BlockType::Empty));
      cg.emit(Instruction::Loop(BlockType::Empty));
      cg.block_depth += 2;
      {
        cg.emit(Instruction::LocalGet(idx));
        cg.emit(Instruction::LocalGet(arity));
        cg.emit(Instruction::I32GeU);
        cg.emit(Instruction::BrIf(1));

        cg.emit(Instruction::LocalGet(ptr));
        cg.emit(Instruction::LocalGet(idx));
        cg.emit(Instruction::I32Const(4));
        cg.emit(Instruction::I32Shl);
        cg.emit(Instruction::I32Add);
        cg.emit(Instruction::LocalTee(slot));
        cg.emit(Instruction::I32Load(mem_i32(20)));
        cg.emit(Instruction::If(BlockType::Result(ValType::I32)));
        cg.block_depth += 1;
        {
          cg.emit(Instruction::LocalGet(slot));
          cg.emit(Instruction::I32Load(mem_i32(24)));
          cg.emit(Instruction::Call(FN_DISPATCH_HASH_BORROW));
        }
        cg.emit(Instruction::Else);
        {
          cg.emit(Instruction::LocalGet(slot));
          cg.emit(Instruction::I32Load(mem_i32(16)));
          cg.emit(Instruction::I32Const(number_any_tag));
          cg.emit(Instruction::I32Eq);
          cg.emit(Instruction::If(BlockType::Result(ValType::I32)));
          cg.block_depth += 1;
          let fv = cg.alloc_local(ValType::F64);
          cg.emit(Instruction::LocalGet(slot));
          cg.emit(Instruction::F64Load(mem_f64(24)));
          cg.emit(Instruction::LocalSet(fv));
          cg.emit_hash_f64_local(fv);
          cg.emit(Instruction::Else);
          cg.emit(Instruction::LocalGet(slot));
          cg.emit(Instruction::I32Load(mem_i32(24)));
          cg.emit(Instruction::End);
          cg.block_depth -= 1;
        }
        cg.emit(Instruction::End);
        cg.block_depth -= 1;

        cg.emit(Instruction::LocalGet(h));
        cg.emit(Instruction::I32Const(31));
        cg.emit(Instruction::I32Mul);
        cg.emit(Instruction::I32Add);
        cg.emit(Instruction::LocalSet(h));

        emit_cg_inc_i32(&mut cg, idx);
        cg.emit(Instruction::Br(0));
      }
      cg.emit(Instruction::End);
      cg.emit(Instruction::End);
      cg.block_depth -= 2;
      cg.emit(Instruction::LocalGet(h));
      cg.emit(Instruction::Return);
    }
    cg.emit(Instruction::End);
    cg.block_depth -= 1;
  }

  // List / Set / Map inside `$dispatch_hash_borrow`
  cg.emit(Instruction::LocalGet(desc));
  cg.emit(Instruction::I32Const(DESC_LIST_SCALAR));
  cg.emit(Instruction::I32Eq);
  cg.emit(Instruction::LocalGet(desc));
  cg.emit(Instruction::I32Const(DESC_LIST_HEAP));
  cg.emit(Instruction::I32Eq);
  cg.emit(Instruction::I32Or);
  cg.emit(Instruction::If(BlockType::Empty));
  cg.block_depth += 1;
  {
    let h = cg.alloc_local(ValType::I32);
    let len = cg.alloc_local(ValType::I32);
    let idx = cg.alloc_local(ValType::I32);
    let fv = cg.alloc_local(ValType::F64);
    cg.emit(Instruction::LocalGet(ptr));
    cg.emit(Instruction::I32Load(mem_i32(8)));
    cg.emit(Instruction::LocalTee(len));
    cg.emit(Instruction::I32Const(0x27D4_EB2D));
    cg.emit(Instruction::I32Xor);
    cg.emit(Instruction::LocalSet(h));
    cg.emit(Instruction::I32Const(0));
    cg.emit(Instruction::LocalSet(idx));
    cg.emit(Instruction::Block(BlockType::Empty));
    cg.emit(Instruction::Loop(BlockType::Empty));
    cg.block_depth += 2;
    {
      cg.emit(Instruction::LocalGet(idx));
      cg.emit(Instruction::LocalGet(len));
      cg.emit(Instruction::I32GeU);
      cg.emit(Instruction::BrIf(1));

      cg.emit(Instruction::LocalGet(desc));
      cg.emit(Instruction::I32Const(DESC_LIST_HEAP));
      cg.emit(Instruction::I32Eq);
      cg.emit(Instruction::If(BlockType::Result(ValType::I32)));
      cg.block_depth += 1;
      cg.emit(Instruction::LocalGet(ptr));
      cg.emit(Instruction::LocalGet(idx));
      cg.emit(Instruction::I32Const(3));
      cg.emit(Instruction::I32Shl);
      cg.emit(Instruction::I32Add);
      cg.emit(Instruction::I32Load(mem_i32(16)));
      cg.emit(Instruction::Call(FN_DISPATCH_HASH_BORROW));
      cg.emit(Instruction::Else);
      cg.emit(Instruction::LocalGet(ptr));
      cg.emit(Instruction::LocalGet(idx));
      cg.emit(Instruction::I32Const(3));
      cg.emit(Instruction::I32Shl);
      cg.emit(Instruction::I32Add);
      cg.emit(Instruction::F64Load(mem_f64(16)));
      cg.emit(Instruction::LocalSet(fv));
      cg.emit_hash_f64_local(fv);
      cg.emit(Instruction::End);
      cg.block_depth -= 1;

      cg.emit(Instruction::LocalGet(h));
      cg.emit(Instruction::I32Const(31));
      cg.emit(Instruction::I32Mul);
      cg.emit(Instruction::I32Add);
      cg.emit(Instruction::LocalSet(h));

      emit_cg_inc_i32(&mut cg, idx);
      cg.emit(Instruction::Br(0));
    }
    cg.emit(Instruction::End);
    cg.emit(Instruction::End);
    cg.block_depth -= 2;
    cg.emit(Instruction::LocalGet(h));
    cg.emit(Instruction::Return);
  }
  cg.emit(Instruction::End);
  cg.block_depth -= 1;

  cg.emit(Instruction::LocalGet(desc));
  cg.emit(Instruction::I32Const(DESC_SET_SCALAR));
  cg.emit(Instruction::I32Eq);
  cg.emit(Instruction::LocalGet(desc));
  cg.emit(Instruction::I32Const(DESC_SET_HEAP));
  cg.emit(Instruction::I32Eq);
  cg.emit(Instruction::I32Or);
  cg.emit(Instruction::If(BlockType::Empty));
  cg.block_depth += 1;
  {
    let acc = cg.alloc_local(ValType::I32);
    let len = cg.alloc_local(ValType::I32);
    let idx = cg.alloc_local(ValType::I32);
    let eh = cg.alloc_local(ValType::I32);
    let fv = cg.alloc_local(ValType::F64);
    cg.emit(Instruction::LocalGet(ptr));
    cg.emit(Instruction::I32Load(mem_i32(8)));
    cg.emit(Instruction::LocalTee(len));
    cg.emit(Instruction::I32Const(0x9E37_79B9u32 as i32));
    cg.emit(Instruction::I32Mul);
    cg.emit(Instruction::LocalSet(acc));
    cg.emit(Instruction::I32Const(0));
    cg.emit(Instruction::LocalSet(idx));
    cg.emit(Instruction::Block(BlockType::Empty));
    cg.emit(Instruction::Loop(BlockType::Empty));
    cg.block_depth += 2;
    {
      cg.emit(Instruction::LocalGet(idx));
      cg.emit(Instruction::LocalGet(len));
      cg.emit(Instruction::I32GeU);
      cg.emit(Instruction::BrIf(1));

      cg.emit(Instruction::LocalGet(desc));
      cg.emit(Instruction::I32Const(DESC_SET_HEAP));
      cg.emit(Instruction::I32Eq);
      cg.emit(Instruction::If(BlockType::Result(ValType::I32)));
      cg.block_depth += 1;
      cg.emit(Instruction::LocalGet(ptr));
      cg.emit(Instruction::LocalGet(idx));
      cg.emit(Instruction::I32Const(3));
      cg.emit(Instruction::I32Shl);
      cg.emit(Instruction::I32Add);
      cg.emit(Instruction::I32Load(mem_i32(16)));
      cg.emit(Instruction::Call(FN_DISPATCH_HASH_BORROW));
      cg.emit(Instruction::Else);
      cg.emit(Instruction::LocalGet(ptr));
      cg.emit(Instruction::LocalGet(idx));
      cg.emit(Instruction::I32Const(3));
      cg.emit(Instruction::I32Shl);
      cg.emit(Instruction::I32Add);
      cg.emit(Instruction::F64Load(mem_f64(16)));
      cg.emit(Instruction::LocalSet(fv));
      cg.emit_hash_f64_local(fv);
      cg.emit(Instruction::End);
      cg.block_depth -= 1;

      cg.emit(Instruction::I32Const(0x85EB_CA6Bu32 as i32));
      cg.emit(Instruction::I32Mul);
      cg.emit(Instruction::LocalTee(eh));
      cg.emit(Instruction::LocalGet(eh));
      cg.emit(Instruction::I32Const(15));
      cg.emit(Instruction::I32ShrU);
      cg.emit(Instruction::I32Xor);
      cg.emit(Instruction::LocalGet(acc));
      cg.emit(Instruction::I32Add);
      cg.emit(Instruction::LocalSet(acc));

      emit_cg_inc_i32(&mut cg, idx);
      cg.emit(Instruction::Br(0));
    }
    cg.emit(Instruction::End);
    cg.emit(Instruction::End);
    cg.block_depth -= 2;
    cg.emit(Instruction::LocalGet(acc));
    cg.emit(Instruction::Return);
  }
  cg.emit(Instruction::End);
  cg.block_depth -= 1;

  cg.emit(Instruction::LocalGet(desc));
  cg.emit(Instruction::I32Const(DESC_MAP_SS));
  cg.emit(Instruction::I32GeU);
  cg.emit(Instruction::LocalGet(desc));
  cg.emit(Instruction::I32Const(DESC_MAP_HH));
  cg.emit(Instruction::I32LeU);
  cg.emit(Instruction::I32And);
  cg.emit(Instruction::If(BlockType::Empty));
  cg.block_depth += 1;
  {
    let acc = cg.alloc_local(ValType::I32);
    let len = cg.alloc_local(ValType::I32);
    let idx = cg.alloc_local(ValType::I32);
    let entry = cg.alloc_local(ValType::I32);
    let kh = cg.alloc_local(ValType::I32);
    let fv = cg.alloc_local(ValType::F64);
    cg.emit(Instruction::LocalGet(ptr));
    cg.emit(Instruction::I32Load(mem_i32(8)));
    cg.emit(Instruction::LocalTee(len));
    cg.emit(Instruction::I32Const(0x5A82_7999));
    cg.emit(Instruction::I32Mul);
    cg.emit(Instruction::LocalSet(acc));
    cg.emit(Instruction::I32Const(0));
    cg.emit(Instruction::LocalSet(idx));
    cg.emit(Instruction::Block(BlockType::Empty));
    cg.emit(Instruction::Loop(BlockType::Empty));
    cg.block_depth += 2;
    {
      cg.emit(Instruction::LocalGet(idx));
      cg.emit(Instruction::LocalGet(len));
      cg.emit(Instruction::I32GeU);
      cg.emit(Instruction::BrIf(1));

      cg.emit(Instruction::LocalGet(ptr));
      cg.emit(Instruction::LocalGet(idx));
      cg.emit(Instruction::I32Const(4));
      cg.emit(Instruction::I32Shl);
      cg.emit(Instruction::I32Add);
      cg.emit(Instruction::LocalSet(entry));

      cg.emit(Instruction::LocalGet(desc));
      cg.emit(Instruction::I32Const(DESC_MAP_HS));
      cg.emit(Instruction::I32GeU);
      cg.emit(Instruction::If(BlockType::Result(ValType::I32)));
      cg.block_depth += 1;
      cg.emit(Instruction::LocalGet(entry));
      cg.emit(Instruction::I32Load(mem_i32(16)));
      cg.emit(Instruction::Call(FN_DISPATCH_HASH_BORROW));
      cg.emit(Instruction::Else);
      cg.emit(Instruction::LocalGet(entry));
      cg.emit(Instruction::F64Load(mem_f64(16)));
      cg.emit(Instruction::LocalSet(fv));
      cg.emit_hash_f64_local(fv);
      cg.emit(Instruction::End);
      cg.block_depth -= 1;
      cg.emit(Instruction::I32Const(0xCC9E_2D51u32 as i32));
      cg.emit(Instruction::I32Mul);
      cg.emit(Instruction::LocalSet(kh));

      cg.emit(Instruction::LocalGet(desc));
      cg.emit(Instruction::I32Const(DESC_MAP_SH));
      cg.emit(Instruction::I32Eq);
      cg.emit(Instruction::LocalGet(desc));
      cg.emit(Instruction::I32Const(DESC_MAP_HH));
      cg.emit(Instruction::I32Eq);
      cg.emit(Instruction::I32Or);
      cg.emit(Instruction::If(BlockType::Result(ValType::I32)));
      cg.block_depth += 1;
      cg.emit(Instruction::LocalGet(entry));
      cg.emit(Instruction::I32Load(mem_i32(24)));
      cg.emit(Instruction::Call(FN_DISPATCH_HASH_BORROW));
      cg.emit(Instruction::Else);
      cg.emit(Instruction::LocalGet(entry));
      cg.emit(Instruction::F64Load(mem_f64(24)));
      cg.emit(Instruction::LocalSet(fv));
      cg.emit_hash_f64_local(fv);
      cg.emit(Instruction::End);
      cg.block_depth -= 1;
      cg.emit(Instruction::I32Const(0x1B87_3593));
      cg.emit(Instruction::I32Mul);
      cg.emit(Instruction::LocalGet(kh));
      cg.emit(Instruction::I32Xor);
      cg.emit(Instruction::LocalGet(acc));
      cg.emit(Instruction::I32Add);
      cg.emit(Instruction::LocalSet(acc));

      emit_cg_inc_i32(&mut cg, idx);
      cg.emit(Instruction::Br(0));
    }
    cg.emit(Instruction::End);
    cg.emit(Instruction::End);
    cg.block_depth -= 2;
    cg.emit(Instruction::LocalGet(acc));
    cg.emit(Instruction::Return);
  }
  cg.emit(Instruction::End);
  cg.block_depth -= 1;

  // Nominal Structs (and heterogeneous Tuples)
  for layout in &env.registry.structs {
    cg.emit(Instruction::LocalGet(desc));
    cg.emit(Instruction::I32Const(layout.desc_id));
    cg.emit(Instruction::I32Eq);
    cg.emit(Instruction::If(BlockType::Empty));
    cg.block_depth += 1;
    let h = cg.alloc_local(ValType::I32);
    cg.emit(Instruction::I32Const(fnv1a_hash_str(&layout.base_key)));
    cg.emit(Instruction::LocalSet(h));
    if env.component.is_resource_desc(layout.desc_id) {
      cg.emit(Instruction::LocalGet(h));
      cg.emit(Instruction::I32Const(0x0100_0193));
      cg.emit(Instruction::I32Mul);
      cg.emit(Instruction::LocalGet(ptr));
      cg.emit(Instruction::I32Xor);
      cg.emit(Instruction::Return);
      cg.emit(Instruction::End);
      cg.block_depth -= 1;
      continue;
    }
    for (i, field) in layout.fields.iter().enumerate() {
      let f_tmp = cg.alloc_local(field.val_type);
      cg.emit(Instruction::LocalGet(ptr));
      cg.emit_load_slot(layout.field_offset(i), field.val_type);
      cg.emit(Instruction::LocalSet(f_tmp));
      if field.ownership.is_heap_managed() && field.val_type == ValType::I32 {
        cg.emit(Instruction::LocalGet(f_tmp));
        cg.emit(Instruction::Call(FN_DISPATCH_HASH_BORROW));
      } else {
        cg.emit_borrowed_hash(field.ty.as_ref(), f_tmp, 0)?;
      }
      cg.emit(Instruction::LocalGet(h));
      cg.emit(Instruction::I32Const(0x0100_0193));
      cg.emit(Instruction::I32Mul);
      cg.emit(Instruction::I32Xor);
      cg.emit(Instruction::LocalSet(h));
    }
    cg.emit(Instruction::LocalGet(h));
    cg.emit(Instruction::Return);
    cg.emit(Instruction::End);
    cg.block_depth -= 1;
  }

  // Nominal Enums
  for layout in &env.registry.enums {
    cg.emit(Instruction::LocalGet(desc));
    cg.emit(Instruction::I32Const(layout.desc_id));
    cg.emit(Instruction::I32Eq);
    cg.emit(Instruction::If(BlockType::Empty));
    cg.block_depth += 1;
    let h = cg.alloc_local(ValType::I32);
    let tag_v = cg.alloc_local(ValType::I32);
    cg.emit(Instruction::LocalGet(ptr));
    cg.emit(Instruction::I32Load(mem_i32(8)));
    cg.emit(Instruction::LocalTee(tag_v));
    cg.emit(Instruction::I32Const(0x9E37_79B9u32 as i32));
    cg.emit(Instruction::I32Mul);
    cg.emit(Instruction::I32Const(fnv1a_hash_str(&layout.base_key)));
    cg.emit(Instruction::I32Xor);
    cg.emit(Instruction::LocalSet(h));

    for (v_idx, variant) in layout.variants.iter().enumerate() {
      if variant.payloads.is_empty() {
        continue;
      }
      cg.emit(Instruction::LocalGet(tag_v));
      cg.emit(Instruction::I32Const(v_idx as i32));
      cg.emit(Instruction::I32Eq);
      cg.emit(Instruction::If(BlockType::Empty));
      cg.block_depth += 1;
      for (p_idx, &(p_val_ty, p_own)) in variant.payloads.iter().enumerate() {
        let p_tmp = cg.alloc_local(p_val_ty);
        cg.emit(Instruction::LocalGet(ptr));
        cg.emit_load_slot(EnumLayout::payload_offset(p_idx), p_val_ty);
        cg.emit(Instruction::LocalSet(p_tmp));
        if let CalcitTypeAnnotation::Nullable(inner) = variant.payload_types[p_idx].as_ref() {
          let opt_ty = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![inner.clone()]));
          let none_idx = env
            .registry
            .lookup_enum_spec(None, &opt_ty, None)
            .and_then(|ol| ol.resolve_variant_index(&EdnTag::new("none"), None))
            .unwrap_or(0) as i32;
          cg.emit(Instruction::LocalGet(p_tmp));
          cg.emit(Instruction::I32Load(mem_i32(8)));
          cg.emit(Instruction::I32Const(none_idx));
          cg.emit(Instruction::I32Eq);
          cg.emit(Instruction::If(BlockType::Result(ValType::I32)));
          cg.block_depth += 1;
          let zero_tmp = cg.alloc_local(ValType::I32);
          cg.emit(Instruction::I32Const(0));
          cg.emit(Instruction::LocalSet(zero_tmp));
          cg.emit_borrowed_hash(&CalcitTypeAnnotation::Nil, zero_tmp, 0)?;
          cg.emit(Instruction::Else);
          cg.emit(Instruction::LocalGet(p_tmp));
          cg.emit(Instruction::Call(FN_DISPATCH_HASH_BORROW));
          cg.emit(Instruction::End);
          cg.block_depth -= 1;
        } else if p_own.is_heap_managed() && p_val_ty == ValType::I32 {
          cg.emit(Instruction::LocalGet(p_tmp));
          cg.emit(Instruction::Call(FN_DISPATCH_HASH_BORROW));
        } else {
          cg.emit_borrowed_hash(variant.payload_types[p_idx].as_ref(), p_tmp, 0)?;
        }
        cg.emit(Instruction::LocalGet(h));
        cg.emit(Instruction::I32Const(0x0100_0193));
        cg.emit(Instruction::I32Mul);
        cg.emit(Instruction::I32Xor);
        cg.emit(Instruction::LocalSet(h));
      }
      cg.emit(Instruction::LocalGet(h));
      cg.emit(Instruction::Return);
      cg.emit(Instruction::End);
      cg.block_depth -= 1;
    }
    cg.emit(Instruction::LocalGet(h));
    cg.emit(Instruction::Return);
    cg.emit(Instruction::End);
    cg.block_depth -= 1;
  }

  // Existential `Any` / boxed union scalar cells (`DESC_ANY`): hash the payload
  // transparently so boxed union members match direct member hashes.
  cg.emit(Instruction::LocalGet(desc));
  cg.emit(Instruction::I32Const(DESC_ANY));
  cg.emit(Instruction::I32Eq);
  cg.emit(Instruction::If(BlockType::Empty));
  cg.block_depth += 1;
  {
    let tag_id_local = cg.alloc_local(ValType::I32);
    cg.emit(Instruction::LocalGet(ptr));
    cg.emit(Instruction::I32Load(mem_i32(8)));
    cg.emit(Instruction::LocalSet(tag_id_local));
    for (&tag_id, concrete_ty) in &env.registry.boxed_any_types {
      cg.emit(Instruction::LocalGet(tag_id_local));
      cg.emit(Instruction::I32Const(tag_id));
      cg.emit(Instruction::I32Eq);
      cg.emit(Instruction::If(BlockType::Empty));
      cg.block_depth += 1;
      let v_ty = wasm_val_type(concrete_ty.as_ref());
      let pv = cg.alloc_local(v_ty);
      cg.emit(Instruction::LocalGet(ptr));
      cg.emit_load_slot(16, v_ty);
      cg.emit(Instruction::LocalSet(pv));
      cg.emit_borrowed_hash(concrete_ty.as_ref(), pv, 0)?;
      cg.emit(Instruction::Return);
      cg.emit(Instruction::End);
      cg.block_depth -= 1;
    }
    cg.emit(Instruction::LocalGet(tag_id_local));
    cg.emit(Instruction::Return);
  }
  cg.emit(Instruction::End);
  cg.block_depth -= 1;

  cg.emit(Instruction::LocalGet(ptr));
  Ok(cg.finish())
}
