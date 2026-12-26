//! Equality, hashing, generic comparison, and `type-of` lowering for [`FnCodegen`].

use super::*;

impl<'a> FnCodegen<'a> {
  pub(in crate::perceus_codegen) fn emit_borrowed_equals(
    &mut self,
    ty: &CalcitTypeAnnotation,
    a_local: u32,
    b_local: u32,
    depth: usize,
  ) -> Result<(), PerceusCodegenError> {
    if depth > 16 {
      return Err(PerceusCodegenError::new(
        self.owner,
        "exceeded maximum structural equality nesting depth",
      ));
    }
    if let Some(expanded) = unwrap_schema_alias(ty) {
      return self.emit_borrowed_equals(expanded.as_ref(), a_local, b_local, depth + 1);
    }

    if classify_ownership(ty).is_scalar() {
      match wasm_val_type(ty) {
        ValType::F64 => self.emit_f64_eq_locals(a_local, b_local),
        ValType::I32 => {
          self.emit(Instruction::LocalGet(a_local));
          self.emit(Instruction::LocalGet(b_local));
          self.emit(Instruction::I32Eq);
        }
        _ => unreachable!(),
      }
      return Ok(());
    }

    if matches!(
      ty,
      CalcitTypeAnnotation::String | CalcitTypeAnnotation::Symbol | CalcitTypeAnnotation::Buffer
    ) {
      self.emit(Instruction::LocalGet(a_local));
      self.emit(Instruction::LocalGet(b_local));
      self.emit(Instruction::Call(FN_STR_EQ_BORROW));
      return Ok(());
    }

    if matches!(ty, CalcitTypeAnnotation::CirruQuote) {
      self.emit(Instruction::LocalGet(a_local));
      self.emit(Instruction::LocalGet(b_local));
      self.emit(Instruction::Call(FN_DISPATCH_EQ_BORROW));
      return Ok(());
    }

    if let Some(elem_ty) = extract_list_elem_type(ty) {
      let elem_val_ty = wasm_val_type(elem_ty.as_ref());
      self.emit(Instruction::LocalGet(a_local));
      self.emit(Instruction::LocalGet(b_local));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::If(BlockType::Result(ValType::I32)));
      self.block_depth += 1;
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::Else);
      {
        let len_a = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(a_local));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::LocalTee(len_a));
        self.emit(Instruction::LocalGet(b_local));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::I32Ne);
        self.emit(Instruction::If(BlockType::Result(ValType::I32)));
        self.block_depth += 1;
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::Else);
        {
          let i_tmp = self.alloc_local(ValType::I32);
          let eq_acc = self.alloc_local(ValType::I32);
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::LocalSet(i_tmp));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::LocalSet(eq_acc));

          self.emit(Instruction::Block(BlockType::Empty));
          self.emit(Instruction::Loop(BlockType::Empty));
          self.block_depth += 2;
          {
            self.emit(Instruction::LocalGet(i_tmp));
            self.emit(Instruction::LocalGet(len_a));
            self.emit(Instruction::I32GeU);
            self.emit(Instruction::BrIf(1));

            let ea = self.alloc_local(elem_val_ty);
            self.emit(Instruction::LocalGet(a_local));
            self.emit(Instruction::LocalGet(i_tmp));
            self.emit(Instruction::I32Const(3));
            self.emit(Instruction::I32Shl);
            self.emit(Instruction::I32Add);
            self.emit_load_slot(16, elem_val_ty);
            self.emit(Instruction::LocalSet(ea));

            let eb = self.alloc_local(elem_val_ty);
            self.emit(Instruction::LocalGet(b_local));
            self.emit(Instruction::LocalGet(i_tmp));
            self.emit(Instruction::I32Const(3));
            self.emit(Instruction::I32Shl);
            self.emit(Instruction::I32Add);
            self.emit_load_slot(16, elem_val_ty);
            self.emit(Instruction::LocalSet(eb));

            self.emit_borrowed_equals(elem_ty.as_ref(), ea, eb, depth + 1)?;
            self.emit(Instruction::I32Eqz);
            self.emit(Instruction::If(BlockType::Empty));
            self.block_depth += 1;
            self.emit(Instruction::I32Const(0));
            self.emit(Instruction::LocalSet(eq_acc));
            self.emit(Instruction::Br(2));
            self.emit(Instruction::End);
            self.block_depth -= 1;

            self.emit(Instruction::LocalGet(i_tmp));
            self.emit(Instruction::I32Const(1));
            self.emit(Instruction::I32Add);
            self.emit(Instruction::LocalSet(i_tmp));
            self.emit(Instruction::Br(0));
          }
          self.emit(Instruction::End);
          self.emit(Instruction::End);
          self.block_depth -= 2;

          self.emit(Instruction::LocalGet(eq_acc));
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;
      return Ok(());
    }

    if let Some(elem_ty) = extract_set_elem_type(ty) {
      let elem_val_ty = wasm_val_type(elem_ty.as_ref());
      self.emit(Instruction::LocalGet(a_local));
      self.emit(Instruction::LocalGet(b_local));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::If(BlockType::Result(ValType::I32)));
      self.block_depth += 1;
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::Else);
      {
        let len_a = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(a_local));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::LocalTee(len_a));
        self.emit(Instruction::LocalGet(b_local));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::I32Ne);
        self.emit(Instruction::If(BlockType::Result(ValType::I32)));
        self.block_depth += 1;
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::Else);
        {
          let i_tmp = self.alloc_local(ValType::I32);
          let eq_acc = self.alloc_local(ValType::I32);
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::LocalSet(i_tmp));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::LocalSet(eq_acc));

          self.emit(Instruction::Block(BlockType::Empty));
          self.emit(Instruction::Loop(BlockType::Empty));
          self.block_depth += 2;
          {
            self.emit(Instruction::LocalGet(i_tmp));
            self.emit(Instruction::LocalGet(len_a));
            self.emit(Instruction::I32GeU);
            self.emit(Instruction::BrIf(1));

            let ea = self.alloc_local(elem_val_ty);
            self.emit(Instruction::LocalGet(a_local));
            self.emit(Instruction::LocalGet(i_tmp));
            self.emit(Instruction::I32Const(3));
            self.emit(Instruction::I32Shl);
            self.emit(Instruction::I32Add);
            self.emit_load_slot(16, elem_val_ty);
            self.emit(Instruction::LocalSet(ea));

            self.emit_set_find_index_with_depth(b_local, ea, elem_ty.as_ref(), depth + 1)?;
            self.emit(Instruction::I32Const(0));
            self.emit(Instruction::I32LtS);
            self.emit(Instruction::If(BlockType::Empty));
            self.block_depth += 1;
            self.emit(Instruction::I32Const(0));
            self.emit(Instruction::LocalSet(eq_acc));
            self.emit(Instruction::Br(2));
            self.emit(Instruction::End);
            self.block_depth -= 1;

            self.emit(Instruction::LocalGet(i_tmp));
            self.emit(Instruction::I32Const(1));
            self.emit(Instruction::I32Add);
            self.emit(Instruction::LocalSet(i_tmp));
            self.emit(Instruction::Br(0));
          }
          self.emit(Instruction::End);
          self.emit(Instruction::End);
          self.block_depth -= 2;

          self.emit(Instruction::LocalGet(eq_acc));
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;
      return Ok(());
    }

    if let Some((key_ty, val_ty)) = extract_map_kv_types(ty) {
      let key_val_ty = wasm_val_type(key_ty.as_ref());
      let val_val_ty = wasm_val_type(val_ty.as_ref());
      self.emit(Instruction::LocalGet(a_local));
      self.emit(Instruction::LocalGet(b_local));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::If(BlockType::Result(ValType::I32)));
      self.block_depth += 1;
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::Else);
      {
        let len_a = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(a_local));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::LocalTee(len_a));
        self.emit(Instruction::LocalGet(b_local));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::I32Ne);
        self.emit(Instruction::If(BlockType::Result(ValType::I32)));
        self.block_depth += 1;
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::Else);
        {
          let i_tmp = self.alloc_local(ValType::I32);
          let eq_acc = self.alloc_local(ValType::I32);
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::LocalSet(i_tmp));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::LocalSet(eq_acc));

          self.emit(Instruction::Block(BlockType::Empty));
          self.emit(Instruction::Loop(BlockType::Empty));
          self.block_depth += 2;
          {
            self.emit(Instruction::LocalGet(i_tmp));
            self.emit(Instruction::LocalGet(len_a));
            self.emit(Instruction::I32GeU);
            self.emit(Instruction::BrIf(1));

            let entry_a = self.alloc_local(ValType::I32);
            self.emit(Instruction::LocalGet(a_local));
            self.emit(Instruction::LocalGet(i_tmp));
            self.emit(Instruction::I32Const(4));
            self.emit(Instruction::I32Shl);
            self.emit(Instruction::I32Add);
            self.emit(Instruction::LocalSet(entry_a));

            let ka = self.alloc_local(key_val_ty);
            self.emit(Instruction::LocalGet(entry_a));
            self.emit_load_slot(16, key_val_ty);
            self.emit(Instruction::LocalSet(ka));

            let va = self.alloc_local(val_val_ty);
            self.emit(Instruction::LocalGet(entry_a));
            self.emit_load_slot(24, val_val_ty);
            self.emit(Instruction::LocalSet(va));

            let idx_b = self.alloc_local(ValType::I32);
            self.emit_map_find_index_with_depth(b_local, ka, key_ty.as_ref(), depth + 1)?;
            self.emit(Instruction::LocalTee(idx_b));
            self.emit(Instruction::I32Const(0));
            self.emit(Instruction::I32LtS);
            self.emit(Instruction::If(BlockType::Empty));
            self.block_depth += 1;
            self.emit(Instruction::I32Const(0));
            self.emit(Instruction::LocalSet(eq_acc));
            self.emit(Instruction::Br(2));
            self.emit(Instruction::End);
            self.block_depth -= 1;

            let vb = self.alloc_local(val_val_ty);
            self.emit(Instruction::LocalGet(b_local));
            self.emit(Instruction::LocalGet(idx_b));
            self.emit(Instruction::I32Const(4));
            self.emit(Instruction::I32Shl);
            self.emit(Instruction::I32Add);
            self.emit_load_slot(24, val_val_ty);
            self.emit(Instruction::LocalSet(vb));

            self.emit_borrowed_equals(val_ty.as_ref(), va, vb, depth + 1)?;
            self.emit(Instruction::I32Eqz);
            self.emit(Instruction::If(BlockType::Empty));
            self.block_depth += 1;
            self.emit(Instruction::I32Const(0));
            self.emit(Instruction::LocalSet(eq_acc));
            self.emit(Instruction::Br(2));
            self.emit(Instruction::End);
            self.block_depth -= 1;

            self.emit(Instruction::LocalGet(i_tmp));
            self.emit(Instruction::I32Const(1));
            self.emit(Instruction::I32Add);
            self.emit(Instruction::LocalSet(i_tmp));
            self.emit(Instruction::Br(0));
          }
          self.emit(Instruction::End);
          self.emit(Instruction::End);
          self.block_depth -= 2;

          self.emit(Instruction::LocalGet(eq_acc));
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;
      return Ok(());
    }

    if crate::perceus_codecs::try_emit_codec_nominal_borrowed_equals(self, ty, a_local, b_local)? {
      return Ok(());
    }

    if self.registry.resolve_struct_template(None, ty).is_some()
      || self.registry.resolve_enum_template(None, ty).is_some()
      || is_anonymous_enum_type_or_def(None, ty)
      || matches!(
        ty,
        CalcitTypeAnnotation::Union(_)
          | CalcitTypeAnnotation::TraitDef(_)
          | CalcitTypeAnnotation::ImplDef(_)
          | CalcitTypeAnnotation::OpenFamily(_)
      )
    {
      self.emit(Instruction::LocalGet(a_local));
      self.emit(Instruction::LocalGet(b_local));
      self.emit(Instruction::Call(FN_DISPATCH_EQ_BORROW));
      return Ok(());
    }

    if matches!(ty, CalcitTypeAnnotation::Any) {
      self.emit(Instruction::LocalGet(a_local));
      self.emit(Instruction::LocalGet(b_local));
      self.emit(Instruction::Call(FN_ANY_EQ_BORROW));
      return Ok(());
    }

    if let CalcitTypeAnnotation::DynTrait(trait_def) = ty {
      let trait_key = self.registry.trait_canonical_key(trait_def);
      self.emit(Instruction::LocalGet(a_local));
      self.emit(Instruction::LocalGet(b_local));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::If(BlockType::Result(ValType::I32)));
      self.block_depth += 1;
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::Else);
      {
        let vt_a = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(a_local));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::LocalTee(vt_a));
        self.emit(Instruction::LocalGet(b_local));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::I32Ne);
        self.emit(Instruction::If(BlockType::Result(ValType::I32)));
        self.block_depth += 1;
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::Else);
        {
          let mut open_ifs = 0usize;
          if let Some(info) = self.registry.dyn_traits.get(&trait_key) {
            for (vtable_id, vt_entry) in info.vtables.iter().enumerate() {
              self.emit(Instruction::LocalGet(vt_a));
              self.emit(Instruction::I32Const(vtable_id as i32));
              self.emit(Instruction::I32Eq);
              self.emit(Instruction::If(BlockType::Result(ValType::I32)));
              self.block_depth += 1;
              open_ifs += 1;
              let v_ty = wasm_val_type(vt_entry.concrete_ty.as_ref());
              let pa = self.alloc_local(v_ty);
              self.emit(Instruction::LocalGet(a_local));
              self.emit_load_slot(16, v_ty);
              self.emit(Instruction::LocalSet(pa));
              let pb = self.alloc_local(v_ty);
              self.emit(Instruction::LocalGet(b_local));
              self.emit_load_slot(16, v_ty);
              self.emit(Instruction::LocalSet(pb));
              self.emit_borrowed_equals(vt_entry.concrete_ty.as_ref(), pa, pb, depth + 1)?;
              self.emit(Instruction::Else);
            }
          }
          self.emit(Instruction::I32Const(0));
          for _ in 0..open_ifs {
            self.emit(Instruction::End);
            self.block_depth -= 1;
          }
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;
      return Ok(());
    }

    if matches!(
      ty,
      CalcitTypeAnnotation::Fn(_) | CalcitTypeAnnotation::Ref(_, _) | CalcitTypeAnnotation::BufList(_)
    ) {
      self.emit(Instruction::LocalGet(a_local));
      self.emit(Instruction::LocalGet(b_local));
      self.emit(Instruction::I32Eq);
      return Ok(());
    }

    if let CalcitTypeAnnotation::Nullable(inner) = ty {
      let opt_ty = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![inner.clone()]));
      return self.emit_borrowed_equals(&opt_ty, a_local, b_local, depth + 1);
    }
    if matches!(ty, CalcitTypeAnnotation::TypeVar(_) | CalcitTypeAnnotation::Dynamic)
      || ty.resolve_to_union().is_some()
      || matches!(ty, CalcitTypeAnnotation::TypeRef(name, _) if name.as_ref() == "calcit.core/CirruNode" || name.as_ref() == "CirruNode")
    {
      self.emit(Instruction::LocalGet(a_local));
      self.emit(Instruction::LocalGet(b_local));
      self.emit(Instruction::Call(FN_DISPATCH_EQ_BORROW));
      return Ok(());
    }

    Err(PerceusCodegenError::new(
      self.owner,
      format!("structural `&=` on type `{ty:?}` is not yet supported in the Perceus RC prototype backend"),
    ))
  }

  pub(in crate::perceus_codegen) fn emit_hash_f64_local(&mut self, val_local: u32) {
    // Normalize -0.0 to +0.0 and canonicalize all NaN bit patterns so hash matches `emit_f64_eq_locals`.
    let bits = self.alloc_local(ValType::I64);
    self.emit(Instruction::I64Const(0x7ff8_0000_0000_0000u64 as i64));
    self.emit(Instruction::LocalGet(val_local));
    self.emit(Instruction::F64Const(Ieee64::from(0.0)));
    self.emit(Instruction::F64Add);
    self.emit(Instruction::I64ReinterpretF64);
    self.emit(Instruction::LocalGet(val_local));
    self.emit(Instruction::LocalGet(val_local));
    self.emit(Instruction::F64Ne);
    self.emit(Instruction::Select);
    self.emit(Instruction::LocalTee(bits));
    self.emit(Instruction::I32WrapI64);
    self.emit(Instruction::LocalGet(bits));
    self.emit(Instruction::I64Const(32));
    self.emit(Instruction::I64ShrU);
    self.emit(Instruction::I32WrapI64);
    self.emit(Instruction::I32Const(0x9E37_79B9u32 as i32));
    self.emit(Instruction::I32Mul);
    self.emit(Instruction::I32Xor);
    let h = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(h));
    self.emit(Instruction::LocalGet(h));
    self.emit(Instruction::I32Const(16));
    self.emit(Instruction::I32ShrU);
    self.emit(Instruction::I32Xor);
    self.emit(Instruction::I32Const(0x85EB_CA6Bu32 as i32));
    self.emit(Instruction::I32Mul);
    self.emit(Instruction::LocalTee(h));
    self.emit(Instruction::LocalGet(h));
    self.emit(Instruction::I32Const(13));
    self.emit(Instruction::I32ShrU);
    self.emit(Instruction::I32Xor);
  }

  pub(in crate::perceus_codegen) fn emit_borrowed_hash(
    &mut self,
    ty: &CalcitTypeAnnotation,
    val_local: u32,
    depth: usize,
  ) -> Result<(), PerceusCodegenError> {
    if depth > 16 {
      self.emit(Instruction::I32Const(0));
      return Ok(());
    }
    if let Some(expanded) = unwrap_schema_alias(ty) {
      return self.emit_borrowed_hash(expanded.as_ref(), val_local, depth + 1);
    }
    if classify_ownership(ty).is_scalar() {
      match wasm_val_type(ty) {
        ValType::F64 => self.emit_hash_f64_local(val_local),
        ValType::I32 => {
          let seed = match ty {
            CalcitTypeAnnotation::Bool => 0x1111_1111,
            CalcitTypeAnnotation::Tag => 0x2222_2222,
            CalcitTypeAnnotation::Nil => 0x3333_3333,
            CalcitTypeAnnotation::Unit => 0x4444_4444,
            _ => 0x5555_5555,
          };
          self.emit(Instruction::LocalGet(val_local));
          self.emit(Instruction::I32Const(0x9E37_79B9u32 as i32));
          self.emit(Instruction::I32Mul);
          self.emit(Instruction::I32Const(seed));
          self.emit(Instruction::I32Xor);
        }
        _ => unreachable!(),
      }
      return Ok(());
    }
    if let Some(elem_ty) = extract_list_elem_type(ty) {
      let elem_val_ty = wasm_val_type(elem_ty.as_ref());
      let len = self.alloc_local(ValType::I32);
      let idx = self.alloc_local(ValType::I32);
      let acc = self.alloc_local(ValType::I32);
      let elem = self.alloc_local(elem_val_ty);
      self.emit(Instruction::LocalGet(val_local));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalTee(len));
      self.emit(Instruction::I32Const(0x61C8_8647));
      self.emit(Instruction::I32Xor);
      self.emit(Instruction::LocalSet(acc));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(idx));
      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(idx));
        self.emit(Instruction::LocalGet(len));
        self.emit(Instruction::I32GeU);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::LocalGet(val_local));
        self.emit(Instruction::LocalGet(idx));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit_load_slot(16, elem_val_ty);
        self.emit(Instruction::LocalSet(elem));

        self.emit_borrowed_hash(elem_ty.as_ref(), elem, depth + 1)?;
        self.emit(Instruction::LocalGet(acc));
        self.emit(Instruction::I32Const(31));
        self.emit(Instruction::I32Mul);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(acc));

        self.emit(Instruction::LocalGet(idx));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(idx));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;
      self.emit(Instruction::LocalGet(acc));
      return Ok(());
    }
    if let Some(elem_ty) = extract_set_elem_type(ty) {
      // Order-independent commutative sum over mixed element hashes.
      let elem_val_ty = wasm_val_type(elem_ty.as_ref());
      let len = self.alloc_local(ValType::I32);
      let idx = self.alloc_local(ValType::I32);
      let acc = self.alloc_local(ValType::I32);
      let elem = self.alloc_local(elem_val_ty);
      let eh = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(val_local));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalTee(len));
      self.emit(Instruction::I32Const(0x745E_1001));
      self.emit(Instruction::I32Mul);
      self.emit(Instruction::LocalSet(acc));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(idx));
      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(idx));
        self.emit(Instruction::LocalGet(len));
        self.emit(Instruction::I32GeU);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::LocalGet(val_local));
        self.emit(Instruction::LocalGet(idx));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit_load_slot(16, elem_val_ty);
        self.emit(Instruction::LocalSet(elem));

        self.emit_borrowed_hash(elem_ty.as_ref(), elem, depth + 1)?;
        self.emit(Instruction::I32Const(0x85EB_CA6Bu32 as i32));
        self.emit(Instruction::I32Mul);
        self.emit(Instruction::LocalTee(eh));
        self.emit(Instruction::LocalGet(eh));
        self.emit(Instruction::I32Const(15));
        self.emit(Instruction::I32ShrU);
        self.emit(Instruction::I32Xor);
        self.emit(Instruction::LocalGet(acc));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(acc));

        self.emit(Instruction::LocalGet(idx));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(idx));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;
      self.emit(Instruction::LocalGet(acc));
      return Ok(());
    }
    if let Some((key_ty, val_ty)) = extract_map_kv_types(ty) {
      // Order-independent commutative sum over mixed `(key_hash, val_hash)` pairs.
      let key_val_ty = wasm_val_type(key_ty.as_ref());
      let val_val_ty = wasm_val_type(val_ty.as_ref());
      let len = self.alloc_local(ValType::I32);
      let idx = self.alloc_local(ValType::I32);
      let acc = self.alloc_local(ValType::I32);
      let entry = self.alloc_local(ValType::I32);
      let kv_k = self.alloc_local(key_val_ty);
      let kv_v = self.alloc_local(val_val_ty);
      let kh = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(val_local));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalTee(len));
      self.emit(Instruction::I32Const(0x5A82_7999));
      self.emit(Instruction::I32Mul);
      self.emit(Instruction::LocalSet(acc));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(idx));
      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(idx));
        self.emit(Instruction::LocalGet(len));
        self.emit(Instruction::I32GeU);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::LocalGet(val_local));
        self.emit(Instruction::LocalGet(idx));
        self.emit(Instruction::I32Const(4));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(entry));

        self.emit(Instruction::LocalGet(entry));
        self.emit_load_slot(16, key_val_ty);
        self.emit(Instruction::LocalSet(kv_k));

        self.emit(Instruction::LocalGet(entry));
        self.emit_load_slot(24, val_val_ty);
        self.emit(Instruction::LocalSet(kv_v));

        self.emit_borrowed_hash(key_ty.as_ref(), kv_k, depth + 1)?;
        self.emit(Instruction::I32Const(0x9E37_79B9u32 as i32));
        self.emit(Instruction::I32Mul);
        self.emit(Instruction::LocalSet(kh));

        self.emit_borrowed_hash(val_ty.as_ref(), kv_v, depth + 1)?;
        self.emit(Instruction::LocalGet(kh));
        self.emit(Instruction::I32Xor);
        self.emit(Instruction::I32Const(0xC2B2_AE35u32 as i32));
        self.emit(Instruction::I32Mul);
        self.emit(Instruction::LocalTee(kh));
        self.emit(Instruction::LocalGet(kh));
        self.emit(Instruction::I32Const(16));
        self.emit(Instruction::I32ShrU);
        self.emit(Instruction::I32Xor);
        self.emit(Instruction::LocalGet(acc));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(acc));

        self.emit(Instruction::LocalGet(idx));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(idx));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;
      self.emit(Instruction::LocalGet(acc));
      return Ok(());
    }
    self.emit(Instruction::LocalGet(val_local));
    self.emit(Instruction::Call(FN_DISPATCH_HASH_BORROW));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_equals_proc(&mut self, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
    if args.len() < 2 {
      return Err(PerceusCodegenError::new(
        self.owner,
        format!("`&=` expects at least 2 arguments, got {}", args.len()),
      ));
    }
    if args.len() > 2 {
      // Evaluate every operand once, pairwise-compare `args[0]` against `args[1..]`, then drop all.
      let mut evaluated: Vec<(u32, Arc<CalcitTypeAnnotation>, ValType, RcOwnershipClass)> = Vec::with_capacity(args.len());
      for arg in args {
        let eff = self.effective_type(arg);
        let vt = wasm_val_type(eff.as_ref());
        let own = classify_ownership(eff.as_ref());
        self.emit_expr(arg)?;
        let loc = self.alloc_set(vt);
        evaluated.push((loc, eff, vt, own));
      }
      let eq_acc = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::LocalSet(eq_acc));
      let (loc_0, eff_0, vt_0, own_0) = &evaluated[0];
      for (loc_i, eff_i, vt_i, own_i) in &evaluated[1..] {
        self.emit(Instruction::LocalGet(eq_acc));
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        if *vt_0 != *vt_i || own_0.is_scalar() != own_i.is_scalar() {
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::LocalSet(eq_acc));
        } else if own_0.is_scalar() && own_i.is_scalar() {
          match *vt_0 {
            ValType::F64 => self.emit_f64_eq_locals(*loc_0, *loc_i),
            ValType::I32 => {
              self.emit(Instruction::LocalGet(*loc_0));
              self.emit(Instruction::LocalGet(*loc_i));
              self.emit(Instruction::I32Eq);
            }
            _ => unreachable!(),
          }
          self.emit(Instruction::LocalSet(eq_acc));
        } else {
          if matches!(eff_0.as_ref(), CalcitTypeAnnotation::Dynamic)
            || matches!(eff_i.as_ref(), CalcitTypeAnnotation::Dynamic)
            || crate::perceus_codecs::is_nominal_named(eff_0.as_ref(), "EdnValue")
              != crate::perceus_codecs::is_nominal_named(eff_i.as_ref(), "EdnValue")
          {
            self.emit(Instruction::LocalGet(*loc_0));
            self.emit(Instruction::LocalGet(*loc_i));
            self.emit(Instruction::Call(FN_DISPATCH_EQ_BORROW));
          } else {
            let merged_ty = merge_type_evidence(eff_0, eff_i);
            self.emit_borrowed_equals(merged_ty.as_ref(), *loc_0, *loc_i, 0)?;
          }
          self.emit(Instruction::LocalSet(eq_acc));
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }
      for (loc, _, vt, own) in evaluated {
        if own.is_heap_managed() && vt == ValType::I32 {
          self.emit_drop_ptr(loc);
        }
      }
      self.emit(Instruction::LocalGet(eq_acc));
      return Ok(());
    }
    let eff_a = self.effective_type(&args[0]);
    let eff_b = self.effective_type(&args[1]);
    let lhs_ty = wasm_val_type(eff_a.as_ref());
    let rhs_ty = wasm_val_type(eff_b.as_ref());
    let a_own = classify_ownership(eff_a.as_ref());
    let b_own = classify_ownership(eff_b.as_ref());

    let a_is_any = matches!(eff_a.as_ref(), CalcitTypeAnnotation::Any);
    let b_is_any = matches!(eff_b.as_ref(), CalcitTypeAnnotation::Any);
    if a_is_any != b_is_any {
      self.emit_expr(&args[0])?;
      let a_loc = self.alloc_set(lhs_ty);
      self.emit_expr(&args[1])?;
      let b_loc = self.alloc_set(rhs_ty);

      let (any_loc, any_borrowed, concrete_loc, concrete_borrowed, concrete_ty, concrete_vt, concrete_own) = if a_is_any {
        (a_loc, args[0].borrowed, b_loc, args[1].borrowed, eff_b.as_ref(), rhs_ty, b_own)
      } else {
        (b_loc, args[1].borrowed, a_loc, args[0].borrowed, eff_a.as_ref(), lhs_ty, a_own)
      };

      let eq_res = self.alloc_local(ValType::I32);
      if let Some(expected_tag) = self.registry.lookup_any_type_id(concrete_ty, "") {
        self.emit(Instruction::LocalGet(any_loc));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::I32Const(expected_tag));
        self.emit(Instruction::I32Eq);
        self.emit(Instruction::If(BlockType::Result(ValType::I32)));
        self.block_depth += 1;
        let unboxed = self.alloc_local(concrete_vt);
        self.emit(Instruction::LocalGet(any_loc));
        self.emit_load_slot(16, concrete_vt);
        self.emit(Instruction::LocalSet(unboxed));
        self.emit_borrowed_equals(concrete_ty, unboxed, concrete_loc, 0)?;
        self.emit(Instruction::Else);
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::End);
        self.block_depth -= 1;
      } else {
        self.emit(Instruction::I32Const(0));
      }
      self.emit(Instruction::LocalSet(eq_res));

      if !any_borrowed {
        self.emit_drop_ptr(any_loc);
      }
      if concrete_own.is_heap_managed() && concrete_vt == ValType::I32 && !concrete_borrowed {
        self.emit_drop_ptr(concrete_loc);
      }
      self.emit(Instruction::LocalGet(eq_res));
      return Ok(());
    }

    let scalar_family = |t: &CalcitTypeAnnotation| -> Option<u8> {
      match t {
        CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_) => Some(1),
        CalcitTypeAnnotation::Bool => Some(2),
        CalcitTypeAnnotation::Tag => Some(3),
        CalcitTypeAnnotation::Nil => Some(4),
        CalcitTypeAnnotation::Unit => Some(5),
        CalcitTypeAnnotation::StructDef(_) => Some(6),
        CalcitTypeAnnotation::OpenFamily(calcit_core::OpenTypeFamily::StructDef) => Some(6),
        CalcitTypeAnnotation::EnumDef(_) => Some(7),
        CalcitTypeAnnotation::OpenFamily(calcit_core::OpenTypeFamily::EnumDef) => Some(7),
        _ => None,
      }
    };

    if lhs_ty != rhs_ty
      || a_own.is_scalar() != b_own.is_scalar()
      || (a_own.is_scalar()
        && b_own.is_scalar()
        && !matches!(eff_a.as_ref(), CalcitTypeAnnotation::Never)
        && !matches!(eff_b.as_ref(), CalcitTypeAnnotation::Never)
        && scalar_family(eff_a.as_ref()) != scalar_family(eff_b.as_ref()))
    {
      self.emit_expr(&args[0])?;
      if a_own.is_heap_managed() && lhs_ty == ValType::I32 && !args[0].borrowed {
        self.emit(Instruction::Call(FN_RC_DROP));
      } else {
        self.emit(Instruction::Drop);
      }
      self.emit_expr(&args[1])?;
      if b_own.is_heap_managed() && rhs_ty == ValType::I32 && !args[1].borrowed {
        self.emit(Instruction::Call(FN_RC_DROP));
      } else {
        self.emit(Instruction::Drop);
      }
      self.emit(Instruction::I32Const(0));
      return Ok(());
    }

    if a_own.is_scalar() && b_own.is_scalar() {
      match lhs_ty {
        ValType::F64 => {
          if let Some(kind) = self.common_native_cmp_kind(&args[..2]) {
            self.emit_native_numeric_expr(&args[0], kind)?;
            let a = self.alloc_local(kind.val_type());
            self.emit(Instruction::LocalSet(a));
            self.emit_native_numeric_expr(&args[1], kind)?;
            let b = self.alloc_local(kind.val_type());
            self.emit(Instruction::LocalSet(b));
            match kind {
              NativeNumericKind::I32S | NativeNumericKind::I32U => {
                self.emit(Instruction::LocalGet(a));
                self.emit(Instruction::LocalGet(b));
                self.emit(Instruction::I32Eq);
              }
              NativeNumericKind::I64S | NativeNumericKind::I64U => {
                self.emit(Instruction::LocalGet(a));
                self.emit(Instruction::LocalGet(b));
                self.emit(Instruction::I64Eq);
              }
              NativeNumericKind::F32 => self.emit_f32_eq_locals(a, b),
            }
          } else if self.expr_proven_safe_int_bound(&args[0]).is_some() && self.expr_proven_safe_int_bound(&args[1]).is_some() {
            self.emit_proven_safe_i64_expr(&args[0])?;
            let a = self.alloc_local(ValType::I64);
            self.emit(Instruction::LocalSet(a));
            self.emit_proven_safe_i64_expr(&args[1])?;
            let b = self.alloc_local(ValType::I64);
            self.emit(Instruction::LocalSet(b));
            self.emit(Instruction::LocalGet(a));
            self.emit(Instruction::LocalGet(b));
            self.emit(Instruction::I64Eq);
          } else if matches!(&args[0].kind, PerceusExprKind::Literal(TypedLiteral::Number(n)) if !n.is_nan())
            || matches!(&args[1].kind, PerceusExprKind::Literal(TypedLiteral::Number(n)) if !n.is_nan())
          {
            self.emit_expr(&args[0])?;
            self.emit_expr(&args[1])?;
            self.emit(Instruction::F64Eq);
          } else {
            self.emit_expr(&args[0])?;
            let a = self.alloc_set(ValType::F64);
            self.emit_expr(&args[1])?;
            let b = self.alloc_set(ValType::F64);
            self.emit_f64_eq_locals(a, b);
          }
        }
        ValType::I32 => {
          self.emit_expr(&args[0])?;
          self.emit_expr(&args[1])?;
          self.emit(Instruction::I32Eq);
        }
        _ => unreachable!(),
      }
      return Ok(());
    }

    self.emit_expr(&args[0])?;
    let a = self.alloc_set(lhs_ty);

    self.emit_expr(&args[1])?;
    let b = self.alloc_set(rhs_ty);

    if matches!(eff_a.as_ref(), CalcitTypeAnnotation::Dynamic)
      || matches!(eff_b.as_ref(), CalcitTypeAnnotation::Dynamic)
      || crate::perceus_codecs::is_nominal_named(eff_a.as_ref(), "EdnValue")
        != crate::perceus_codecs::is_nominal_named(eff_b.as_ref(), "EdnValue")
    {
      self.emit(Instruction::LocalGet(a));
      self.emit(Instruction::LocalGet(b));
      self.emit(Instruction::Call(FN_DISPATCH_EQ_BORROW));
    } else {
      let merged_ty = merge_type_evidence(&eff_a, &eff_b);
      self.emit_borrowed_equals(merged_ty.as_ref(), a, b, 0)?;
    }
    let eq_res = self.alloc_set(ValType::I32);

    if a_own.is_heap_managed() && !args[0].borrowed {
      self.emit_drop_ptr(a);
    }
    if b_own.is_heap_managed() && !args[1].borrowed {
      self.emit_drop_ptr(b);
    }
    self.emit(Instruction::LocalGet(eq_res));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_generic_compare(
    &mut self,
    a_expr: &PerceusExpr,
    b_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let eff_a = self.effective_type(a_expr);
    let eff_b = self.effective_type(b_expr);
    let rank_of = |ty: &CalcitTypeAnnotation| -> Option<u8> {
      let norm = unwrap_schema_alias(ty);
      let t = norm.as_deref().unwrap_or(ty);
      match t {
        CalcitTypeAnnotation::Nil => Some(0),
        CalcitTypeAnnotation::Unit => Some(1),
        CalcitTypeAnnotation::Bool => Some(2),
        CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_) => Some(3),
        CalcitTypeAnnotation::Tag => Some(4),
        CalcitTypeAnnotation::Symbol => Some(5),
        CalcitTypeAnnotation::String => Some(6),
        CalcitTypeAnnotation::Ref(_, _) => Some(7),
        CalcitTypeAnnotation::Enum(_, _) => Some(8),
        CalcitTypeAnnotation::Buffer => Some(9),
        CalcitTypeAnnotation::BufList(_) => Some(10),
        CalcitTypeAnnotation::List(_) => Some(11),
        CalcitTypeAnnotation::Set(_) => Some(12),
        CalcitTypeAnnotation::Map(_, _) => Some(13),
        CalcitTypeAnnotation::Struct(_, _) => Some(14),
        CalcitTypeAnnotation::Fn(_) | CalcitTypeAnnotation::DynFn => Some(15),
        _ => None,
      }
    };
    if let (Some(ra), Some(rb)) = (rank_of(eff_a.as_ref()), rank_of(eff_b.as_ref()))
      && ra != rb
    {
      for (arg, eff) in [(a_expr, &eff_a), (b_expr, &eff_b)] {
        self.emit_expr(arg)?;
        if effective_ownership(arg.ownership, eff.as_ref()).is_heap_managed() && wasm_val_type(eff.as_ref()) == ValType::I32 {
          self.emit(Instruction::Call(FN_RC_DROP));
        } else {
          self.emit(Instruction::Drop);
        }
      }
      self.emit(Instruction::F64Const(Ieee64::from(if ra < rb { -1.0 } else { 1.0 })));
      return Ok(());
    }
    if matches!(eff_a.as_ref(), CalcitTypeAnnotation::String | CalcitTypeAnnotation::Symbol) {
      return self.emit_str_compare(a_expr, b_expr);
    }
    if matches!(eff_a.as_ref(), CalcitTypeAnnotation::Tag) {
      self.emit_expr(a_expr)?;
      self.emit_expr(b_expr)?;
      self.emit_raw(Instruction::Call(self.codecs.fn_tag_compare));
      return Ok(());
    }
    if wasm_val_type(eff_a.as_ref()) == ValType::F64 {
      self.emit_expr(a_expr)?;
      let a = self.alloc_set(ValType::F64);
      self.emit_expr(b_expr)?;
      let b = self.alloc_set(ValType::F64);

      self.emit(Instruction::LocalGet(a));
      self.emit(Instruction::LocalGet(b));
      self.emit(Instruction::F64Lt);
      self.emit(Instruction::If(BlockType::Result(ValType::F64)));
      self.block_depth += 1;
      self.emit(Instruction::F64Const(Ieee64::from(-1.0)));
      self.emit(Instruction::Else);
      {
        self.emit(Instruction::LocalGet(a));
        self.emit(Instruction::LocalGet(b));
        self.emit(Instruction::F64Gt);
        self.emit(Instruction::If(BlockType::Result(ValType::F64)));
        self.block_depth += 1;
        self.emit(Instruction::F64Const(Ieee64::from(1.0)));
        self.emit(Instruction::Else);
        {
          // Order NaN last: NaN == NaN -> 0.0, NaN > non-NaN -> 1.0, non-NaN < NaN -> -1.0.
          self.emit(Instruction::LocalGet(a));
          self.emit(Instruction::LocalGet(a));
          self.emit(Instruction::F64Ne);
          self.emit(Instruction::If(BlockType::Result(ValType::F64)));
          self.block_depth += 1;
          {
            self.emit(Instruction::LocalGet(b));
            self.emit(Instruction::LocalGet(b));
            self.emit(Instruction::F64Ne);
            self.emit(Instruction::If(BlockType::Result(ValType::F64)));
            self.block_depth += 1;
            self.emit(Instruction::F64Const(Ieee64::from(0.0)));
            self.emit(Instruction::Else);
            self.emit(Instruction::F64Const(Ieee64::from(1.0)));
            self.emit(Instruction::End);
            self.block_depth -= 1;
          }
          self.emit(Instruction::Else);
          {
            self.emit(Instruction::LocalGet(b));
            self.emit(Instruction::LocalGet(b));
            self.emit(Instruction::F64Ne);
            self.emit(Instruction::If(BlockType::Result(ValType::F64)));
            self.block_depth += 1;
            self.emit(Instruction::F64Const(Ieee64::from(-1.0)));
            self.emit(Instruction::Else);
            self.emit(Instruction::F64Const(Ieee64::from(0.0)));
            self.emit(Instruction::End);
            self.block_depth -= 1;
          }
          self.emit(Instruction::End);
          self.block_depth -= 1;
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;
      return Ok(());
    }
    self.emit_expr(a_expr)?;
    let a = self.alloc_set(ValType::I32);
    self.emit_expr(b_expr)?;
    let b = self.alloc_set(ValType::I32);
    self.emit(Instruction::LocalGet(a));
    self.emit(Instruction::LocalGet(b));
    self.emit(Instruction::I32LtS);
    self.emit(Instruction::If(BlockType::Result(ValType::F64)));
    self.block_depth += 1;
    self.emit(Instruction::F64Const(Ieee64::from(-1.0)));
    self.emit(Instruction::Else);
    self.emit(Instruction::F64Const(Ieee64::from(1.0)));
    self.emit(Instruction::F64Const(Ieee64::from(0.0)));
    self.emit(Instruction::LocalGet(a));
    self.emit(Instruction::LocalGet(b));
    self.emit(Instruction::I32GtS);
    self.emit(Instruction::Select);
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_hash_proc(&mut self, arg: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    let eff = self.effective_type(arg);
    let v_ty = wasm_val_type(eff.as_ref());
    let is_heap = effective_ownership(arg.ownership, eff.as_ref()).is_heap_managed() && v_ty == ValType::I32;
    self.emit_expr(arg)?;
    let tmp = self.alloc_set(v_ty);
    self.emit_borrowed_hash(eff.as_ref(), tmp, 0)?;
    let h_tmp = self.alloc_set(ValType::I32);
    if is_heap {
      self.emit_drop_ptr(tmp);
    }
    self.emit(Instruction::LocalGet(h_tmp));
    self.emit(Instruction::F64ConvertI32U);
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_type_of(&mut self, arg: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    let eff = self.effective_type(arg);
    let tag_name = match eff.as_ref() {
      CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_) => "number",
      CalcitTypeAnnotation::Bool => "bool",
      CalcitTypeAnnotation::String => "string",
      CalcitTypeAnnotation::Tag => "tag",
      CalcitTypeAnnotation::Symbol => "symbol",
      CalcitTypeAnnotation::Nil => "nil",
      CalcitTypeAnnotation::Unit => "unit",
      CalcitTypeAnnotation::Buffer => "buffer",
      CalcitTypeAnnotation::BufList(_) => "buf-list",
      CalcitTypeAnnotation::CirruQuote => "cirru-quote",
      CalcitTypeAnnotation::Ref(_, _) => "ref",
      CalcitTypeAnnotation::Fn(_) | CalcitTypeAnnotation::DynFn => "fn",
      CalcitTypeAnnotation::Any => "any-box",
      CalcitTypeAnnotation::DynTrait(_) => "dyn-trait",
      other => {
        if extract_list_elem_type(other).is_some() {
          "list"
        } else if extract_set_elem_type(other).is_some() {
          "set"
        } else if extract_map_kv_types(other).is_some() {
          "map"
        } else if matches!(other, CalcitTypeAnnotation::Tuple(_)) {
          "list"
        } else if self.registry.resolve_struct_template(None, other).is_some() {
          "struct"
        } else if self.registry.resolve_enum_template(None, other).is_some() || is_anonymous_enum_type_or_def(None, other) {
          "enum"
        } else {
          "nil"
        }
      }
    };
    self.emit_expr(arg)?;
    if effective_ownership(arg.ownership, eff.as_ref()).is_heap_managed() && wasm_val_type(eff.as_ref()) == ValType::I32 {
      self.emit(Instruction::Call(FN_RC_DROP));
    } else {
      self.emit(Instruction::Drop);
    }
    let id = self.registry.tag_ids.get(tag_name).copied().unwrap_or(0);
    self.emit(Instruction::I32Const(id));
    Ok(())
  }
}
