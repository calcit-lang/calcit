//! Structural and boxed equality runtime dispatch builders.

use super::*;

/// Rejects boxing `defunion` values whose reachable members include >= 2 unboxed
/// scalar kinds (`Bool`, `Number`, `Tag`) that collide in WASM's scalar ABI.
/// Uses `checked_members()` so nested unions resolve relative to each union's
/// declaring namespace regardless of the call-site annotation namespace.
pub(in crate::perceus_codegen) fn reject_colliding_scalar_union_box(
  owner: &str,
  val_ty: &CalcitTypeAnnotation,
  precomputed_key: &str,
) -> Result<(), PerceusCodegenError> {
  use calcit_core::calcit::UnionMemberKind;

  let (union_name, union_def) = if let Some(union_name) = precomputed_key.strip_prefix("union:") {
    let union_ty = CalcitTypeAnnotation::TypeRef(Arc::from(union_name), Arc::new(vec![]));
    match union_ty.resolve_to_union() {
      Some(def) => (union_name.to_owned(), def),
      None => return Ok(()),
    }
  } else if let Some(def) = val_ty.resolve_to_union() {
    (def.name.to_string(), def)
  } else {
    return Ok(());
  };

  let members = union_def
    .checked_members()
    .map_err(|err| PerceusCodegenError::new(owner, format!("E_WASM_TARGET: {err}")))?;
  let mut kinds = std::collections::BTreeSet::new();
  for member in members {
    match member.kind {
      UnionMemberKind::Bool => {
        kinds.insert("bool");
      }
      UnionMemberKind::Number => {
        kinds.insert("number");
      }
      UnionMemberKind::Tag => {
        kinds.insert("tag");
      }
      _ => {}
    }
  }
  if kinds.len() >= 2 {
    let list: Vec<&str> = kinds.into_iter().collect();
    return Err(PerceusCodegenError::new(
      owner,
      format!(
        "E_WASM_TARGET: any:box on union `{union_name}` cannot distinguish unboxed scalar members ({}) in the current WASM scalar ABI; narrow with `match` before boxing",
        list.join(", ")
      ),
    ));
  }
  Ok(())
}

/// `$any_eq_borrow(a_ptr: i32, b_ptr: i32) -> i32`:
/// Non-consuming structural equality helper for `DESC_ANY` existential boxes.
/// Emitted once as a standalone WASM function so recursive containers holding `Any`
/// (`List<Any>`, nominal structs/enums with `Any` fields) invoke `Call(FN_ANY_EQ_BORROW)`
/// instead of infinitely re-expanding inline `Any` type-tag branches.
pub(in crate::perceus_codegen) fn build_rt_any_eq_borrow(
  env: &CompileEnv<'_>,
  type_sec: &mut TypeSection,
  sig_cache: &mut HashMap<(Vec<ValType>, Vec<ValType>), u32>,
) -> Result<Function, PerceusCodegenError> {
  let any_ty = Arc::new(CalcitTypeAnnotation::Any);
  let dummy_fn = PerceusFn {
    params: vec![
      PerceusParam {
        sym: Arc::from("a"),
        idx: 0,
        ty: any_ty.clone(),
        ownership: RcOwnershipClass::HeapManaged,
        param_ownership: calcit_core::perceus_rc::ParamOwnership::Owned,
      },
      PerceusParam {
        sym: Arc::from("b"),
        idx: 1,
        ty: any_ty,
        ownership: RcOwnershipClass::HeapManaged,
        param_ownership: calcit_core::perceus_rc::ParamOwnership::Owned,
      },
    ],
    rest_param: None,
    return_ty: Arc::new(CalcitTypeAnnotation::Bool),
    body: Vec::new(),
    export_kind: TypedExportKind::Normal,
    stats: Default::default(),
  };
  let mut cg = FnCodegen::new("$any_eq_borrow", &dummy_fn, false, env, type_sec, sig_cache);
  let a_local = 0u32;
  let b_local = 1u32;

  cg.emit(Instruction::LocalGet(a_local));
  cg.emit(Instruction::LocalGet(b_local));
  cg.emit(Instruction::I32Eq);
  cg.emit(Instruction::If(BlockType::Result(ValType::I32)));
  cg.block_depth += 1;
  cg.emit(Instruction::I32Const(1));
  cg.emit(Instruction::Else);
  {
    let tag_a = cg.alloc_local(ValType::I32);
    cg.emit(Instruction::LocalGet(a_local));
    cg.emit(Instruction::I32Load(mem_i32(8)));
    cg.emit(Instruction::LocalTee(tag_a));
    cg.emit(Instruction::LocalGet(b_local));
    cg.emit(Instruction::I32Load(mem_i32(8)));
    cg.emit(Instruction::I32Ne);
    cg.emit(Instruction::If(BlockType::Result(ValType::I32)));
    cg.block_depth += 1;
    cg.emit(Instruction::I32Const(0));
    cg.emit(Instruction::Else);
    {
      let mut open_ifs = 0usize;
      for (&tag_id, concrete_ty) in &env.registry.boxed_any_types {
        cg.emit(Instruction::LocalGet(tag_a));
        cg.emit(Instruction::I32Const(tag_id));
        cg.emit(Instruction::I32Eq);
        cg.emit(Instruction::If(BlockType::Result(ValType::I32)));
        cg.block_depth += 1;
        open_ifs += 1;
        let v_ty = wasm_val_type(concrete_ty.as_ref());
        let pa = cg.alloc_local(v_ty);
        cg.emit(Instruction::LocalGet(a_local));
        cg.emit_load_slot(16, v_ty);
        cg.emit(Instruction::LocalSet(pa));
        let pb = cg.alloc_local(v_ty);
        cg.emit(Instruction::LocalGet(b_local));
        cg.emit_load_slot(16, v_ty);
        cg.emit(Instruction::LocalSet(pb));
        cg.emit_borrowed_equals(concrete_ty.as_ref(), pa, pb, 0)?;
        cg.emit(Instruction::Else);
      }
      cg.emit(Instruction::I32Const(0));
      for _ in 0..open_ifs {
        cg.emit(Instruction::End);
        cg.block_depth -= 1;
      }
    }
    cg.emit(Instruction::End);
    cg.block_depth -= 1;
  }
  cg.emit(Instruction::End);
  cg.block_depth -= 1;
  Ok(cg.finish())
}

/// `$dispatch_eq_borrow(a_ptr: i32, b_ptr: i32) -> i32`:
/// Descriptor-dispatched borrowed structural equality across nominal `Struct`s,
/// nominal `Enum`s (including recursive ADTs such as `NicheLink`), `DESC_ANON_ENUM`,
/// `DESC_STRING`/`DESC_BUFFER`, and `DESC_ANY`.
pub(in crate::perceus_codegen) fn build_rt_dispatch_eq_borrow(
  env: &CompileEnv<'_>,
  type_sec: &mut TypeSection,
  sig_cache: &mut HashMap<(Vec<ValType>, Vec<ValType>), u32>,
) -> Result<Function, PerceusCodegenError> {
  let any_ty = Arc::new(CalcitTypeAnnotation::Any);
  let dummy_fn = PerceusFn {
    params: vec![
      PerceusParam {
        sym: Arc::from("a"),
        idx: 0,
        ty: any_ty.clone(),
        ownership: RcOwnershipClass::HeapManaged,
        param_ownership: calcit_core::perceus_rc::ParamOwnership::Owned,
      },
      PerceusParam {
        sym: Arc::from("b"),
        idx: 1,
        ty: any_ty,
        ownership: RcOwnershipClass::HeapManaged,
        param_ownership: calcit_core::perceus_rc::ParamOwnership::Owned,
      },
    ],
    rest_param: None,
    return_ty: Arc::new(CalcitTypeAnnotation::Bool),
    body: Vec::new(),
    export_kind: TypedExportKind::Normal,
    stats: Default::default(),
  };
  let mut cg = FnCodegen::new("$dispatch_eq_borrow", &dummy_fn, false, env, type_sec, sig_cache);
  let a_local = 0u32;
  let b_local = 1u32;

  cg.emit(Instruction::LocalGet(a_local));
  cg.emit(Instruction::LocalGet(b_local));
  cg.emit(Instruction::I32Eq);
  cg.emit(Instruction::If(BlockType::Empty));
  cg.block_depth += 1;
  cg.emit(Instruction::I32Const(1));
  cg.emit(Instruction::Return);
  cg.emit(Instruction::End);
  cg.block_depth -= 1;

  cg.emit(Instruction::LocalGet(a_local));
  cg.emit(Instruction::I32Eqz);
  cg.emit(Instruction::LocalGet(b_local));
  cg.emit(Instruction::I32Eqz);
  cg.emit(Instruction::I32Or);
  cg.emit(Instruction::If(BlockType::Empty));
  cg.block_depth += 1;
  cg.emit(Instruction::I32Const(0));
  cg.emit(Instruction::Return);
  cg.emit(Instruction::End);
  cg.block_depth -= 1;

  let desc_a = cg.alloc_local(ValType::I32);
  let desc_b = cg.alloc_local(ValType::I32);
  cg.emit(Instruction::LocalGet(a_local));
  cg.emit(Instruction::I32Load(mem_i32(4)));
  cg.emit(Instruction::I32Const(0xFFFF));
  cg.emit(Instruction::I32And);
  cg.emit(Instruction::LocalTee(desc_a));
  cg.emit(Instruction::LocalGet(b_local));
  cg.emit(Instruction::I32Load(mem_i32(4)));
  cg.emit(Instruction::I32Const(0xFFFF));
  cg.emit(Instruction::I32And);
  cg.emit(Instruction::LocalTee(desc_b));
  cg.emit(Instruction::I32Ne);
  cg.emit(Instruction::If(BlockType::Empty));
  cg.block_depth += 1;
  {
    // Empty Lists, Sets, and Maps with different element/key/value ownership descriptors
    // (e.g. `([])` as DESC_LIST_SCALAR vs `List<String>` as DESC_LIST_HEAP, or `(&{})` as
    // DESC_MAP_SS vs `Map<Number, String>` as DESC_MAP_SH) are structurally equal when
    // both have length 0.
    for (lo, hi) in [
      (DESC_LIST_SCALAR, DESC_LIST_HEAP),
      (DESC_SET_SCALAR, DESC_SET_HEAP),
      (DESC_MAP_SS, DESC_MAP_HH),
    ] {
      cg.emit(Instruction::LocalGet(desc_a));
      cg.emit(Instruction::I32Const(lo));
      cg.emit(Instruction::I32GeU);
      cg.emit(Instruction::LocalGet(desc_a));
      cg.emit(Instruction::I32Const(hi));
      cg.emit(Instruction::I32LeU);
      cg.emit(Instruction::I32And);
      cg.emit(Instruction::LocalGet(desc_b));
      cg.emit(Instruction::I32Const(lo));
      cg.emit(Instruction::I32GeU);
      cg.emit(Instruction::LocalGet(desc_b));
      cg.emit(Instruction::I32Const(hi));
      cg.emit(Instruction::I32LeU);
      cg.emit(Instruction::I32And);
      cg.emit(Instruction::I32And);
      cg.emit(Instruction::If(BlockType::Empty));
      cg.block_depth += 1;
      cg.emit(Instruction::LocalGet(a_local));
      cg.emit(Instruction::I32Load(mem_i32(8)));
      cg.emit(Instruction::I32Eqz);
      cg.emit(Instruction::LocalGet(b_local));
      cg.emit(Instruction::I32Load(mem_i32(8)));
      cg.emit(Instruction::I32Eqz);
      cg.emit(Instruction::I32And);
      cg.emit(Instruction::Return);
      cg.emit(Instruction::End);
      cg.block_depth -= 1;
    }

    // Heterogeneous heap-only Tuple structs (`calcit.core/Tuple`) share the same
    // memory layout as `DESC_LIST_HEAP` (`offset 8 = len`, `offset 16 + i*8 = heap ptr`).
    // Compare them element-by-element via `FN_DISPATCH_EQ_BORROW` so literals such as
    // `([] |a ([] |b |c) ([]))` compare equal to `List<CirruNode>` from `parse-cirru-list`.
    let heap_tuple_descs: Vec<i32> = env
      .registry
      .structs
      .iter()
      .filter(|s| {
        s.base_key == "calcit.core/Tuple" && s.fields.iter().all(|f| f.val_type == ValType::I32 && f.ownership.is_heap_managed())
      })
      .map(|s| s.desc_id)
      .collect();
    if !heap_tuple_descs.is_empty() {
      let emit_is_heap_seq = |cg: &mut FnCodegen<'_>, desc_local: u32| {
        cg.emit(Instruction::LocalGet(desc_local));
        cg.emit(Instruction::I32Const(DESC_LIST_HEAP));
        cg.emit(Instruction::I32Eq);
        for &td in &heap_tuple_descs {
          cg.emit(Instruction::LocalGet(desc_local));
          cg.emit(Instruction::I32Const(td));
          cg.emit(Instruction::I32Eq);
          cg.emit(Instruction::I32Or);
        }
      };
      emit_is_heap_seq(&mut cg, desc_a);
      emit_is_heap_seq(&mut cg, desc_b);
      cg.emit(Instruction::I32And);
      cg.emit(Instruction::If(BlockType::Empty));
      cg.block_depth += 1;
      {
        let len = cg.alloc_local(ValType::I32);
        cg.emit(Instruction::LocalGet(a_local));
        cg.emit(Instruction::I32Load(mem_i32(8)));
        cg.emit(Instruction::LocalTee(len));
        cg.emit(Instruction::LocalGet(b_local));
        cg.emit(Instruction::I32Load(mem_i32(8)));
        cg.emit(Instruction::I32Ne);
        cg.emit(Instruction::If(BlockType::Empty));
        cg.block_depth += 1;
        cg.emit(Instruction::I32Const(0));
        cg.emit(Instruction::Return);
        cg.emit(Instruction::End);
        cg.block_depth -= 1;

        let i_tmp = cg.alloc_local(ValType::I32);
        cg.emit(Instruction::I32Const(0));
        cg.emit(Instruction::LocalSet(i_tmp));
        cg.emit(Instruction::Block(BlockType::Empty));
        cg.emit(Instruction::Loop(BlockType::Empty));
        cg.block_depth += 2;
        {
          cg.emit(Instruction::LocalGet(i_tmp));
          cg.emit(Instruction::LocalGet(len));
          cg.emit(Instruction::I32GeU);
          cg.emit(Instruction::BrIf(1));

          let off = cg.alloc_local(ValType::I32);
          cg.emit(Instruction::LocalGet(i_tmp));
          cg.emit(Instruction::I32Const(3));
          cg.emit(Instruction::I32Shl);
          cg.emit(Instruction::LocalSet(off));

          cg.emit(Instruction::LocalGet(a_local));
          cg.emit(Instruction::LocalGet(off));
          cg.emit(Instruction::I32Add);
          cg.emit(Instruction::I32Load(mem_i32(16)));
          cg.emit(Instruction::LocalGet(b_local));
          cg.emit(Instruction::LocalGet(off));
          cg.emit(Instruction::I32Add);
          cg.emit(Instruction::I32Load(mem_i32(16)));
          cg.emit(Instruction::Call(FN_DISPATCH_EQ_BORROW));
          cg.emit(Instruction::I32Eqz);
          cg.emit(Instruction::If(BlockType::Empty));
          cg.block_depth += 1;
          cg.emit(Instruction::I32Const(0));
          cg.emit(Instruction::Return);
          cg.emit(Instruction::End);
          cg.block_depth -= 1;

          cg.emit(Instruction::LocalGet(i_tmp));
          cg.emit(Instruction::I32Const(1));
          cg.emit(Instruction::I32Add);
          cg.emit(Instruction::LocalSet(i_tmp));
          cg.emit(Instruction::Br(0));
        }
        cg.emit(Instruction::End);
        cg.emit(Instruction::End);
        cg.block_depth -= 2;
        cg.emit(Instruction::I32Const(1));
        cg.emit(Instruction::Return);
      }
      cg.emit(Instruction::End);
      cg.block_depth -= 1;
    }

    // Nominal enums with the same `base_key` can be monomorphized into distinct
    // `desc_id`s when an unconstructed variant carries `Never` (for example,
    // `(Result :ok &unit)` as `Result<Unit, Never>` vs `(wait-ms 0)` as
    // `Result<Unit, String>`). Compare them structurally when both descriptors
    // belong to the same enum family and the active variant's payload classes match.
    #[derive(Clone, Copy, PartialEq, Eq, Hash)]
    enum EnumPayloadEqClass {
      HeapPtr,
      F64,
      Bool,
      Tag,
      Nil,
      Unit,
      StructDef,
      EnumDef,
      Never,
      OtherI32,
    }
    fn classify_enum_payload_eq(ty: &CalcitTypeAnnotation, vt: ValType, own: RcOwnershipClass) -> EnumPayloadEqClass {
      if let Some(expanded) = unwrap_schema_alias(ty) {
        return classify_enum_payload_eq(expanded.as_ref(), vt, own);
      }
      if own.is_heap_managed() && vt == ValType::I32 {
        return EnumPayloadEqClass::HeapPtr;
      }
      if vt == ValType::F64 {
        return EnumPayloadEqClass::F64;
      }
      match ty {
        CalcitTypeAnnotation::Bool => EnumPayloadEqClass::Bool,
        CalcitTypeAnnotation::Tag => EnumPayloadEqClass::Tag,
        CalcitTypeAnnotation::Nil => EnumPayloadEqClass::Nil,
        CalcitTypeAnnotation::Unit => EnumPayloadEqClass::Unit,
        CalcitTypeAnnotation::StructDef(_) => EnumPayloadEqClass::StructDef,
        CalcitTypeAnnotation::OpenFamily(calcit_core::OpenTypeFamily::StructDef) => EnumPayloadEqClass::StructDef,
        CalcitTypeAnnotation::EnumDef(_) => EnumPayloadEqClass::EnumDef,
        CalcitTypeAnnotation::OpenFamily(calcit_core::OpenTypeFamily::EnumDef) => EnumPayloadEqClass::EnumDef,
        CalcitTypeAnnotation::Never => EnumPayloadEqClass::Never,
        _ => EnumPayloadEqClass::OtherI32,
      }
    }

    let mut enum_groups: Vec<(&str, Vec<&EnumLayout>)> = Vec::new();
    for layout in &env.registry.enums {
      if let Some((_, group)) = enum_groups.iter_mut().find(|(k, _)| *k == layout.base_key.as_str()) {
        group.push(layout);
      } else {
        enum_groups.push((layout.base_key.as_str(), vec![layout]));
      }
    }
    for (_, group) in enum_groups {
      if group.len() < 2 {
        continue;
      }
      // Check if both `desc_a` and `desc_b` belong to this enum family.
      for (i, layout) in group.iter().enumerate() {
        cg.emit(Instruction::LocalGet(desc_a));
        cg.emit(Instruction::I32Const(layout.desc_id));
        cg.emit(Instruction::I32Eq);
        if i > 0 {
          cg.emit(Instruction::I32Or);
        }
      }
      for (i, layout) in group.iter().enumerate() {
        cg.emit(Instruction::LocalGet(desc_b));
        cg.emit(Instruction::I32Const(layout.desc_id));
        cg.emit(Instruction::I32Eq);
        if i > 0 {
          cg.emit(Instruction::I32Or);
        }
      }
      cg.emit(Instruction::I32And);
      cg.emit(Instruction::If(BlockType::Empty));
      cg.block_depth += 1;
      {
        let tag_a = cg.alloc_local(ValType::I32);
        cg.emit(Instruction::LocalGet(a_local));
        cg.emit(Instruction::I32Load(mem_i32(8)));
        cg.emit(Instruction::LocalTee(tag_a));
        cg.emit(Instruction::LocalGet(b_local));
        cg.emit(Instruction::I32Load(mem_i32(8)));
        cg.emit(Instruction::I32Ne);
        cg.emit(Instruction::If(BlockType::Empty));
        cg.block_depth += 1;
        cg.emit(Instruction::I32Const(0));
        cg.emit(Instruction::Return);
        cg.emit(Instruction::End);
        cg.block_depth -= 1;

        let num_variants = group[0].variants.len();
        for v_idx in 0..num_variants {
          cg.emit(Instruction::LocalGet(tag_a));
          cg.emit(Instruction::I32Const(v_idx as i32));
          cg.emit(Instruction::I32Eq);
          cg.emit(Instruction::If(BlockType::Empty));
          cg.block_depth += 1;
          {
            let mut buckets: Vec<(Vec<EnumPayloadEqClass>, Vec<i32>)> = Vec::new();
            for layout in &group {
              let Some(variant) = layout.variants.get(v_idx) else {
                continue;
              };
              let classes: Vec<EnumPayloadEqClass> = variant
                .payloads
                .iter()
                .enumerate()
                .map(|(p_idx, &(vt, own))| classify_enum_payload_eq(variant.payload_types[p_idx].as_ref(), vt, own))
                .collect();
              if classes.contains(&EnumPayloadEqClass::Never) {
                continue;
              }
              if let Some((_, desc_ids)) = buckets.iter_mut().find(|(c, _)| *c == classes) {
                desc_ids.push(layout.desc_id);
              } else {
                buckets.push((classes, vec![layout.desc_id]));
              }
            }
            for (classes, desc_ids) in buckets {
              if desc_ids.len() < 2 {
                continue;
              }
              for (i, &did) in desc_ids.iter().enumerate() {
                cg.emit(Instruction::LocalGet(desc_a));
                cg.emit(Instruction::I32Const(did));
                cg.emit(Instruction::I32Eq);
                if i > 0 {
                  cg.emit(Instruction::I32Or);
                }
              }
              for (i, &did) in desc_ids.iter().enumerate() {
                cg.emit(Instruction::LocalGet(desc_b));
                cg.emit(Instruction::I32Const(did));
                cg.emit(Instruction::I32Eq);
                if i > 0 {
                  cg.emit(Instruction::I32Or);
                }
              }
              cg.emit(Instruction::I32And);
              cg.emit(Instruction::If(BlockType::Empty));
              cg.block_depth += 1;
              {
                for (p_idx, &cls) in classes.iter().enumerate() {
                  let offset = EnumLayout::payload_offset(p_idx);
                  match cls {
                    EnumPayloadEqClass::HeapPtr => {
                      cg.emit(Instruction::LocalGet(a_local));
                      cg.emit(Instruction::I32Load(mem_i32(offset)));
                      cg.emit(Instruction::LocalGet(b_local));
                      cg.emit(Instruction::I32Load(mem_i32(offset)));
                      cg.emit(Instruction::Call(FN_DISPATCH_EQ_BORROW));
                    }
                    EnumPayloadEqClass::F64 => {
                      cg.emit(Instruction::LocalGet(a_local));
                      cg.emit(Instruction::F64Load(mem_f64(offset)));
                      cg.emit(Instruction::LocalGet(b_local));
                      cg.emit(Instruction::F64Load(mem_f64(offset)));
                      cg.emit(Instruction::F64Eq);
                    }
                    _ => {
                      cg.emit(Instruction::LocalGet(a_local));
                      cg.emit(Instruction::I32Load(mem_i32(offset)));
                      cg.emit(Instruction::LocalGet(b_local));
                      cg.emit(Instruction::I32Load(mem_i32(offset)));
                      cg.emit(Instruction::I32Eq);
                    }
                  }
                  cg.emit(Instruction::I32Eqz);
                  cg.emit(Instruction::If(BlockType::Empty));
                  cg.block_depth += 1;
                  cg.emit(Instruction::I32Const(0));
                  cg.emit(Instruction::Return);
                  cg.emit(Instruction::End);
                  cg.block_depth -= 1;
                }
                cg.emit(Instruction::I32Const(1));
                cg.emit(Instruction::Return);
              }
              cg.emit(Instruction::End);
              cg.block_depth -= 1;
            }
            // Cross-compare single-payload Enum variants where one layout holds an unboxed
            // scalar (`F64`, `Bool`, `Tag`) and the other holds a heap-managed pointer
            // (e.g. `Option<Number>` vs `Option<Union(BranchJoin(Number, String))>`, which
            // shares the `i32h` enum descriptor with other heap-managed `Option`s).
            let heap_descs: Vec<i32> = group
              .iter()
              .filter(|l| {
                l.variants.get(v_idx).is_some_and(|v| {
                  v.payloads.len() == 1
                    && classify_enum_payload_eq(v.payload_types[0].as_ref(), v.payloads[0].0, v.payloads[0].1)
                      == EnumPayloadEqClass::HeapPtr
                })
              })
              .map(|l| l.desc_id)
              .collect();
            if !heap_descs.is_empty() {
              for (scalar_kind, any_key, is_f64) in [
                (EnumPayloadEqClass::F64, "number", true),
                (EnumPayloadEqClass::Bool, "bool", false),
                (EnumPayloadEqClass::Tag, "tag", false),
              ] {
                let Some(&any_tid) = env.registry.any_type_ids.get(any_key) else {
                  continue;
                };
                let scalar_descs: Vec<i32> = group
                  .iter()
                  .filter(|l| {
                    l.variants.get(v_idx).is_some_and(|v| {
                      v.payloads.len() == 1
                        && classify_enum_payload_eq(v.payload_types[0].as_ref(), v.payloads[0].0, v.payloads[0].1) == scalar_kind
                    })
                  })
                  .map(|l| l.desc_id)
                  .collect();
                if scalar_descs.is_empty() {
                  continue;
                }
                let payload_off = EnumLayout::payload_offset(0);
                for (scalar_loc, heap_loc, scalar_d, heap_d) in [(a_local, b_local, desc_a, desc_b), (b_local, a_local, desc_b, desc_a)]
                {
                  for (i, &did) in scalar_descs.iter().enumerate() {
                    cg.emit(Instruction::LocalGet(scalar_d));
                    cg.emit(Instruction::I32Const(did));
                    cg.emit(Instruction::I32Eq);
                    if i > 0 {
                      cg.emit(Instruction::I32Or);
                    }
                  }
                  for (i, &did) in heap_descs.iter().enumerate() {
                    cg.emit(Instruction::LocalGet(heap_d));
                    cg.emit(Instruction::I32Const(did));
                    cg.emit(Instruction::I32Eq);
                    if i > 0 {
                      cg.emit(Instruction::I32Or);
                    }
                  }
                  cg.emit(Instruction::I32And);
                  cg.emit(Instruction::If(BlockType::Empty));
                  cg.block_depth += 1;
                  {
                    let box_ptr = cg.alloc_local(ValType::I32);
                    cg.emit(Instruction::LocalGet(heap_loc));
                    cg.emit(Instruction::I32Load(mem_i32(payload_off)));
                    cg.emit(Instruction::LocalTee(box_ptr));
                    cg.emit(Instruction::I32Load(mem_i32(4)));
                    cg.emit(Instruction::I32Const(0xFFFF));
                    cg.emit(Instruction::I32And);
                    cg.emit(Instruction::I32Const(DESC_ANY));
                    cg.emit(Instruction::I32Eq);
                    cg.emit(Instruction::LocalGet(box_ptr));
                    cg.emit(Instruction::I32Load(mem_i32(8)));
                    cg.emit(Instruction::I32Const(any_tid));
                    cg.emit(Instruction::I32Eq);
                    cg.emit(Instruction::I32And);
                    cg.emit(Instruction::If(BlockType::Empty));
                    cg.block_depth += 1;
                    if is_f64 {
                      cg.emit(Instruction::LocalGet(scalar_loc));
                      cg.emit(Instruction::F64Load(mem_f64(payload_off)));
                      cg.emit(Instruction::LocalGet(box_ptr));
                      cg.emit(Instruction::F64Load(mem_f64(16)));
                      cg.emit(Instruction::F64Eq);
                    } else {
                      cg.emit(Instruction::LocalGet(scalar_loc));
                      cg.emit(Instruction::I32Load(mem_i32(payload_off)));
                      cg.emit(Instruction::LocalGet(box_ptr));
                      cg.emit(Instruction::I32Load(mem_i32(16)));
                      cg.emit(Instruction::I32Eq);
                    }
                    cg.emit(Instruction::Return);
                    cg.emit(Instruction::End);
                    cg.block_depth -= 1;
                    cg.emit(Instruction::I32Const(0));
                    cg.emit(Instruction::Return);
                  }
                  cg.emit(Instruction::End);
                  cg.block_depth -= 1;
                }
              }
            }
            // Cross-compare Option<Nil> (`Some nil`) against Option<Nullable(T)> (`Some (Option::none)`).
            let nil_descs: Vec<i32> = group
              .iter()
              .filter(|l| {
                l.variants
                  .get(v_idx)
                  .is_some_and(|v| v.payload_types.len() == 1 && matches!(v.payload_types[0].as_ref(), CalcitTypeAnnotation::Nil))
              })
              .map(|l| l.desc_id)
              .collect();
            let nullable_descs: Vec<(i32, i32)> = group
              .iter()
              .filter_map(|l| {
                let v = l.variants.get(v_idx)?;
                if v.payload_types.len() == 1
                  && let CalcitTypeAnnotation::Nullable(inner) = v.payload_types[0].as_ref()
                {
                  let opt_ty = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![inner.clone()]));
                  let none_idx = env
                    .registry
                    .lookup_enum_spec(None, &opt_ty, None)
                    .and_then(|ol| ol.resolve_variant_index(&EdnTag::new("none"), None))
                    .unwrap_or(0) as i32;
                  Some((l.desc_id, none_idx))
                } else {
                  None
                }
              })
              .collect();
            if !nil_descs.is_empty() && !nullable_descs.is_empty() {
              for (null_local, nil_d, null_d) in [(b_local, desc_a, desc_b), (a_local, desc_b, desc_a)] {
                for &(null_desc, none_idx) in &nullable_descs {
                  for (i, &did) in nil_descs.iter().enumerate() {
                    cg.emit(Instruction::LocalGet(nil_d));
                    cg.emit(Instruction::I32Const(did));
                    cg.emit(Instruction::I32Eq);
                    if i > 0 {
                      cg.emit(Instruction::I32Or);
                    }
                  }
                  cg.emit(Instruction::LocalGet(null_d));
                  cg.emit(Instruction::I32Const(null_desc));
                  cg.emit(Instruction::I32Eq);
                  cg.emit(Instruction::I32And);
                  cg.emit(Instruction::If(BlockType::Empty));
                  cg.block_depth += 1;
                  cg.emit(Instruction::LocalGet(null_local));
                  cg.emit(Instruction::I32Load(mem_i32(EnumLayout::payload_offset(0))));
                  cg.emit(Instruction::I32Load(mem_i32(8)));
                  cg.emit(Instruction::I32Const(none_idx));
                  cg.emit(Instruction::I32Eq);
                  cg.emit(Instruction::Return);
                  cg.emit(Instruction::End);
                  cg.block_depth -= 1;
                }
              }
            }
            cg.emit(Instruction::I32Const(0));
            cg.emit(Instruction::Return);
          }
          cg.emit(Instruction::End);
          cg.block_depth -= 1;
        }
        cg.emit(Instruction::I32Const(0));
        cg.emit(Instruction::Return);
      }
      cg.emit(Instruction::End);
      cg.block_depth -= 1;
    }

    // Cross-compare `EdnValue` against native heap values (`DESC_ANY` boxed scalars,
    // `DESC_STRING`, `DESC_SYMBOL`, `DESC_LIST_*`, `DESC_MAP_*`) so `encode-map-as`
    // outputs compare equal to heterogeneous map/list literals.
    let ev_ty = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/EdnValue"), Arc::new(Vec::new()));
    if let Some(ev_layout) = env.registry.lookup_enum_spec(None, &ev_ty, None) {
      let ev_desc = ev_layout.desc_id;
      let v_bool = ev_layout.resolve_variant_index(&EdnTag::new("bool"), None).unwrap_or(1) as i32;
      let v_num = ev_layout.resolve_variant_index(&EdnTag::new("number"), None).unwrap_or(2) as i32;
      let v_str = ev_layout.resolve_variant_index(&EdnTag::new("string"), None).unwrap_or(3) as i32;
      let v_sym = ev_layout.resolve_variant_index(&EdnTag::new("symbol"), None).unwrap_or(4) as i32;
      let v_tag = ev_layout.resolve_variant_index(&EdnTag::new("tag"), None).unwrap_or(5) as i32;
      let v_list = ev_layout.resolve_variant_index(&EdnTag::new("list"), None).unwrap_or(6) as i32;
      let v_map = ev_layout.resolve_variant_index(&EdnTag::new("map"), None).unwrap_or(8) as i32;

      let emit_tag_id_eq_str_ptr = |cg: &mut FnCodegen<'_>, tag_id_loc: u32, str_ptr_loc: u32| {
        let str_len = cg.alloc_local(ValType::I32);
        cg.emit(Instruction::LocalGet(str_ptr_loc));
        cg.emit(Instruction::I32Load(mem_i32(8)));
        cg.emit(Instruction::LocalSet(str_len));
        let mut open_ifs = 0usize;
        for (tname, &tid) in &env.registry.tag_ids {
          cg.emit(Instruction::LocalGet(tag_id_loc));
          cg.emit(Instruction::I32Const(tid));
          cg.emit(Instruction::I32Eq);
          cg.emit(Instruction::If(BlockType::Result(ValType::I32)));
          cg.block_depth += 1;
          open_ifs += 1;
          let bytes = tname.as_bytes();
          cg.emit(Instruction::LocalGet(str_len));
          cg.emit(Instruction::I32Const(bytes.len() as i32));
          cg.emit(Instruction::I32Eq);
          cg.emit(Instruction::If(BlockType::Result(ValType::I32)));
          cg.block_depth += 1;
          if bytes.is_empty() {
            cg.emit(Instruction::I32Const(1));
          } else {
            for (k, &b) in bytes.iter().enumerate() {
              cg.emit(Instruction::LocalGet(str_ptr_loc));
              cg.emit(Instruction::I32Load8U(mem_u8(12 + k as u64)));
              cg.emit(Instruction::I32Const(i32::from(b)));
              cg.emit(Instruction::I32Eq);
              if k > 0 {
                cg.emit(Instruction::I32And);
              }
            }
          }
          cg.emit(Instruction::Else);
          cg.emit(Instruction::I32Const(0));
          cg.emit(Instruction::End);
          cg.block_depth -= 1;
          cg.emit(Instruction::Else);
        }
        cg.emit(Instruction::I32Const(0));
        for _ in 0..open_ifs {
          cg.emit(Instruction::End);
          cg.block_depth -= 1;
        }
      };

      for (ev_loc, other_loc, ev_d, other_d) in [(a_local, b_local, desc_a, desc_b), (b_local, a_local, desc_b, desc_a)] {
        cg.emit(Instruction::LocalGet(ev_d));
        cg.emit(Instruction::I32Const(ev_desc));
        cg.emit(Instruction::I32Eq);
        cg.emit(Instruction::If(BlockType::Empty));
        cg.block_depth += 1;
        {
          let ev_tag = cg.alloc_local(ValType::I32);
          cg.emit(Instruction::LocalGet(ev_loc));
          cg.emit(Instruction::I32Load(mem_i32(8)));
          cg.emit(Instruction::LocalSet(ev_tag));

          // 1. Scalar EdnValue (:bool, :number, :tag) vs DESC_ANY boxed scalar
          cg.emit(Instruction::LocalGet(other_d));
          cg.emit(Instruction::I32Const(DESC_ANY));
          cg.emit(Instruction::I32Eq);
          cg.emit(Instruction::If(BlockType::Empty));
          cg.block_depth += 1;
          {
            let any_tid_loc = cg.alloc_local(ValType::I32);
            cg.emit(Instruction::LocalGet(other_loc));
            cg.emit(Instruction::I32Load(mem_i32(8)));
            cg.emit(Instruction::LocalSet(any_tid_loc));
            for (v_idx_ev, any_key, is_f64) in [(v_num, "number", true), (v_bool, "bool", false)] {
              if let Some(&tid) = env.registry.any_type_ids.get(any_key) {
                cg.emit(Instruction::LocalGet(ev_tag));
                cg.emit(Instruction::I32Const(v_idx_ev));
                cg.emit(Instruction::I32Eq);
                cg.emit(Instruction::LocalGet(any_tid_loc));
                cg.emit(Instruction::I32Const(tid));
                cg.emit(Instruction::I32Eq);
                cg.emit(Instruction::I32And);
                cg.emit(Instruction::If(BlockType::Empty));
                cg.block_depth += 1;
                if is_f64 {
                  cg.emit(Instruction::LocalGet(ev_loc));
                  cg.emit(Instruction::F64Load(mem_f64(16)));
                  cg.emit(Instruction::LocalGet(other_loc));
                  cg.emit(Instruction::F64Load(mem_f64(16)));
                  cg.emit(Instruction::F64Eq);
                } else {
                  cg.emit(Instruction::LocalGet(ev_loc));
                  cg.emit(Instruction::I32Load(mem_i32(16)));
                  cg.emit(Instruction::LocalGet(other_loc));
                  cg.emit(Instruction::I32Load(mem_i32(16)));
                  cg.emit(Instruction::I32Eq);
                }
                cg.emit(Instruction::Return);
                cg.emit(Instruction::End);
                cg.block_depth -= 1;
              }
            }
            if let Some(&tid) = env.registry.any_type_ids.get("tag") {
              cg.emit(Instruction::LocalGet(ev_tag));
              cg.emit(Instruction::I32Const(v_tag));
              cg.emit(Instruction::I32Eq);
              cg.emit(Instruction::LocalGet(any_tid_loc));
              cg.emit(Instruction::I32Const(tid));
              cg.emit(Instruction::I32Eq);
              cg.emit(Instruction::I32And);
              cg.emit(Instruction::If(BlockType::Empty));
              cg.block_depth += 1;
              let tag_id_loc = cg.alloc_local(ValType::I32);
              let str_ptr_loc = cg.alloc_local(ValType::I32);
              cg.emit(Instruction::LocalGet(other_loc));
              cg.emit(Instruction::I32Load(mem_i32(16)));
              cg.emit(Instruction::LocalSet(tag_id_loc));
              cg.emit(Instruction::LocalGet(ev_loc));
              cg.emit(Instruction::I32Load(mem_i32(16)));
              cg.emit(Instruction::LocalSet(str_ptr_loc));
              emit_tag_id_eq_str_ptr(&mut cg, tag_id_loc, str_ptr_loc);
              cg.emit(Instruction::Return);
              cg.emit(Instruction::End);
              cg.block_depth -= 1;
            }
            cg.emit(Instruction::I32Const(0));
            cg.emit(Instruction::Return);
          }
          cg.emit(Instruction::End);
          cg.block_depth -= 1;

          // 2. EdnValue::string vs DESC_STRING
          cg.emit(Instruction::LocalGet(ev_tag));
          cg.emit(Instruction::I32Const(v_str));
          cg.emit(Instruction::I32Eq);
          cg.emit(Instruction::LocalGet(other_d));
          cg.emit(Instruction::I32Const(DESC_STRING));
          cg.emit(Instruction::I32Eq);
          cg.emit(Instruction::I32And);
          cg.emit(Instruction::If(BlockType::Empty));
          cg.block_depth += 1;
          cg.emit(Instruction::LocalGet(ev_loc));
          cg.emit(Instruction::I32Load(mem_i32(16)));
          cg.emit(Instruction::LocalGet(other_loc));
          cg.emit(Instruction::Call(FN_STR_EQ_BORROW));
          cg.emit(Instruction::Return);
          cg.emit(Instruction::End);
          cg.block_depth -= 1;

          // 3. EdnValue::symbol vs DESC_SYMBOL
          cg.emit(Instruction::LocalGet(ev_tag));
          cg.emit(Instruction::I32Const(v_sym));
          cg.emit(Instruction::I32Eq);
          cg.emit(Instruction::LocalGet(other_d));
          cg.emit(Instruction::I32Const(DESC_SYMBOL));
          cg.emit(Instruction::I32Eq);
          cg.emit(Instruction::I32And);
          cg.emit(Instruction::If(BlockType::Empty));
          cg.block_depth += 1;
          cg.emit(Instruction::LocalGet(ev_loc));
          cg.emit(Instruction::I32Load(mem_i32(16)));
          cg.emit(Instruction::LocalGet(other_loc));
          cg.emit(Instruction::Call(FN_STR_EQ_BORROW));
          cg.emit(Instruction::Return);
          cg.emit(Instruction::End);
          cg.block_depth -= 1;

          // 4. EdnValue::list vs DESC_LIST_HEAP
          cg.emit(Instruction::LocalGet(ev_tag));
          cg.emit(Instruction::I32Const(v_list));
          cg.emit(Instruction::I32Eq);
          cg.emit(Instruction::LocalGet(other_d));
          cg.emit(Instruction::I32Const(DESC_LIST_HEAP));
          cg.emit(Instruction::I32Eq);
          cg.emit(Instruction::I32And);
          cg.emit(Instruction::If(BlockType::Empty));
          cg.block_depth += 1;
          {
            let ev_xs = cg.alloc_local(ValType::I32);
            let len = cg.alloc_local(ValType::I32);
            cg.emit(Instruction::LocalGet(ev_loc));
            cg.emit(Instruction::I32Load(mem_i32(16)));
            cg.emit(Instruction::LocalTee(ev_xs));
            cg.emit(Instruction::I32Load(mem_i32(8)));
            cg.emit(Instruction::LocalTee(len));
            cg.emit(Instruction::LocalGet(other_loc));
            cg.emit(Instruction::I32Load(mem_i32(8)));
            cg.emit(Instruction::I32Ne);
            cg.emit(Instruction::If(BlockType::Empty));
            cg.block_depth += 1;
            cg.emit(Instruction::I32Const(0));
            cg.emit(Instruction::Return);
            cg.emit(Instruction::End);
            cg.block_depth -= 1;

            let i_tmp = cg.alloc_local(ValType::I32);
            cg.emit(Instruction::I32Const(0));
            cg.emit(Instruction::LocalSet(i_tmp));
            cg.emit(Instruction::Block(BlockType::Empty));
            cg.emit(Instruction::Loop(BlockType::Empty));
            cg.block_depth += 2;
            {
              cg.emit(Instruction::LocalGet(i_tmp));
              cg.emit(Instruction::LocalGet(len));
              cg.emit(Instruction::I32GeU);
              cg.emit(Instruction::BrIf(1));

              let off = cg.alloc_local(ValType::I32);
              cg.emit(Instruction::LocalGet(i_tmp));
              cg.emit(Instruction::I32Const(3));
              cg.emit(Instruction::I32Shl);
              cg.emit(Instruction::LocalSet(off));

              cg.emit(Instruction::LocalGet(ev_xs));
              cg.emit(Instruction::LocalGet(off));
              cg.emit(Instruction::I32Add);
              cg.emit(Instruction::I32Load(mem_i32(16)));
              cg.emit(Instruction::LocalGet(other_loc));
              cg.emit(Instruction::LocalGet(off));
              cg.emit(Instruction::I32Add);
              cg.emit(Instruction::I32Load(mem_i32(16)));
              cg.emit(Instruction::Call(FN_DISPATCH_EQ_BORROW));
              cg.emit(Instruction::I32Eqz);
              cg.emit(Instruction::If(BlockType::Empty));
              cg.block_depth += 1;
              cg.emit(Instruction::I32Const(0));
              cg.emit(Instruction::Return);
              cg.emit(Instruction::End);
              cg.block_depth -= 1;

              cg.emit(Instruction::LocalGet(i_tmp));
              cg.emit(Instruction::I32Const(1));
              cg.emit(Instruction::I32Add);
              cg.emit(Instruction::LocalSet(i_tmp));
              cg.emit(Instruction::Br(0));
            }
            cg.emit(Instruction::End);
            cg.emit(Instruction::End);
            cg.block_depth -= 2;
            cg.emit(Instruction::I32Const(1));
            cg.emit(Instruction::Return);
          }
          cg.emit(Instruction::End);
          cg.block_depth -= 1;

          // 5. EdnValue::map (`DESC_MAP_HH` of EdnValue -> EdnValue) vs native `DESC_MAP_SS..=DESC_MAP_HH`
          cg.emit(Instruction::LocalGet(ev_tag));
          cg.emit(Instruction::I32Const(v_map));
          cg.emit(Instruction::I32Eq);
          cg.emit(Instruction::LocalGet(other_d));
          cg.emit(Instruction::I32Const(DESC_MAP_SS));
          cg.emit(Instruction::I32GeU);
          cg.emit(Instruction::LocalGet(other_d));
          cg.emit(Instruction::I32Const(DESC_MAP_HH));
          cg.emit(Instruction::I32LeU);
          cg.emit(Instruction::I32And);
          cg.emit(Instruction::I32And);
          cg.emit(Instruction::If(BlockType::Empty));
          cg.block_depth += 1;
          {
            let ev_map = cg.alloc_local(ValType::I32);
            let len = cg.alloc_local(ValType::I32);
            cg.emit(Instruction::LocalGet(ev_loc));
            cg.emit(Instruction::I32Load(mem_i32(16)));
            cg.emit(Instruction::LocalTee(ev_map));
            cg.emit(Instruction::I32Load(mem_i32(8)));
            cg.emit(Instruction::LocalTee(len));
            cg.emit(Instruction::LocalGet(other_loc));
            cg.emit(Instruction::I32Load(mem_i32(8)));
            cg.emit(Instruction::I32Ne);
            cg.emit(Instruction::If(BlockType::Empty));
            cg.block_depth += 1;
            cg.emit(Instruction::I32Const(0));
            cg.emit(Instruction::Return);
            cg.emit(Instruction::End);
            cg.block_depth -= 1;

            let k_heap = cg.alloc_local(ValType::I32);
            let v_heap = cg.alloc_local(ValType::I32);
            cg.emit(Instruction::LocalGet(other_d));
            cg.emit(Instruction::I32Const(DESC_MAP_HS));
            cg.emit(Instruction::I32GeU);
            cg.emit(Instruction::LocalSet(k_heap));
            cg.emit(Instruction::LocalGet(other_d));
            cg.emit(Instruction::I32Const(DESC_MAP_SH));
            cg.emit(Instruction::I32Eq);
            cg.emit(Instruction::LocalGet(other_d));
            cg.emit(Instruction::I32Const(DESC_MAP_HH));
            cg.emit(Instruction::I32Eq);
            cg.emit(Instruction::I32Or);
            cg.emit(Instruction::LocalSet(v_heap));

            let i_tmp = cg.alloc_local(ValType::I32);
            let j_tmp = cg.alloc_local(ValType::I32);
            let matched = cg.alloc_local(ValType::I32);
            let e_other = cg.alloc_local(ValType::I32);
            let e_ev = cg.alloc_local(ValType::I32);
            cg.emit(Instruction::I32Const(0));
            cg.emit(Instruction::LocalSet(i_tmp));
            cg.emit(Instruction::Block(BlockType::Empty));
            cg.emit(Instruction::Loop(BlockType::Empty));
            cg.block_depth += 2;
            {
              cg.emit(Instruction::LocalGet(i_tmp));
              cg.emit(Instruction::LocalGet(len));
              cg.emit(Instruction::I32GeU);
              cg.emit(Instruction::BrIf(1));

              cg.emit(Instruction::LocalGet(other_loc));
              cg.emit(Instruction::LocalGet(i_tmp));
              cg.emit(Instruction::I32Const(4));
              cg.emit(Instruction::I32Shl);
              cg.emit(Instruction::I32Add);
              cg.emit(Instruction::LocalSet(e_other));

              cg.emit(Instruction::I32Const(0));
              cg.emit(Instruction::LocalSet(matched));
              cg.emit(Instruction::I32Const(0));
              cg.emit(Instruction::LocalSet(j_tmp));
              cg.emit(Instruction::Block(BlockType::Empty));
              cg.emit(Instruction::Loop(BlockType::Empty));
              cg.block_depth += 2;
              {
                cg.emit(Instruction::LocalGet(j_tmp));
                cg.emit(Instruction::LocalGet(len));
                cg.emit(Instruction::I32GeU);
                cg.emit(Instruction::BrIf(1));

                cg.emit(Instruction::LocalGet(ev_map));
                cg.emit(Instruction::LocalGet(j_tmp));
                cg.emit(Instruction::I32Const(4));
                cg.emit(Instruction::I32Shl);
                cg.emit(Instruction::I32Add);
                cg.emit(Instruction::LocalSet(e_ev));

                let emit_slot_vs_ev = |cg: &mut FnCodegen<'_>, is_heap_loc: u32, slot_off: u64| {
                  let ev_item = cg.alloc_local(ValType::I32);
                  cg.emit(Instruction::LocalGet(e_ev));
                  cg.emit(Instruction::I32Load(mem_i32(slot_off)));
                  cg.emit(Instruction::LocalSet(ev_item));

                  cg.emit(Instruction::LocalGet(is_heap_loc));
                  cg.emit(Instruction::If(BlockType::Result(ValType::I32)));
                  cg.block_depth += 1;
                  cg.emit(Instruction::LocalGet(e_other));
                  cg.emit(Instruction::I32Load(mem_i32(slot_off)));
                  cg.emit(Instruction::LocalGet(ev_item));
                  cg.emit(Instruction::Call(FN_DISPATCH_EQ_BORROW));
                  cg.emit(Instruction::Else);
                  {
                    let item_tag = cg.alloc_local(ValType::I32);
                    cg.emit(Instruction::LocalGet(ev_item));
                    cg.emit(Instruction::I32Load(mem_i32(8)));
                    cg.emit(Instruction::LocalTee(item_tag));
                    cg.emit(Instruction::I32Const(v_num));
                    cg.emit(Instruction::I32Eq);
                    cg.emit(Instruction::If(BlockType::Result(ValType::I32)));
                    cg.block_depth += 1;
                    cg.emit(Instruction::LocalGet(e_other));
                    cg.emit(Instruction::F64Load(mem_f64(slot_off)));
                    cg.emit(Instruction::LocalGet(ev_item));
                    cg.emit(Instruction::F64Load(mem_f64(16)));
                    cg.emit(Instruction::F64Eq);
                    cg.emit(Instruction::Else);
                    {
                      cg.emit(Instruction::LocalGet(item_tag));
                      cg.emit(Instruction::I32Const(v_bool));
                      cg.emit(Instruction::I32Eq);
                      cg.emit(Instruction::If(BlockType::Result(ValType::I32)));
                      cg.block_depth += 1;
                      cg.emit(Instruction::LocalGet(e_other));
                      cg.emit(Instruction::I32Load(mem_i32(slot_off)));
                      cg.emit(Instruction::LocalGet(ev_item));
                      cg.emit(Instruction::I32Load(mem_i32(16)));
                      cg.emit(Instruction::I32Eq);
                      cg.emit(Instruction::Else);
                      {
                        cg.emit(Instruction::LocalGet(item_tag));
                        cg.emit(Instruction::I32Const(v_tag));
                        cg.emit(Instruction::I32Eq);
                        cg.emit(Instruction::If(BlockType::Result(ValType::I32)));
                        cg.block_depth += 1;
                        let tag_id_loc = cg.alloc_local(ValType::I32);
                        let str_ptr_loc = cg.alloc_local(ValType::I32);
                        cg.emit(Instruction::LocalGet(e_other));
                        cg.emit(Instruction::I32Load(mem_i32(slot_off)));
                        cg.emit(Instruction::LocalSet(tag_id_loc));
                        cg.emit(Instruction::LocalGet(ev_item));
                        cg.emit(Instruction::I32Load(mem_i32(16)));
                        cg.emit(Instruction::LocalSet(str_ptr_loc));
                        emit_tag_id_eq_str_ptr(cg, tag_id_loc, str_ptr_loc);
                        cg.emit(Instruction::Else);
                        cg.emit(Instruction::I32Const(0));
                        cg.emit(Instruction::End);
                        cg.block_depth -= 1;
                      }
                      cg.emit(Instruction::End);
                      cg.block_depth -= 1;
                    }
                    cg.emit(Instruction::End);
                    cg.block_depth -= 1;
                  }
                  cg.emit(Instruction::End);
                  cg.block_depth -= 1;
                };

                emit_slot_vs_ev(&mut cg, k_heap, 16);
                cg.emit(Instruction::If(BlockType::Empty));
                cg.block_depth += 1;
                {
                  emit_slot_vs_ev(&mut cg, v_heap, 24);
                  cg.emit(Instruction::If(BlockType::Empty));
                  cg.block_depth += 1;
                  cg.emit(Instruction::I32Const(1));
                  cg.emit(Instruction::LocalSet(matched));
                  cg.emit(Instruction::Br(3));
                  cg.emit(Instruction::End);
                  cg.block_depth -= 1;
                }
                cg.emit(Instruction::End);
                cg.block_depth -= 1;

                cg.emit(Instruction::LocalGet(j_tmp));
                cg.emit(Instruction::I32Const(1));
                cg.emit(Instruction::I32Add);
                cg.emit(Instruction::LocalSet(j_tmp));
                cg.emit(Instruction::Br(0));
              }
              cg.emit(Instruction::End);
              cg.emit(Instruction::End);
              cg.block_depth -= 2;

              cg.emit(Instruction::LocalGet(matched));
              cg.emit(Instruction::I32Eqz);
              cg.emit(Instruction::If(BlockType::Empty));
              cg.block_depth += 1;
              cg.emit(Instruction::I32Const(0));
              cg.emit(Instruction::Return);
              cg.emit(Instruction::End);
              cg.block_depth -= 1;

              cg.emit(Instruction::LocalGet(i_tmp));
              cg.emit(Instruction::I32Const(1));
              cg.emit(Instruction::I32Add);
              cg.emit(Instruction::LocalSet(i_tmp));
              cg.emit(Instruction::Br(0));
            }
            cg.emit(Instruction::End);
            cg.emit(Instruction::End);
            cg.block_depth -= 2;
            cg.emit(Instruction::I32Const(1));
            cg.emit(Instruction::Return);
          }
          cg.emit(Instruction::End);
          cg.block_depth -= 1;

          cg.emit(Instruction::I32Const(0));
          cg.emit(Instruction::Return);
        }
        cg.emit(Instruction::End);
        cg.block_depth -= 1;
      }
    }
  }
  cg.emit(Instruction::I32Const(0));
  cg.emit(Instruction::Return);
  cg.emit(Instruction::End);
  cg.block_depth -= 1;

  // String, Symbol & Buffer
  cg.emit(Instruction::LocalGet(desc_a));
  cg.emit(Instruction::I32Const(DESC_STRING));
  cg.emit(Instruction::I32Eq);
  cg.emit(Instruction::LocalGet(desc_a));
  cg.emit(Instruction::I32Const(DESC_SYMBOL));
  cg.emit(Instruction::I32Eq);
  cg.emit(Instruction::I32Or);
  cg.emit(Instruction::LocalGet(desc_a));
  cg.emit(Instruction::I32Const(DESC_BUFFER));
  cg.emit(Instruction::I32Eq);
  cg.emit(Instruction::I32Or);
  cg.emit(Instruction::If(BlockType::Empty));
  cg.block_depth += 1;
  cg.emit(Instruction::LocalGet(a_local));
  cg.emit(Instruction::LocalGet(b_local));
  cg.emit(Instruction::Call(FN_STR_EQ_BORROW));
  cg.emit(Instruction::Return);
  cg.emit(Instruction::End);
  cg.block_depth -= 1;

  // CirruQuote (DESC_CIRRU_QUOTE)
  cg.emit(Instruction::LocalGet(desc_a));
  cg.emit(Instruction::I32Const(DESC_CIRRU_QUOTE));
  cg.emit(Instruction::I32Eq);
  cg.emit(Instruction::If(BlockType::Empty));
  cg.block_depth += 1;
  {
    let kind_a = cg.alloc_local(ValType::I32);
    cg.emit(Instruction::LocalGet(a_local));
    cg.emit(Instruction::I32Load(mem_i32(8)));
    cg.emit(Instruction::LocalTee(kind_a));
    cg.emit(Instruction::LocalGet(b_local));
    cg.emit(Instruction::I32Load(mem_i32(8)));
    cg.emit(Instruction::I32Ne);
    cg.emit(Instruction::If(BlockType::Empty));
    cg.block_depth += 1;
    cg.emit(Instruction::I32Const(0));
    cg.emit(Instruction::Return);
    cg.emit(Instruction::End);
    cg.block_depth -= 1;

    cg.emit(Instruction::LocalGet(kind_a));
    cg.emit(Instruction::I32Eqz);
    cg.emit(Instruction::If(BlockType::Empty));
    cg.block_depth += 1;
    {
      cg.emit(Instruction::LocalGet(a_local));
      cg.emit(Instruction::I32Load(mem_i32(12)));
      cg.emit(Instruction::LocalGet(b_local));
      cg.emit(Instruction::I32Load(mem_i32(12)));
      cg.emit(Instruction::Call(FN_STR_EQ_BORROW));
      cg.emit(Instruction::Return);
    }
    cg.emit(Instruction::Else);
    {
      let len_a = cg.alloc_local(ValType::I32);
      let idx = cg.alloc_local(ValType::I32);
      cg.emit(Instruction::LocalGet(a_local));
      cg.emit(Instruction::I32Load(mem_i32(12)));
      cg.emit(Instruction::LocalTee(len_a));
      cg.emit(Instruction::LocalGet(b_local));
      cg.emit(Instruction::I32Load(mem_i32(12)));
      cg.emit(Instruction::I32Ne);
      cg.emit(Instruction::If(BlockType::Empty));
      cg.block_depth += 1;
      cg.emit(Instruction::I32Const(0));
      cg.emit(Instruction::Return);
      cg.emit(Instruction::End);
      cg.block_depth -= 1;

      cg.emit(Instruction::I32Const(0));
      cg.emit(Instruction::LocalSet(idx));
      cg.emit(Instruction::Block(BlockType::Empty));
      cg.emit(Instruction::Loop(BlockType::Empty));
      cg.block_depth += 2;
      {
        cg.emit(Instruction::LocalGet(idx));
        cg.emit(Instruction::LocalGet(len_a));
        cg.emit(Instruction::I32GeU);
        cg.emit(Instruction::BrIf(1));

        cg.emit(Instruction::LocalGet(a_local));
        cg.emit(Instruction::LocalGet(idx));
        cg.emit(Instruction::I32Const(3));
        cg.emit(Instruction::I32Shl);
        cg.emit(Instruction::I32Add);
        cg.emit(Instruction::I32Load(mem_i32(16)));

        cg.emit(Instruction::LocalGet(b_local));
        cg.emit(Instruction::LocalGet(idx));
        cg.emit(Instruction::I32Const(3));
        cg.emit(Instruction::I32Shl);
        cg.emit(Instruction::I32Add);
        cg.emit(Instruction::I32Load(mem_i32(16)));

        cg.emit(Instruction::Call(FN_DISPATCH_EQ_BORROW));
        cg.emit(Instruction::I32Eqz);
        cg.emit(Instruction::If(BlockType::Empty));
        cg.block_depth += 1;
        cg.emit(Instruction::I32Const(0));
        cg.emit(Instruction::Return);
        cg.emit(Instruction::End);
        cg.block_depth -= 1;

        emit_cg_inc_i32(&mut cg, idx);
        cg.emit(Instruction::Br(0));
      }
      cg.emit(Instruction::End);
      cg.emit(Instruction::End);
      cg.block_depth -= 2;
      cg.emit(Instruction::I32Const(1));
      cg.emit(Instruction::Return);
    }
    cg.emit(Instruction::End);
    cg.block_depth -= 1;
  }
  cg.emit(Instruction::End);
  cg.block_depth -= 1;

  // Any
  cg.emit(Instruction::LocalGet(desc_a));
  cg.emit(Instruction::I32Const(DESC_ANY));
  cg.emit(Instruction::I32Eq);
  cg.emit(Instruction::If(BlockType::Empty));
  cg.block_depth += 1;
  cg.emit(Instruction::LocalGet(a_local));
  cg.emit(Instruction::LocalGet(b_local));
  cg.emit(Instruction::Call(FN_ANY_EQ_BORROW));
  cg.emit(Instruction::Return);
  cg.emit(Instruction::End);
  cg.block_depth -= 1;

  // AnonymousEnum
  if env.registry.uses_anon_enum {
    let number_any_tag = env.registry.any_type_ids.get("number").copied().unwrap_or(-1);
    cg.emit(Instruction::LocalGet(desc_a));
    cg.emit(Instruction::I32Const(DESC_ANON_ENUM));
    cg.emit(Instruction::I32Eq);
    cg.emit(Instruction::If(BlockType::Empty));
    cg.block_depth += 1;
    {
      let arity = cg.alloc_local(ValType::I32);
      cg.emit(Instruction::LocalGet(a_local));
      cg.emit(Instruction::I32Load(mem_i32(8)));
      cg.emit(Instruction::LocalGet(b_local));
      cg.emit(Instruction::I32Load(mem_i32(8)));
      cg.emit(Instruction::I32Ne);
      cg.emit(Instruction::LocalGet(a_local));
      cg.emit(Instruction::I32Load(mem_i32(12)));
      cg.emit(Instruction::LocalTee(arity));
      cg.emit(Instruction::LocalGet(b_local));
      cg.emit(Instruction::I32Load(mem_i32(12)));
      cg.emit(Instruction::I32Ne);
      cg.emit(Instruction::I32Or);
      cg.emit(Instruction::If(BlockType::Empty));
      cg.block_depth += 1;
      cg.emit(Instruction::I32Const(0));
      cg.emit(Instruction::Return);
      cg.emit(Instruction::End);
      cg.block_depth -= 1;

      let i_tmp = cg.alloc_local(ValType::I32);
      let sa = cg.alloc_local(ValType::I32);
      let sb = cg.alloc_local(ValType::I32);
      let t_id = cg.alloc_local(ValType::I32);
      cg.emit(Instruction::I32Const(0));
      cg.emit(Instruction::LocalSet(i_tmp));
      cg.emit(Instruction::Block(BlockType::Empty));
      cg.emit(Instruction::Loop(BlockType::Empty));
      cg.block_depth += 2;
      {
        cg.emit(Instruction::LocalGet(i_tmp));
        cg.emit(Instruction::LocalGet(arity));
        cg.emit(Instruction::I32GeU);
        cg.emit(Instruction::BrIf(1));

        cg.emit(Instruction::LocalGet(a_local));
        cg.emit(Instruction::LocalGet(i_tmp));
        cg.emit(Instruction::I32Const(4));
        cg.emit(Instruction::I32Shl);
        cg.emit(Instruction::I32Add);
        cg.emit(Instruction::LocalSet(sa));

        cg.emit(Instruction::LocalGet(b_local));
        cg.emit(Instruction::LocalGet(i_tmp));
        cg.emit(Instruction::I32Const(4));
        cg.emit(Instruction::I32Shl);
        cg.emit(Instruction::I32Add);
        cg.emit(Instruction::LocalSet(sb));

        cg.emit(Instruction::LocalGet(sa));
        cg.emit(Instruction::I32Load(mem_i32(16)));
        cg.emit(Instruction::LocalTee(t_id));
        cg.emit(Instruction::LocalGet(sb));
        cg.emit(Instruction::I32Load(mem_i32(16)));
        cg.emit(Instruction::I32Ne);
        cg.emit(Instruction::If(BlockType::Empty));
        cg.block_depth += 1;
        cg.emit(Instruction::I32Const(0));
        cg.emit(Instruction::Return);
        cg.emit(Instruction::End);
        cg.block_depth -= 1;

        cg.emit(Instruction::LocalGet(sa));
        cg.emit(Instruction::I32Load(mem_i32(20)));
        cg.emit(Instruction::If(BlockType::Result(ValType::I32)));
        cg.block_depth += 1;
        {
          cg.emit(Instruction::LocalGet(sa));
          cg.emit(Instruction::I32Load(mem_i32(24)));
          cg.emit(Instruction::LocalGet(sb));
          cg.emit(Instruction::I32Load(mem_i32(24)));
          cg.emit(Instruction::Call(FN_DISPATCH_EQ_BORROW));
        }
        cg.emit(Instruction::Else);
        {
          cg.emit(Instruction::LocalGet(t_id));
          cg.emit(Instruction::I32Const(number_any_tag));
          cg.emit(Instruction::I32Eq);
          cg.emit(Instruction::If(BlockType::Result(ValType::I32)));
          cg.block_depth += 1;
          cg.emit(Instruction::LocalGet(sa));
          cg.emit(Instruction::F64Load(mem_f64(24)));
          cg.emit(Instruction::LocalGet(sb));
          cg.emit(Instruction::F64Load(mem_f64(24)));
          cg.emit(Instruction::F64Eq);
          cg.emit(Instruction::Else);
          cg.emit(Instruction::LocalGet(sa));
          cg.emit(Instruction::I32Load(mem_i32(24)));
          cg.emit(Instruction::LocalGet(sb));
          cg.emit(Instruction::I32Load(mem_i32(24)));
          cg.emit(Instruction::I32Eq);
          cg.emit(Instruction::End);
          cg.block_depth -= 1;
        }
        cg.emit(Instruction::End);
        cg.block_depth -= 1;

        cg.emit(Instruction::I32Eqz);
        cg.emit(Instruction::If(BlockType::Empty));
        cg.block_depth += 1;
        cg.emit(Instruction::I32Const(0));
        cg.emit(Instruction::Return);
        cg.emit(Instruction::End);
        cg.block_depth -= 1;

        emit_cg_inc_i32(&mut cg, i_tmp);
        cg.emit(Instruction::Br(0));
      }
      cg.emit(Instruction::End);
      cg.emit(Instruction::End);
      cg.block_depth -= 2;
      cg.emit(Instruction::I32Const(1));
      cg.emit(Instruction::Return);
    }
    cg.emit(Instruction::End);
    cg.block_depth -= 1;
  }

  // List (DESC_LIST_SCALAR = 2, DESC_LIST_HEAP = 3)
  cg.emit(Instruction::LocalGet(desc_a));
  cg.emit(Instruction::I32Const(DESC_LIST_SCALAR));
  cg.emit(Instruction::I32Eq);
  cg.emit(Instruction::LocalGet(desc_a));
  cg.emit(Instruction::I32Const(DESC_LIST_HEAP));
  cg.emit(Instruction::I32Eq);
  cg.emit(Instruction::I32Or);
  cg.emit(Instruction::If(BlockType::Empty));
  cg.block_depth += 1;
  {
    let len = cg.alloc_local(ValType::I32);
    cg.emit(Instruction::LocalGet(a_local));
    cg.emit(Instruction::I32Load(mem_i32(8)));
    cg.emit(Instruction::LocalTee(len));
    cg.emit(Instruction::LocalGet(b_local));
    cg.emit(Instruction::I32Load(mem_i32(8)));
    cg.emit(Instruction::I32Ne);
    cg.emit(Instruction::If(BlockType::Empty));
    cg.block_depth += 1;
    cg.emit(Instruction::I32Const(0));
    cg.emit(Instruction::Return);
    cg.emit(Instruction::End);
    cg.block_depth -= 1;

    let i_tmp = cg.alloc_local(ValType::I32);
    cg.emit(Instruction::I32Const(0));
    cg.emit(Instruction::LocalSet(i_tmp));
    cg.emit(Instruction::Block(BlockType::Empty));
    cg.emit(Instruction::Loop(BlockType::Empty));
    cg.block_depth += 2;
    {
      cg.emit(Instruction::LocalGet(i_tmp));
      cg.emit(Instruction::LocalGet(len));
      cg.emit(Instruction::I32GeU);
      cg.emit(Instruction::BrIf(1));

      let off = cg.alloc_local(ValType::I32);
      cg.emit(Instruction::LocalGet(i_tmp));
      cg.emit(Instruction::I32Const(3));
      cg.emit(Instruction::I32Shl);
      cg.emit(Instruction::LocalSet(off));

      cg.emit(Instruction::LocalGet(desc_a));
      cg.emit(Instruction::I32Const(DESC_LIST_HEAP));
      cg.emit(Instruction::I32Eq);
      cg.emit(Instruction::If(BlockType::Result(ValType::I32)));
      cg.block_depth += 1;
      {
        cg.emit(Instruction::LocalGet(a_local));
        cg.emit(Instruction::LocalGet(off));
        cg.emit(Instruction::I32Add);
        cg.emit(Instruction::I32Load(mem_i32(16)));
        cg.emit(Instruction::LocalGet(b_local));
        cg.emit(Instruction::LocalGet(off));
        cg.emit(Instruction::I32Add);
        cg.emit(Instruction::I32Load(mem_i32(16)));
        cg.emit(Instruction::Call(FN_DISPATCH_EQ_BORROW));
      }
      cg.emit(Instruction::Else);
      {
        cg.emit(Instruction::LocalGet(a_local));
        cg.emit(Instruction::LocalGet(off));
        cg.emit(Instruction::I32Add);
        cg.emit(Instruction::F64Load(mem_f64(16)));
        cg.emit(Instruction::LocalGet(b_local));
        cg.emit(Instruction::LocalGet(off));
        cg.emit(Instruction::I32Add);
        cg.emit(Instruction::F64Load(mem_f64(16)));
        cg.emit(Instruction::F64Eq);
      }
      cg.emit(Instruction::End);
      cg.block_depth -= 1;

      cg.emit(Instruction::I32Eqz);
      cg.emit(Instruction::If(BlockType::Empty));
      cg.block_depth += 1;
      cg.emit(Instruction::I32Const(0));
      cg.emit(Instruction::Return);
      cg.emit(Instruction::End);
      cg.block_depth -= 1;

      emit_cg_inc_i32(&mut cg, i_tmp);
      cg.emit(Instruction::Br(0));
    }
    cg.emit(Instruction::End);
    cg.emit(Instruction::End);
    cg.block_depth -= 2;
    cg.emit(Instruction::I32Const(1));
    cg.emit(Instruction::Return);
  }
  cg.emit(Instruction::End);
  cg.block_depth -= 1;

  // Set (DESC_SET_SCALAR = 4, DESC_SET_HEAP = 5): order-independent equality
  cg.emit(Instruction::LocalGet(desc_a));
  cg.emit(Instruction::I32Const(DESC_SET_SCALAR));
  cg.emit(Instruction::I32Eq);
  cg.emit(Instruction::LocalGet(desc_a));
  cg.emit(Instruction::I32Const(DESC_SET_HEAP));
  cg.emit(Instruction::I32Eq);
  cg.emit(Instruction::I32Or);
  cg.emit(Instruction::If(BlockType::Empty));
  cg.block_depth += 1;
  {
    let len = cg.alloc_local(ValType::I32);
    cg.emit(Instruction::LocalGet(a_local));
    cg.emit(Instruction::I32Load(mem_i32(8)));
    cg.emit(Instruction::LocalTee(len));
    cg.emit(Instruction::LocalGet(b_local));
    cg.emit(Instruction::I32Load(mem_i32(8)));
    cg.emit(Instruction::I32Ne);
    cg.emit(Instruction::If(BlockType::Empty));
    cg.block_depth += 1;
    cg.emit(Instruction::I32Const(0));
    cg.emit(Instruction::Return);
    cg.emit(Instruction::End);
    cg.block_depth -= 1;

    let i_tmp = cg.alloc_local(ValType::I32);
    let j_tmp = cg.alloc_local(ValType::I32);
    let found = cg.alloc_local(ValType::I32);
    cg.emit(Instruction::I32Const(0));
    cg.emit(Instruction::LocalSet(i_tmp));
    cg.emit(Instruction::Block(BlockType::Empty));
    cg.emit(Instruction::Loop(BlockType::Empty));
    cg.block_depth += 2;
    {
      cg.emit(Instruction::LocalGet(i_tmp));
      cg.emit(Instruction::LocalGet(len));
      cg.emit(Instruction::I32GeU);
      cg.emit(Instruction::BrIf(1));

      cg.emit(Instruction::I32Const(0));
      cg.emit(Instruction::LocalSet(found));
      cg.emit(Instruction::I32Const(0));
      cg.emit(Instruction::LocalSet(j_tmp));
      cg.emit(Instruction::Block(BlockType::Empty));
      cg.emit(Instruction::Loop(BlockType::Empty));
      cg.block_depth += 2;
      {
        cg.emit(Instruction::LocalGet(j_tmp));
        cg.emit(Instruction::LocalGet(len));
        cg.emit(Instruction::I32GeU);
        cg.emit(Instruction::BrIf(1));

        cg.emit(Instruction::LocalGet(desc_a));
        cg.emit(Instruction::I32Const(DESC_SET_HEAP));
        cg.emit(Instruction::I32Eq);
        cg.emit(Instruction::If(BlockType::Result(ValType::I32)));
        cg.block_depth += 1;
        {
          cg.emit(Instruction::LocalGet(a_local));
          cg.emit(Instruction::LocalGet(i_tmp));
          cg.emit(Instruction::I32Const(3));
          cg.emit(Instruction::I32Shl);
          cg.emit(Instruction::I32Add);
          cg.emit(Instruction::I32Load(mem_i32(16)));
          cg.emit(Instruction::LocalGet(b_local));
          cg.emit(Instruction::LocalGet(j_tmp));
          cg.emit(Instruction::I32Const(3));
          cg.emit(Instruction::I32Shl);
          cg.emit(Instruction::I32Add);
          cg.emit(Instruction::I32Load(mem_i32(16)));
          cg.emit(Instruction::Call(FN_DISPATCH_EQ_BORROW));
        }
        cg.emit(Instruction::Else);
        {
          cg.emit(Instruction::LocalGet(a_local));
          cg.emit(Instruction::LocalGet(i_tmp));
          cg.emit(Instruction::I32Const(3));
          cg.emit(Instruction::I32Shl);
          cg.emit(Instruction::I32Add);
          cg.emit(Instruction::F64Load(mem_f64(16)));
          cg.emit(Instruction::LocalGet(b_local));
          cg.emit(Instruction::LocalGet(j_tmp));
          cg.emit(Instruction::I32Const(3));
          cg.emit(Instruction::I32Shl);
          cg.emit(Instruction::I32Add);
          cg.emit(Instruction::F64Load(mem_f64(16)));
          cg.emit(Instruction::F64Eq);
        }
        cg.emit(Instruction::End);
        cg.block_depth -= 1;

        cg.emit(Instruction::If(BlockType::Empty));
        cg.block_depth += 1;
        cg.emit(Instruction::I32Const(1));
        cg.emit(Instruction::LocalSet(found));
        cg.emit(Instruction::Br(2));
        cg.emit(Instruction::End);
        cg.block_depth -= 1;

        emit_cg_inc_i32(&mut cg, j_tmp);
        cg.emit(Instruction::Br(0));
      }
      cg.emit(Instruction::End);
      cg.emit(Instruction::End);
      cg.block_depth -= 2;

      cg.emit(Instruction::LocalGet(found));
      cg.emit(Instruction::I32Eqz);
      cg.emit(Instruction::If(BlockType::Empty));
      cg.block_depth += 1;
      cg.emit(Instruction::I32Const(0));
      cg.emit(Instruction::Return);
      cg.emit(Instruction::End);
      cg.block_depth -= 1;

      emit_cg_inc_i32(&mut cg, i_tmp);
      cg.emit(Instruction::Br(0));
    }
    cg.emit(Instruction::End);
    cg.emit(Instruction::End);
    cg.block_depth -= 2;
    cg.emit(Instruction::I32Const(1));
    cg.emit(Instruction::Return);
  }
  cg.emit(Instruction::End);
  cg.block_depth -= 1;

  // Map (DESC_MAP_SS..HH = 6..9): order-independent key/value equality
  cg.emit(Instruction::LocalGet(desc_a));
  cg.emit(Instruction::I32Const(DESC_MAP_SS));
  cg.emit(Instruction::I32GeU);
  cg.emit(Instruction::LocalGet(desc_a));
  cg.emit(Instruction::I32Const(DESC_MAP_HH));
  cg.emit(Instruction::I32LeU);
  cg.emit(Instruction::I32And);
  cg.emit(Instruction::If(BlockType::Empty));
  cg.block_depth += 1;
  {
    let len = cg.alloc_local(ValType::I32);
    cg.emit(Instruction::LocalGet(a_local));
    cg.emit(Instruction::I32Load(mem_i32(8)));
    cg.emit(Instruction::LocalTee(len));
    cg.emit(Instruction::LocalGet(b_local));
    cg.emit(Instruction::I32Load(mem_i32(8)));
    cg.emit(Instruction::I32Ne);
    cg.emit(Instruction::If(BlockType::Empty));
    cg.block_depth += 1;
    cg.emit(Instruction::I32Const(0));
    cg.emit(Instruction::Return);
    cg.emit(Instruction::End);
    cg.block_depth -= 1;

    let k_heap = cg.alloc_local(ValType::I32);
    let v_heap = cg.alloc_local(ValType::I32);
    cg.emit(Instruction::LocalGet(desc_a));
    cg.emit(Instruction::I32Const(DESC_MAP_HS));
    cg.emit(Instruction::I32GeU);
    cg.emit(Instruction::LocalSet(k_heap));
    cg.emit(Instruction::LocalGet(desc_a));
    cg.emit(Instruction::I32Const(DESC_MAP_SH));
    cg.emit(Instruction::I32Eq);
    cg.emit(Instruction::LocalGet(desc_a));
    cg.emit(Instruction::I32Const(DESC_MAP_HH));
    cg.emit(Instruction::I32Eq);
    cg.emit(Instruction::I32Or);
    cg.emit(Instruction::LocalSet(v_heap));

    let i_tmp = cg.alloc_local(ValType::I32);
    let j_tmp = cg.alloc_local(ValType::I32);
    let matched = cg.alloc_local(ValType::I32);
    let ea = cg.alloc_local(ValType::I32);
    let eb = cg.alloc_local(ValType::I32);
    cg.emit(Instruction::I32Const(0));
    cg.emit(Instruction::LocalSet(i_tmp));
    cg.emit(Instruction::Block(BlockType::Empty));
    cg.emit(Instruction::Loop(BlockType::Empty));
    cg.block_depth += 2;
    {
      cg.emit(Instruction::LocalGet(i_tmp));
      cg.emit(Instruction::LocalGet(len));
      cg.emit(Instruction::I32GeU);
      cg.emit(Instruction::BrIf(1));

      cg.emit(Instruction::LocalGet(a_local));
      cg.emit(Instruction::LocalGet(i_tmp));
      cg.emit(Instruction::I32Const(4));
      cg.emit(Instruction::I32Shl);
      cg.emit(Instruction::I32Add);
      cg.emit(Instruction::LocalSet(ea));

      cg.emit(Instruction::I32Const(0));
      cg.emit(Instruction::LocalSet(matched));
      cg.emit(Instruction::I32Const(0));
      cg.emit(Instruction::LocalSet(j_tmp));
      cg.emit(Instruction::Block(BlockType::Empty));
      cg.emit(Instruction::Loop(BlockType::Empty));
      cg.block_depth += 2;
      {
        cg.emit(Instruction::LocalGet(j_tmp));
        cg.emit(Instruction::LocalGet(len));
        cg.emit(Instruction::I32GeU);
        cg.emit(Instruction::BrIf(1));

        cg.emit(Instruction::LocalGet(b_local));
        cg.emit(Instruction::LocalGet(j_tmp));
        cg.emit(Instruction::I32Const(4));
        cg.emit(Instruction::I32Shl);
        cg.emit(Instruction::I32Add);
        cg.emit(Instruction::LocalSet(eb));

        cg.emit(Instruction::LocalGet(k_heap));
        cg.emit(Instruction::If(BlockType::Result(ValType::I32)));
        cg.block_depth += 1;
        cg.emit(Instruction::LocalGet(ea));
        cg.emit(Instruction::I32Load(mem_i32(16)));
        cg.emit(Instruction::LocalGet(eb));
        cg.emit(Instruction::I32Load(mem_i32(16)));
        cg.emit(Instruction::Call(FN_DISPATCH_EQ_BORROW));
        cg.emit(Instruction::Else);
        cg.emit(Instruction::LocalGet(ea));
        cg.emit(Instruction::F64Load(mem_f64(16)));
        cg.emit(Instruction::LocalGet(eb));
        cg.emit(Instruction::F64Load(mem_f64(16)));
        cg.emit(Instruction::F64Eq);
        cg.emit(Instruction::End);
        cg.block_depth -= 1;

        cg.emit(Instruction::If(BlockType::Empty));
        cg.block_depth += 1;
        {
          cg.emit(Instruction::LocalGet(v_heap));
          cg.emit(Instruction::If(BlockType::Result(ValType::I32)));
          cg.block_depth += 1;
          cg.emit(Instruction::LocalGet(ea));
          cg.emit(Instruction::I32Load(mem_i32(24)));
          cg.emit(Instruction::LocalGet(eb));
          cg.emit(Instruction::I32Load(mem_i32(24)));
          cg.emit(Instruction::Call(FN_DISPATCH_EQ_BORROW));
          cg.emit(Instruction::Else);
          cg.emit(Instruction::LocalGet(ea));
          cg.emit(Instruction::F64Load(mem_f64(24)));
          cg.emit(Instruction::LocalGet(eb));
          cg.emit(Instruction::F64Load(mem_f64(24)));
          cg.emit(Instruction::F64Eq);
          cg.emit(Instruction::End);
          cg.block_depth -= 1;
          cg.emit(Instruction::LocalSet(matched));
          cg.emit(Instruction::Br(2));
        }
        cg.emit(Instruction::End);
        cg.block_depth -= 1;

        emit_cg_inc_i32(&mut cg, j_tmp);
        cg.emit(Instruction::Br(0));
      }
      cg.emit(Instruction::End);
      cg.emit(Instruction::End);
      cg.block_depth -= 2;

      cg.emit(Instruction::LocalGet(matched));
      cg.emit(Instruction::I32Eqz);
      cg.emit(Instruction::If(BlockType::Empty));
      cg.block_depth += 1;
      cg.emit(Instruction::I32Const(0));
      cg.emit(Instruction::Return);
      cg.emit(Instruction::End);
      cg.block_depth -= 1;

      emit_cg_inc_i32(&mut cg, i_tmp);
      cg.emit(Instruction::Br(0));
    }
    cg.emit(Instruction::End);
    cg.emit(Instruction::End);
    cg.block_depth -= 2;
    cg.emit(Instruction::I32Const(1));
    cg.emit(Instruction::Return);
  }
  cg.emit(Instruction::End);
  cg.block_depth -= 1;

  // Nominal Structs (and heterogeneous Tuples)
  for layout in &env.registry.structs {
    cg.emit(Instruction::LocalGet(desc_a));
    cg.emit(Instruction::I32Const(layout.desc_id));
    cg.emit(Instruction::I32Eq);
    cg.emit(Instruction::If(BlockType::Empty));
    cg.block_depth += 1;
    if env.component.is_resource_desc(layout.desc_id) {
      cg.emit(Instruction::LocalGet(a_local));
      cg.emit(Instruction::LocalGet(b_local));
      cg.emit(Instruction::I32Eq);
      cg.emit(Instruction::Return);
      cg.emit(Instruction::End);
      cg.block_depth -= 1;
      continue;
    }
    for (i, field) in layout.fields.iter().enumerate() {
      let offset = layout.field_offset(i);
      let fa = cg.alloc_local(field.val_type);
      cg.emit(Instruction::LocalGet(a_local));
      cg.emit_load_slot(offset, field.val_type);
      cg.emit(Instruction::LocalSet(fa));

      let fb = cg.alloc_local(field.val_type);
      cg.emit(Instruction::LocalGet(b_local));
      cg.emit_load_slot(offset, field.val_type);
      cg.emit(Instruction::LocalSet(fb));

      if field.ownership.is_heap_managed() && field.val_type == ValType::I32 {
        cg.emit(Instruction::LocalGet(fa));
        cg.emit(Instruction::LocalGet(fb));
        cg.emit(Instruction::Call(FN_DISPATCH_EQ_BORROW));
      } else {
        cg.emit_borrowed_equals(field.ty.as_ref(), fa, fb, 0)?;
      }
      cg.emit(Instruction::I32Eqz);
      cg.emit(Instruction::If(BlockType::Empty));
      cg.block_depth += 1;
      cg.emit(Instruction::I32Const(0));
      cg.emit(Instruction::Return);
      cg.emit(Instruction::End);
      cg.block_depth -= 1;
    }
    cg.emit(Instruction::I32Const(1));
    cg.emit(Instruction::Return);
    cg.emit(Instruction::End);
    cg.block_depth -= 1;
  }

  // Nominal Enums (Option, Result, recursive ADTs, etc.)
  for layout in &env.registry.enums {
    cg.emit(Instruction::LocalGet(desc_a));
    cg.emit(Instruction::I32Const(layout.desc_id));
    cg.emit(Instruction::I32Eq);
    cg.emit(Instruction::If(BlockType::Empty));
    cg.block_depth += 1;
    let tag_a = cg.alloc_local(ValType::I32);
    cg.emit(Instruction::LocalGet(a_local));
    cg.emit(Instruction::I32Load(mem_i32(8)));
    cg.emit(Instruction::LocalTee(tag_a));
    cg.emit(Instruction::LocalGet(b_local));
    cg.emit(Instruction::I32Load(mem_i32(8)));
    cg.emit(Instruction::I32Ne);
    cg.emit(Instruction::If(BlockType::Empty));
    cg.block_depth += 1;
    cg.emit(Instruction::I32Const(0));
    cg.emit(Instruction::Return);
    cg.emit(Instruction::End);
    cg.block_depth -= 1;

    for (v_idx, variant) in layout.variants.iter().enumerate() {
      if variant.payloads.is_empty() {
        continue;
      }
      cg.emit(Instruction::LocalGet(tag_a));
      cg.emit(Instruction::I32Const(v_idx as i32));
      cg.emit(Instruction::I32Eq);
      cg.emit(Instruction::If(BlockType::Empty));
      cg.block_depth += 1;
      for (p_idx, &(p_val_ty, p_own)) in variant.payloads.iter().enumerate() {
        let offset = EnumLayout::payload_offset(p_idx);
        let pa = cg.alloc_local(p_val_ty);
        cg.emit(Instruction::LocalGet(a_local));
        cg.emit_load_slot(offset, p_val_ty);
        cg.emit(Instruction::LocalSet(pa));

        let pb = cg.alloc_local(p_val_ty);
        cg.emit(Instruction::LocalGet(b_local));
        cg.emit_load_slot(offset, p_val_ty);
        cg.emit(Instruction::LocalSet(pb));

        if p_own.is_heap_managed() && p_val_ty == ValType::I32 {
          cg.emit(Instruction::LocalGet(pa));
          cg.emit(Instruction::LocalGet(pb));
          cg.emit(Instruction::Call(FN_DISPATCH_EQ_BORROW));
        } else {
          cg.emit_borrowed_equals(variant.payload_types[p_idx].as_ref(), pa, pb, 0)?;
        }
        cg.emit(Instruction::I32Eqz);
        cg.emit(Instruction::If(BlockType::Empty));
        cg.block_depth += 1;
        cg.emit(Instruction::I32Const(0));
        cg.emit(Instruction::Return);
        cg.emit(Instruction::End);
        cg.block_depth -= 1;
      }
      cg.emit(Instruction::I32Const(1));
      cg.emit(Instruction::Return);
      cg.emit(Instruction::End);
      cg.block_depth -= 1;
    }
    cg.emit(Instruction::I32Const(1));
    cg.emit(Instruction::Return);
    cg.emit(Instruction::End);
    cg.block_depth -= 1;
  }

  cg.emit(Instruction::LocalGet(a_local));
  cg.emit(Instruction::LocalGet(b_local));
  cg.emit(Instruction::I32Eq);
  Ok(cg.finish())
}
