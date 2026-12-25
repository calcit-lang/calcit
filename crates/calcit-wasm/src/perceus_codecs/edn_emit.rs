//! Cirru EDN formatters.

use std::collections::HashMap;
use std::sync::Arc;

use calcit_core::calcit::CalcitTypeAnnotation;
use cirru_edn::EdnTag;
use wasm_encoder::{BlockType, Function, Ieee64, Instruction, TypeSection, ValType};

use crate::perceus_codegen::{
  CompileEnv, DESC_ANY, DESC_BUFFER, DESC_LIST_HEAP, DESC_LIST_SCALAR, DESC_MAP_HH, DESC_MAP_SS, DESC_SET_HEAP, DESC_SET_SCALAR,
  DESC_STRING, DESC_SYMBOL, EnumLayout, FN_ALLOC, FN_FREE, PerceusCodegenError, StructLayout, TypeRegistry, extract_applied_type_args,
  extract_list_elem_type, extract_map_kv_types, extract_set_elem_type, mem_f64, mem_i32, mem_u8, resolve_union_def,
  unwrap_schema_alias, wasm_val_type,
};

use super::{CodecModulePlan, EdnFormatSpec, emit_push_rodata_lit, is_nominal_named};

fn lookup_edn_fmt_fn(
  plan: &CodecModulePlan,
  registry: &TypeRegistry,
  ty: &CalcitTypeAnnotation,
  schema_directed: bool,
) -> Result<u32, PerceusCodegenError> {
  let norm = unwrap_schema_alias(ty).unwrap_or_else(|| Arc::new(ty.clone()));
  let bk = registry
    .monomorphized_type_key(norm.as_ref(), 0)
    .ok_or_else(|| PerceusCodegenError::new("$edn_fmt", format!("missing key for `{norm:?}`")))?;
  let prefix = if schema_directed { "edn_as" } else { "edn" };
  let fk = format!("{prefix}:{bk}");
  plan
    .edn_formatters
    .get(&fk)
    .map(|s| s.fn_idx)
    .ok_or_else(|| PerceusCodegenError::new("$edn_fmt", format!("missing formatter `{fk}`")))
}

fn emit_schema_leaf_do_prefix(f: &mut Function, plan: &CodecModulePlan, env: &CompileEnv<'_>, schema_directed: bool) {
  if schema_directed {
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::If(BlockType::Empty));
    emit_push_rodata_lit(f, env.registry, plan.fn_sb_push_bytes, 0, b"do ");
    f.instruction(&Instruction::End);
  }
}

/// `$edn_fmt_ev(sb: i32, ev_ptr: i32, nested: i32)`
pub(super) fn build_fn_edn_fmt_ev(plan: &CodecModulePlan, env: &CompileEnv<'_>) -> Result<Function, PerceusCodegenError> {
  let ev_ty = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/EdnValue"), Arc::new(Vec::new()));
  let layout = env
    .registry
    .lookup_enum_spec(None, &ev_ty, None)
    .ok_or_else(|| PerceusCodegenError::new("$edn_fmt_ev", "missing EdnValue layout"))?;
  let v_nil = layout.resolve_variant_index(&EdnTag::new("nil"), None).unwrap_or(0) as i32;
  let v_bool = layout.resolve_variant_index(&EdnTag::new("bool"), None).unwrap_or(1) as i32;
  let v_num = layout.resolve_variant_index(&EdnTag::new("number"), None).unwrap_or(2) as i32;
  let v_str = layout.resolve_variant_index(&EdnTag::new("string"), None).unwrap_or(3) as i32;
  let v_sym = layout.resolve_variant_index(&EdnTag::new("symbol"), None).unwrap_or(4) as i32;
  let v_tag = layout.resolve_variant_index(&EdnTag::new("tag"), None).unwrap_or(5) as i32;
  let v_list = layout.resolve_variant_index(&EdnTag::new("list"), None).unwrap_or(6) as i32;
  let v_set = layout.resolve_variant_index(&EdnTag::new("set"), None).unwrap_or(7) as i32;

  // Params: 0=sb, 1=ev, 2=flags (`bit 0` = nested, `bit 2` = schema-directed finite check)
  // Locals: 3=tag, 4=p, 5=len, 6=i, 7=num_f64
  let mut f = Function::new([(4, ValType::I32), (1, ValType::F64)]);

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalSet(3));

  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Const(v_nil));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"nil");
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Const(v_bool));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::If(BlockType::Empty));
  emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"true");
  f.instruction(&Instruction::Else);
  emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"false");
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Const(v_num));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::F64Load(mem_f64(16)));
    f.instruction(&Instruction::LocalSet(7));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::F64Abs);
      f.instruction(&Instruction::F64Const(Ieee64::from(f64::INFINITY)));
      f.instruction(&Instruction::F64Lt);
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::Unreachable);
      f.instruction(&Instruction::End);
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::Call(plan.fn_sb_push_edn_f64));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  for (vt_idx, prefix) in [(v_str, b'|'), (v_sym, b'\''), (v_tag, b':')] {
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(vt_idx));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Load(mem_i32(16)));
      f.instruction(&Instruction::LocalSet(4));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Const(12));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::I32Const(prefix as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_cirru_token));
      f.instruction(&Instruction::Return);
    }
    f.instruction(&Instruction::End);
  }

  for (vt_idx, head) in [(v_list, b"[]".as_slice()), (v_set, b"#{}".as_slice())] {
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(vt_idx));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32And);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b'(' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      f.instruction(&Instruction::End);

      emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, head);

      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Load(mem_i32(16)));
      f.instruction(&Instruction::LocalTee(4));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(5));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::LocalSet(6));
      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b' ' as i32));
        f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Const(3));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(16)));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Or);
        f.instruction(&Instruction::Call(plan.fn_edn_fmt_ev));

        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(6));
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32And);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b')' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::Return);
    }
    f.instruction(&Instruction::End);
  }

  // :map
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(b'(' as i32));
  f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
  f.instruction(&Instruction::End);

  emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"{}");

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::LocalTee(4));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalSet(5));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(6));
  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(b' ' as i32));
    f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(b'(' as i32));
    f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load(mem_i32(16)));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::Call(plan.fn_edn_fmt_ev));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(b' ' as i32));
    f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load(mem_i32(24)));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::Call(plan.fn_edn_fmt_ev));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(b')' as i32));
    f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(6));
    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(b')' as i32));
  f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::End);
  Ok(f)
}

pub(super) fn build_fn_edn_formatter(
  plan: &CodecModulePlan,
  spec: &EdnFormatSpec,
  env: &CompileEnv<'_>,
  _type_sec: &mut TypeSection,
  _sig_cache: &mut HashMap<(Vec<ValType>, Vec<ValType>), u32>,
) -> Result<Function, PerceusCodegenError> {
  let ty = spec.ty.as_ref();
  // Params: 0=sb(i32), 1=val(vt), 2=nested(i32)
  // Locals: 3=i, 4=len, 5=tmp/idx_buf, 6=j, 7=cur_idx, 8=prev_idx, 9=cmp_a, 10=cmp_b, 11=cmp_k, 12=cmp_min, 13=cmp_gt
  let extra_i32_locals = if extract_map_kv_types(ty).is_some() { 11 } else { 3 };
  let mut f = Function::new([(extra_i32_locals, ValType::I32)]);

  let sd = spec.schema_directed;
  if is_nominal_named(ty, "EdnValue") {
    if sd {
      let ev_ty = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/EdnValue"), Arc::new(Vec::new()));
      let layout = env
        .registry
        .lookup_enum_spec(None, &ev_ty, None)
        .ok_or_else(|| PerceusCodegenError::new("$edn_fmt", "missing EdnValue layout"))?;
      let v_list = layout.resolve_variant_index(&EdnTag::new("list"), None).unwrap_or(6) as i32;
      let v_set = layout.resolve_variant_index(&EdnTag::new("set"), None).unwrap_or(7) as i32;
      let v_map = layout.resolve_variant_index(&EdnTag::new("map"), None).unwrap_or(8) as i32;
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalTee(3));
        f.instruction(&Instruction::I32Const(v_list));
        f.instruction(&Instruction::I32Ne);
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Const(v_set));
        f.instruction(&Instruction::I32Ne);
        f.instruction(&Instruction::I32And);
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Const(v_map));
        f.instruction(&Instruction::I32Ne);
        f.instruction(&Instruction::I32And);
        f.instruction(&Instruction::If(BlockType::Empty));
        emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"do ");
        f.instruction(&Instruction::End);
      }
      f.instruction(&Instruction::End);
    }
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::LocalGet(2));
    if sd {
      f.instruction(&Instruction::I32Const(4));
      f.instruction(&Instruction::I32Or);
    }
    f.instruction(&Instruction::Call(plan.fn_edn_fmt_ev));
    f.instruction(&Instruction::End);
    return Ok(f);
  }

  if sd && ty.is_option_type() {
    let inner = extract_applied_type_args(ty)
      .into_iter()
      .next()
      .ok_or_else(|| PerceusCodegenError::new("$edn_fmt", "Option requires 1 type argument"))?;
    let layout = env
      .registry
      .lookup_enum_spec(None, ty, None)
      .ok_or_else(|| PerceusCodegenError::new("$edn_fmt", "missing Option layout"))?;
    let none_idx = layout.resolve_variant_index(&EdnTag::new("none"), None).unwrap_or(1) as i32;
    let inner_vt = wasm_val_type(inner.as_ref());
    let inner_fn = lookup_edn_fmt_fn(plan, env.registry, inner.as_ref(), true)?;
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::I32Const(none_idx));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    emit_schema_leaf_do_prefix(&mut f, plan, env, true);
    emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"nil");
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(1));
    match inner_vt {
      ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(16))),
      _ => f.instruction(&Instruction::I32Load(mem_i32(16))),
    };
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::Call(inner_fn));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);
    return Ok(f);
  }

  match ty {
    CalcitTypeAnnotation::Never => {
      f.instruction(&Instruction::Unreachable);
    }
    CalcitTypeAnnotation::Nullable(inner) => {
      let opt_ty = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![inner.clone()]));
      let layout = env
        .registry
        .lookup_enum_spec(None, &opt_ty, None)
        .ok_or_else(|| PerceusCodegenError::new("$edn_fmt", format!("missing Option layout for Nullable({inner:?})")))?;
      let none_idx = layout.resolve_variant_index(&EdnTag::new("none"), None).unwrap_or(0) as i32;
      let inner_vt = wasm_val_type(inner.as_ref());
      let inner_fn = lookup_edn_fmt_fn(plan, env.registry, inner.as_ref(), sd)?;
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::I32Const(none_idx));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::If(BlockType::Empty));
      emit_schema_leaf_do_prefix(&mut f, plan, env, sd);
      emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"nil");
      f.instruction(&Instruction::Else);
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(1));
      match inner_vt {
        ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(16))),
        _ => f.instruction(&Instruction::I32Load(mem_i32(16))),
      };
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::Call(inner_fn));
      f.instruction(&Instruction::End);
    }
    CalcitTypeAnnotation::Nil
    | CalcitTypeAnnotation::EnumDef(_)
    | CalcitTypeAnnotation::StructDef(_)
    | CalcitTypeAnnotation::TraitDef(_)
    | CalcitTypeAnnotation::ImplDef(_)
    | CalcitTypeAnnotation::OpenFamily(_) => {
      emit_schema_leaf_do_prefix(&mut f, plan, env, sd);
      emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"nil");
    }
    _ if resolve_union_def(ty).is_some() => {
      let union_def = resolve_union_def(ty).unwrap();
      if let Ok(members) = union_def.checked_members() {
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Load(mem_i32(4)));
        f.instruction(&Instruction::I32Const(0xFFFF));
        f.instruction(&Instruction::I32And);
        f.instruction(&Instruction::LocalSet(3));

        // 1. Scalar union members boxed inside `DESC_ANY` (`+8 = type_tag_id`, `+16 = payload`).
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Const(DESC_ANY));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::I32Load(mem_i32(8)));
          f.instruction(&Instruction::LocalSet(4));
          for member in &members {
            let scalar_key = match member.kind {
              calcit_core::calcit::UnionMemberKind::Number => Some("number"),
              calcit_core::calcit::UnionMemberKind::Bool => Some("bool"),
              calcit_core::calcit::UnionMemberKind::Tag => Some("tag"),
              _ => None,
            };
            if let Some(key) = scalar_key
              && let Some(&tid) = env.registry.any_type_ids.get(key)
            {
              let m_fn = lookup_edn_fmt_fn(plan, env.registry, member.annotation.as_ref(), sd)?;
              let m_vt = wasm_val_type(member.annotation.as_ref());
              f.instruction(&Instruction::LocalGet(4));
              f.instruction(&Instruction::I32Const(tid));
              f.instruction(&Instruction::I32Eq);
              f.instruction(&Instruction::If(BlockType::Empty));
              f.instruction(&Instruction::LocalGet(0));
              f.instruction(&Instruction::LocalGet(1));
              match m_vt {
                ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(16))),
                _ => f.instruction(&Instruction::I32Load(mem_i32(16))),
              };
              f.instruction(&Instruction::LocalGet(2));
              f.instruction(&Instruction::Call(m_fn));
              f.instruction(&Instruction::Return);
              f.instruction(&Instruction::End);
            }
          }
        }
        f.instruction(&Instruction::End);

        // 2. Direct heap-managed union members dispatched by heap descriptor ID.
        for member in &members {
          let emitted_cond = match member.kind {
            calcit_core::calcit::UnionMemberKind::String => {
              f.instruction(&Instruction::LocalGet(3));
              f.instruction(&Instruction::I32Const(DESC_STRING));
              f.instruction(&Instruction::I32Eq);
              true
            }
            calcit_core::calcit::UnionMemberKind::Symbol => {
              f.instruction(&Instruction::LocalGet(3));
              f.instruction(&Instruction::I32Const(DESC_SYMBOL));
              f.instruction(&Instruction::I32Eq);
              true
            }
            calcit_core::calcit::UnionMemberKind::Buffer => {
              f.instruction(&Instruction::LocalGet(3));
              f.instruction(&Instruction::I32Const(DESC_BUFFER));
              f.instruction(&Instruction::I32Eq);
              true
            }
            calcit_core::calcit::UnionMemberKind::List => {
              f.instruction(&Instruction::LocalGet(3));
              f.instruction(&Instruction::I32Const(DESC_LIST_SCALAR));
              f.instruction(&Instruction::I32GeU);
              f.instruction(&Instruction::LocalGet(3));
              f.instruction(&Instruction::I32Const(DESC_LIST_HEAP));
              f.instruction(&Instruction::I32LeU);
              f.instruction(&Instruction::I32And);
              true
            }
            calcit_core::calcit::UnionMemberKind::Set => {
              f.instruction(&Instruction::LocalGet(3));
              f.instruction(&Instruction::I32Const(DESC_SET_SCALAR));
              f.instruction(&Instruction::I32GeU);
              f.instruction(&Instruction::LocalGet(3));
              f.instruction(&Instruction::I32Const(DESC_SET_HEAP));
              f.instruction(&Instruction::I32LeU);
              f.instruction(&Instruction::I32And);
              true
            }
            calcit_core::calcit::UnionMemberKind::Map => {
              f.instruction(&Instruction::LocalGet(3));
              f.instruction(&Instruction::I32Const(DESC_MAP_SS));
              f.instruction(&Instruction::I32GeU);
              f.instruction(&Instruction::LocalGet(3));
              f.instruction(&Instruction::I32Const(DESC_MAP_HH));
              f.instruction(&Instruction::I32LeU);
              f.instruction(&Instruction::I32And);
              true
            }
            calcit_core::calcit::UnionMemberKind::Struct(_) => {
              if let Some(s) = env.registry.lookup_struct_spec(None, member.annotation.as_ref(), None) {
                f.instruction(&Instruction::LocalGet(3));
                f.instruction(&Instruction::I32Const(s.desc_id));
                f.instruction(&Instruction::I32Eq);
                true
              } else {
                false
              }
            }
            calcit_core::calcit::UnionMemberKind::Enum(_) => {
              if let Some(e) = env.registry.lookup_enum_spec(None, member.annotation.as_ref(), None) {
                f.instruction(&Instruction::LocalGet(3));
                f.instruction(&Instruction::I32Const(e.desc_id));
                f.instruction(&Instruction::I32Eq);
                true
              } else {
                false
              }
            }
            _ => false,
          };
          if emitted_cond {
            let m_fn = lookup_edn_fmt_fn(plan, env.registry, member.annotation.as_ref(), sd)?;
            f.instruction(&Instruction::If(BlockType::Empty));
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::Call(m_fn));
            f.instruction(&Instruction::Return);
            f.instruction(&Instruction::End);
          }
        }
      }
      emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"nil");
    }
    CalcitTypeAnnotation::Unit => {
      emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"&unit");
    }
    CalcitTypeAnnotation::Bool => {
      emit_schema_leaf_do_prefix(&mut f, plan, env, sd);
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::If(BlockType::Empty));
      emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"true");
      f.instruction(&Instruction::Else);
      emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"false");
      f.instruction(&Instruction::End);
    }
    CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_) => {
      if sd {
        // Reject NaN / +-Infinity in schema-directed format-cirru-edn-as, matching Native and JS.
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::F64Abs);
        f.instruction(&Instruction::F64Const(Ieee64::from(f64::INFINITY)));
        f.instruction(&Instruction::F64Lt);
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::Unreachable);
        f.instruction(&Instruction::End);
        emit_schema_leaf_do_prefix(&mut f, plan, env, true);
      }
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::Call(plan.fn_sb_push_edn_f64));
    }
    CalcitTypeAnnotation::String => {
      emit_schema_leaf_do_prefix(&mut f, plan, env, sd);
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32And);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(12));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::Call(plan.fn_sb_push_display_str));
      }
      f.instruction(&Instruction::Else);
      {
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(12));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::I32Const(b'|' as i32));
        f.instruction(&Instruction::Call(plan.fn_sb_push_cirru_token));
      }
      f.instruction(&Instruction::End);
    }
    CalcitTypeAnnotation::Symbol => {
      emit_schema_leaf_do_prefix(&mut f, plan, env, sd);
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(4));
      f.instruction(&Instruction::I32And);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(12));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::Call(plan.fn_sb_push_bytes));
      }
      f.instruction(&Instruction::Else);
      {
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(12));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::I32Const(b'\'' as i32));
        f.instruction(&Instruction::Call(plan.fn_sb_push_cirru_token));
      }
      f.instruction(&Instruction::End);
    }
    CalcitTypeAnnotation::Tag => {
      emit_schema_leaf_do_prefix(&mut f, plan, env, sd);
      let mut open = 0usize;
      for (tname, &tid) in &env.registry.tag_ids {
        let rendered = format!(":{tname}");
        let (addr, len) = env.registry.lookup_string(rendered.as_bytes());
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(tid));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Empty));
        open += 1;
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(addr));
        f.instruction(&Instruction::I32Const(len));
        f.instruction(&Instruction::Call(plan.fn_sb_push_bytes));
        f.instruction(&Instruction::Else);
      }
      emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b":");
      for _ in 0..open {
        f.instruction(&Instruction::End);
      }
    }
    _ if extract_list_elem_type(ty).is_some() || extract_set_elem_type(ty).is_some() => {
      let is_set = extract_set_elem_type(ty).is_some();
      let elem_ty = extract_list_elem_type(ty).or_else(|| extract_set_elem_type(ty)).unwrap();
      let elem_vt = wasm_val_type(elem_ty.as_ref());
      let elem_fn = lookup_edn_fmt_fn(plan, env.registry, elem_ty.as_ref(), sd)?;

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b'(' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      f.instruction(&Instruction::End);

      if !is_set {
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32And);
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"[]");
        f.instruction(&Instruction::End);
      } else {
        emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"#{}");
      }

      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(4));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::LocalSet(3));
      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));

        if !is_set {
          f.instruction(&Instruction::LocalGet(3));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::I32GtU);
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Const(4));
          f.instruction(&Instruction::I32And);
          f.instruction(&Instruction::I32Eqz);
          f.instruction(&Instruction::I32Or);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(b' ' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          f.instruction(&Instruction::End);
        } else {
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(b' ' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
        }

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Const(3));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        match elem_vt {
          ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(16))),
          _ => f.instruction(&Instruction::I32Load(mem_i32(16))),
        };
        if !is_set {
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Or);
        } else {
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Const(2));
          f.instruction(&Instruction::I32And);
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Or);
        }
        f.instruction(&Instruction::Call(elem_fn));

        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(3));
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b')' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      f.instruction(&Instruction::End);
    }
    CalcitTypeAnnotation::Tuple(slots) => {
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b'(' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(4));
      f.instruction(&Instruction::I32And);
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"[]");
      f.instruction(&Instruction::End);
      for (i, slot_ty) in slots.iter().enumerate() {
        if i == 0 {
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Const(4));
          f.instruction(&Instruction::I32And);
          f.instruction(&Instruction::I32Eqz);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(b' ' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          f.instruction(&Instruction::End);
        } else {
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(b' ' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
        }
        let s_fn = lookup_edn_fmt_fn(plan, env.registry, slot_ty.as_ref(), sd)?;
        let s_vt = wasm_val_type(slot_ty.as_ref());
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(1));
        match s_vt {
          ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(16 + (i as u64) * 8))),
          _ => f.instruction(&Instruction::I32Load(mem_i32(16 + (i as u64) * 8))),
        };
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Or);
        f.instruction(&Instruction::Call(s_fn));
      }

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b')' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      f.instruction(&Instruction::End);
    }
    _ if extract_map_kv_types(ty).is_some() => {
      let (kt, vt) = extract_map_kv_types(ty).unwrap();
      let k_vt = wasm_val_type(kt.as_ref());
      let v_vt = wasm_val_type(vt.as_ref());
      let k_fn = lookup_edn_fmt_fn(plan, env.registry, kt.as_ref(), sd)?;
      let v_fn = lookup_edn_fmt_fn(plan, env.registry, vt.as_ref(), sd)?;

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b'(' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      f.instruction(&Instruction::End);

      emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"{}");

      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(4));

      // Sort entry indices deterministically by key so Cirru EDN map output matches native ordering.
      let sortable_key = matches!(
        kt.as_ref(),
        CalcitTypeAnnotation::String
          | CalcitTypeAnnotation::Tag
          | CalcitTypeAnnotation::Number
          | CalcitTypeAnnotation::Numeric(_)
          | CalcitTypeAnnotation::Bool
      );
      let io = env.import_offset;
      let emit_map_entry = |f: &mut Function, idx_local: u32| {
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b' ' as i32));
        f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b'(' as i32));
        f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(idx_local));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        match k_vt {
          ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(16))),
          _ => f.instruction(&Instruction::I32Load(mem_i32(16))),
        };
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32And);
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Or);
        f.instruction(&Instruction::Call(k_fn));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b' ' as i32));
        f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(idx_local));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        match v_vt {
          ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(24))),
          _ => f.instruction(&Instruction::I32Load(mem_i32(24))),
        };
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32And);
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Or);
        f.instruction(&Instruction::Call(v_fn));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b')' as i32));
        f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      };

      if sortable_key {
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32GtU);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
          // alloc_size = ((8 + len * 4) + 7) & !7
          f.instruction(&Instruction::LocalGet(4));
          f.instruction(&Instruction::I32Const(2));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Const(15));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::I32Const(-8));
          f.instruction(&Instruction::I32And);
          f.instruction(&Instruction::LocalTee(11)); // alloc_size
          f.instruction(&Instruction::Call(io + FN_ALLOC));
          f.instruction(&Instruction::LocalTee(5)); // idx_buf
          f.instruction(&Instruction::LocalGet(11));
          f.instruction(&Instruction::I32Const(16));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Store(mem_i32(4)));

          // Fill idx_buf[i] = i
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::LocalSet(3));
          f.instruction(&Instruction::Block(BlockType::Empty));
          f.instruction(&Instruction::Loop(BlockType::Empty));
          {
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::LocalGet(4));
            f.instruction(&Instruction::I32GeU);
            f.instruction(&Instruction::BrIf(1));

            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::I32Const(2));
            f.instruction(&Instruction::I32Shl);
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::I32Store(mem_i32(8)));

            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(3));
            f.instruction(&Instruction::Br(0));
          }
          f.instruction(&Instruction::End);
          f.instruction(&Instruction::End);

          // Insertion sort idx_buf[0..len] by key
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::LocalSet(3));
          f.instruction(&Instruction::Block(BlockType::Empty));
          f.instruction(&Instruction::Loop(BlockType::Empty));
          {
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::LocalGet(4));
            f.instruction(&Instruction::I32GeU);
            f.instruction(&Instruction::BrIf(1));

            // cur_idx = idx_buf[i]
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::I32Const(2));
            f.instruction(&Instruction::I32Shl);
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::LocalSet(7));

            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::LocalSet(6)); // j = i

            f.instruction(&Instruction::Block(BlockType::Empty));
            f.instruction(&Instruction::Loop(BlockType::Empty));
            {
              f.instruction(&Instruction::LocalGet(6));
              f.instruction(&Instruction::I32Eqz);
              f.instruction(&Instruction::BrIf(1));

              // prev_idx = idx_buf[j - 1]
              f.instruction(&Instruction::LocalGet(5));
              f.instruction(&Instruction::LocalGet(6));
              f.instruction(&Instruction::I32Const(1));
              f.instruction(&Instruction::I32Sub);
              f.instruction(&Instruction::I32Const(2));
              f.instruction(&Instruction::I32Shl);
              f.instruction(&Instruction::I32Add);
              f.instruction(&Instruction::I32Load(mem_i32(8)));
              f.instruction(&Instruction::LocalSet(8));

              // Compute local 13 (cmp_gt): 1 if key(prev_idx) > key(cur_idx), else 0
              match kt.as_ref() {
                CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_) => {
                  f.instruction(&Instruction::LocalGet(1));
                  f.instruction(&Instruction::LocalGet(8));
                  f.instruction(&Instruction::I32Const(4));
                  f.instruction(&Instruction::I32Shl);
                  f.instruction(&Instruction::I32Add);
                  f.instruction(&Instruction::F64Load(mem_f64(16)));
                  f.instruction(&Instruction::LocalGet(1));
                  f.instruction(&Instruction::LocalGet(7));
                  f.instruction(&Instruction::I32Const(4));
                  f.instruction(&Instruction::I32Shl);
                  f.instruction(&Instruction::I32Add);
                  f.instruction(&Instruction::F64Load(mem_f64(16)));
                  f.instruction(&Instruction::F64Gt);
                  f.instruction(&Instruction::LocalSet(13));
                }
                CalcitTypeAnnotation::Bool => {
                  f.instruction(&Instruction::LocalGet(1));
                  f.instruction(&Instruction::LocalGet(8));
                  f.instruction(&Instruction::I32Const(4));
                  f.instruction(&Instruction::I32Shl);
                  f.instruction(&Instruction::I32Add);
                  f.instruction(&Instruction::I32Load(mem_i32(16)));
                  f.instruction(&Instruction::LocalGet(1));
                  f.instruction(&Instruction::LocalGet(7));
                  f.instruction(&Instruction::I32Const(4));
                  f.instruction(&Instruction::I32Shl);
                  f.instruction(&Instruction::I32Add);
                  f.instruction(&Instruction::I32Load(mem_i32(16)));
                  f.instruction(&Instruction::I32GtU);
                  f.instruction(&Instruction::LocalSet(13));
                }
                CalcitTypeAnnotation::Tag => {
                  f.instruction(&Instruction::LocalGet(1));
                  f.instruction(&Instruction::LocalGet(8));
                  f.instruction(&Instruction::I32Const(4));
                  f.instruction(&Instruction::I32Shl);
                  f.instruction(&Instruction::I32Add);
                  f.instruction(&Instruction::I32Load(mem_i32(16)));
                  f.instruction(&Instruction::LocalSet(9)); // tid_a

                  f.instruction(&Instruction::LocalGet(1));
                  f.instruction(&Instruction::LocalGet(7));
                  f.instruction(&Instruction::I32Const(4));
                  f.instruction(&Instruction::I32Shl);
                  f.instruction(&Instruction::I32Add);
                  f.instruction(&Instruction::I32Load(mem_i32(16)));
                  f.instruction(&Instruction::LocalSet(10)); // tid_b

                  // Map tag_id -> alphabetical rank using BTreeMap iteration order
                  f.instruction(&Instruction::I32Const(i32::MAX));
                  f.instruction(&Instruction::LocalSet(11)); // rank_a
                  f.instruction(&Instruction::I32Const(i32::MAX));
                  f.instruction(&Instruction::LocalSet(12)); // rank_b
                  for (rank, &tid) in env.registry.tag_ids.values().enumerate() {
                    f.instruction(&Instruction::I32Const(rank as i32));
                    f.instruction(&Instruction::LocalGet(11));
                    f.instruction(&Instruction::LocalGet(9));
                    f.instruction(&Instruction::I32Const(tid));
                    f.instruction(&Instruction::I32Eq);
                    f.instruction(&Instruction::Select);
                    f.instruction(&Instruction::LocalSet(11));

                    f.instruction(&Instruction::I32Const(rank as i32));
                    f.instruction(&Instruction::LocalGet(12));
                    f.instruction(&Instruction::LocalGet(10));
                    f.instruction(&Instruction::I32Const(tid));
                    f.instruction(&Instruction::I32Eq);
                    f.instruction(&Instruction::Select);
                    f.instruction(&Instruction::LocalSet(12));
                  }
                  f.instruction(&Instruction::LocalGet(11));
                  f.instruction(&Instruction::LocalGet(12));
                  f.instruction(&Instruction::I32GtS);
                  f.instruction(&Instruction::LocalSet(13));
                }
                CalcitTypeAnnotation::String => {
                  f.instruction(&Instruction::LocalGet(1));
                  f.instruction(&Instruction::LocalGet(8));
                  f.instruction(&Instruction::I32Const(4));
                  f.instruction(&Instruction::I32Shl);
                  f.instruction(&Instruction::I32Add);
                  f.instruction(&Instruction::I32Load(mem_i32(16)));
                  f.instruction(&Instruction::LocalSet(9)); // str_a

                  f.instruction(&Instruction::LocalGet(1));
                  f.instruction(&Instruction::LocalGet(7));
                  f.instruction(&Instruction::I32Const(4));
                  f.instruction(&Instruction::I32Shl);
                  f.instruction(&Instruction::I32Add);
                  f.instruction(&Instruction::I32Load(mem_i32(16)));
                  f.instruction(&Instruction::LocalSet(10)); // str_b

                  // cmp_min = min(len_a, len_b)
                  f.instruction(&Instruction::LocalGet(9));
                  f.instruction(&Instruction::I32Load(mem_i32(8)));
                  f.instruction(&Instruction::LocalGet(10));
                  f.instruction(&Instruction::I32Load(mem_i32(8)));
                  f.instruction(&Instruction::LocalGet(9));
                  f.instruction(&Instruction::I32Load(mem_i32(8)));
                  f.instruction(&Instruction::LocalGet(10));
                  f.instruction(&Instruction::I32Load(mem_i32(8)));
                  f.instruction(&Instruction::I32LtU);
                  f.instruction(&Instruction::Select);
                  f.instruction(&Instruction::LocalSet(12));

                  // Default if prefix equal: len_a > len_b
                  f.instruction(&Instruction::LocalGet(9));
                  f.instruction(&Instruction::I32Load(mem_i32(8)));
                  f.instruction(&Instruction::LocalGet(10));
                  f.instruction(&Instruction::I32Load(mem_i32(8)));
                  f.instruction(&Instruction::I32GtU);
                  f.instruction(&Instruction::LocalSet(13));

                  f.instruction(&Instruction::I32Const(0));
                  f.instruction(&Instruction::LocalSet(11)); // cmp_k = 0
                  f.instruction(&Instruction::Block(BlockType::Empty));
                  f.instruction(&Instruction::Loop(BlockType::Empty));
                  {
                    f.instruction(&Instruction::LocalGet(11));
                    f.instruction(&Instruction::LocalGet(12));
                    f.instruction(&Instruction::I32GeU);
                    f.instruction(&Instruction::BrIf(1));

                    f.instruction(&Instruction::LocalGet(9));
                    f.instruction(&Instruction::LocalGet(11));
                    f.instruction(&Instruction::I32Add);
                    f.instruction(&Instruction::I32Load8U(mem_u8(12)));
                    f.instruction(&Instruction::LocalGet(10));
                    f.instruction(&Instruction::LocalGet(11));
                    f.instruction(&Instruction::I32Add);
                    f.instruction(&Instruction::I32Load8U(mem_u8(12)));
                    f.instruction(&Instruction::I32Ne);
                    f.instruction(&Instruction::If(BlockType::Empty));
                    {
                      f.instruction(&Instruction::LocalGet(9));
                      f.instruction(&Instruction::LocalGet(11));
                      f.instruction(&Instruction::I32Add);
                      f.instruction(&Instruction::I32Load8U(mem_u8(12)));
                      f.instruction(&Instruction::LocalGet(10));
                      f.instruction(&Instruction::LocalGet(11));
                      f.instruction(&Instruction::I32Add);
                      f.instruction(&Instruction::I32Load8U(mem_u8(12)));
                      f.instruction(&Instruction::I32GtU);
                      f.instruction(&Instruction::LocalSet(13));
                      f.instruction(&Instruction::Br(2));
                    }
                    f.instruction(&Instruction::End);

                    f.instruction(&Instruction::LocalGet(11));
                    f.instruction(&Instruction::I32Const(1));
                    f.instruction(&Instruction::I32Add);
                    f.instruction(&Instruction::LocalSet(11));
                    f.instruction(&Instruction::Br(0));
                  }
                  f.instruction(&Instruction::End);
                  f.instruction(&Instruction::End);
                }
                _ => {
                  f.instruction(&Instruction::I32Const(0));
                  f.instruction(&Instruction::LocalSet(13));
                }
              }

              f.instruction(&Instruction::LocalGet(13));
              f.instruction(&Instruction::I32Eqz);
              f.instruction(&Instruction::BrIf(1));

              // idx_buf[j] = prev_idx
              f.instruction(&Instruction::LocalGet(5));
              f.instruction(&Instruction::LocalGet(6));
              f.instruction(&Instruction::I32Const(2));
              f.instruction(&Instruction::I32Shl);
              f.instruction(&Instruction::I32Add);
              f.instruction(&Instruction::LocalGet(8));
              f.instruction(&Instruction::I32Store(mem_i32(8)));

              f.instruction(&Instruction::LocalGet(6));
              f.instruction(&Instruction::I32Const(1));
              f.instruction(&Instruction::I32Sub);
              f.instruction(&Instruction::LocalSet(6));
              f.instruction(&Instruction::Br(0));
            }
            f.instruction(&Instruction::End);
            f.instruction(&Instruction::End);

            // idx_buf[j] = cur_idx
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::I32Const(2));
            f.instruction(&Instruction::I32Shl);
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalGet(7));
            f.instruction(&Instruction::I32Store(mem_i32(8)));

            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(3));
            f.instruction(&Instruction::Br(0));
          }
          f.instruction(&Instruction::End);
          f.instruction(&Instruction::End);

          // Emit entries in sorted order
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::LocalSet(3));
          f.instruction(&Instruction::Block(BlockType::Empty));
          f.instruction(&Instruction::Loop(BlockType::Empty));
          {
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::LocalGet(4));
            f.instruction(&Instruction::I32GeU);
            f.instruction(&Instruction::BrIf(1));

            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::I32Const(2));
            f.instruction(&Instruction::I32Shl);
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::LocalSet(7));
            emit_map_entry(&mut f, 7);

            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(3));
            f.instruction(&Instruction::Br(0));
          }
          f.instruction(&Instruction::End);
          f.instruction(&Instruction::End);

          // Free temporary index array
          f.instruction(&Instruction::LocalGet(5));
          f.instruction(&Instruction::Call(io + FN_FREE));
        }
        f.instruction(&Instruction::Else);
        {
          // len <= 1: emit 0 or 1 entry directly without allocating
          f.instruction(&Instruction::LocalGet(4));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::LocalSet(3));
          emit_map_entry(&mut f, 3);
          f.instruction(&Instruction::End);
        }
        f.instruction(&Instruction::End);
      } else {
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(3));
        f.instruction(&Instruction::Block(BlockType::Empty));
        f.instruction(&Instruction::Loop(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(3));
          f.instruction(&Instruction::LocalGet(4));
          f.instruction(&Instruction::I32GeU);
          f.instruction(&Instruction::BrIf(1));

          emit_map_entry(&mut f, 3);

          f.instruction(&Instruction::LocalGet(3));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalSet(3));
          f.instruction(&Instruction::Br(0));
        }
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);
      }

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b')' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      f.instruction(&Instruction::End);
    }
    _ => {
      if let Some(tmpl) = env.registry.resolve_struct_template(None, ty) {
        let short_name = tmpl.base_key.rsplit_once('/').map(|(_, s)| s).unwrap_or(&tmpl.base_key);
        let applied = extract_applied_type_args(ty);
        let mut bindings = HashMap::new();
        for (g, a) in tmpl.generics.iter().zip(applied.iter()) {
          bindings.insert(g.clone(), a.clone());
        }

        if sd {
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::If(BlockType::Empty));
          emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"({}");
          f.instruction(&Instruction::Else);
          emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"{}");
          f.instruction(&Instruction::End);

          for (i, field) in tmpl.fields.iter().enumerate() {
            let fty = if bindings.is_empty() {
              field.ty.clone()
            } else {
              field.ty.substitute_type_vars(&bindings)
            };
            let fty_norm = unwrap_schema_alias(fty.as_ref()).unwrap_or_else(|| fty.clone());
            if fty_norm.is_option_type() {
              let inner_ty = extract_applied_type_args(fty_norm.as_ref())
                .into_iter()
                .next()
                .ok_or_else(|| PerceusCodegenError::new("$edn_fmt", "Option struct field requires 1 type argument"))?;
              let opt_layout = env
                .registry
                .lookup_enum_spec(None, fty_norm.as_ref(), None)
                .ok_or_else(|| PerceusCodegenError::new("$edn_fmt", "missing Option struct field layout"))?;
              let none_idx = opt_layout.resolve_variant_index(&EdnTag::new("none"), None).unwrap_or(1) as i32;
              let inner_fn = lookup_edn_fmt_fn(plan, env.registry, inner_ty.as_ref(), true)?;
              let inner_vt = wasm_val_type(inner_ty.as_ref());

              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::I32Load(mem_i32(StructLayout::nominal_field_offset(i))));
              f.instruction(&Instruction::LocalTee(5));
              f.instruction(&Instruction::I32Load(mem_i32(8)));
              f.instruction(&Instruction::I32Const(none_idx));
              f.instruction(&Instruction::I32Ne);
              f.instruction(&Instruction::If(BlockType::Empty));
              {
                f.instruction(&Instruction::LocalGet(0));
                f.instruction(&Instruction::I32Const(b' ' as i32));
                f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
                f.instruction(&Instruction::LocalGet(0));
                f.instruction(&Instruction::I32Const(b'(' as i32));
                f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
                emit_push_rodata_lit(
                  &mut f,
                  env.registry,
                  plan.fn_sb_push_bytes,
                  0,
                  format!(":{}", field.tag.ref_str()).as_bytes(),
                );
                f.instruction(&Instruction::LocalGet(0));
                f.instruction(&Instruction::I32Const(b' ' as i32));
                f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

                f.instruction(&Instruction::LocalGet(0));
                f.instruction(&Instruction::LocalGet(5));
                match inner_vt {
                  ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(16))),
                  _ => f.instruction(&Instruction::I32Load(mem_i32(16))),
                };
                f.instruction(&Instruction::I32Const(1));
                f.instruction(&Instruction::Call(inner_fn));

                f.instruction(&Instruction::LocalGet(0));
                f.instruction(&Instruction::I32Const(b')' as i32));
                f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
              }
              f.instruction(&Instruction::End);
              continue;
            }

            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Const(b' ' as i32));
            f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Const(b'(' as i32));
            f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
            emit_push_rodata_lit(
              &mut f,
              env.registry,
              plan.fn_sb_push_bytes,
              0,
              format!(":{}", field.tag.ref_str()).as_bytes(),
            );
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Const(b' ' as i32));
            f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

            let f_fn = lookup_edn_fmt_fn(plan, env.registry, fty.as_ref(), true)?;
            let f_vt = wasm_val_type(fty.as_ref());
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::LocalGet(1));
            match f_vt {
              ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(StructLayout::nominal_field_offset(i)))),
              _ => f.instruction(&Instruction::I32Load(mem_i32(StructLayout::nominal_field_offset(i)))),
            };
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::Call(f_fn));

            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Const(b')' as i32));
            f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          }

          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(b')' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          f.instruction(&Instruction::End);
        } else {
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::If(BlockType::Empty));
          emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"(%{}");
          f.instruction(&Instruction::Else);
          emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"%{}");
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(b' ' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, format!("'{short_name}").as_bytes());

          for (i, field) in tmpl.fields.iter().enumerate() {
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Const(b' ' as i32));
            f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Const(b'(' as i32));
            f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

            emit_push_rodata_lit(
              &mut f,
              env.registry,
              plan.fn_sb_push_bytes,
              0,
              format!(":{}", field.tag.ref_str()).as_bytes(),
            );
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Const(b' ' as i32));
            f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

            let fty = if bindings.is_empty() {
              field.ty.clone()
            } else {
              field.ty.substitute_type_vars(&bindings)
            };
            let f_fn = lookup_edn_fmt_fn(plan, env.registry, fty.as_ref(), false)?;
            let f_vt = wasm_val_type(fty.as_ref());
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::LocalGet(1));
            match f_vt {
              ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(StructLayout::nominal_field_offset(i)))),
              _ => f.instruction(&Instruction::I32Load(mem_i32(StructLayout::nominal_field_offset(i)))),
            };
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::Call(f_fn));

            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Const(b')' as i32));
            f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          }

          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(b')' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          f.instruction(&Instruction::End);
        }
      } else if let Some(tmpl) = env.registry.resolve_enum_template(None, ty) {
        let short_name = tmpl.base_key.rsplit_once('/').map(|(_, s)| s).unwrap_or(&tmpl.base_key);
        let applied = extract_applied_type_args(ty);
        let mut bindings = HashMap::new();
        for (g, a) in tmpl.generics.iter().zip(applied.iter()) {
          bindings.insert(g.clone(), a.clone());
        }

        if sd {
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::I32Load(mem_i32(8)));
          f.instruction(&Instruction::LocalSet(5));

          let mut open = 0usize;
          for (v_idx, v) in tmpl.variants.iter().enumerate() {
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::I32Const(v_idx as i32));
            f.instruction(&Instruction::I32Eq);
            f.instruction(&Instruction::If(BlockType::Empty));
            open += 1;

            if v.payload_types.is_empty() {
              emit_schema_leaf_do_prefix(&mut f, plan, env, true);
              emit_push_rodata_lit(
                &mut f,
                env.registry,
                plan.fn_sb_push_bytes,
                0,
                format!(":{}", v.tag.ref_str()).as_bytes(),
              );
            } else {
              f.instruction(&Instruction::LocalGet(2));
              f.instruction(&Instruction::If(BlockType::Empty));
              emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"(:: ");
              f.instruction(&Instruction::Else);
              emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b":: ");
              f.instruction(&Instruction::End);

              emit_push_rodata_lit(
                &mut f,
                env.registry,
                plan.fn_sb_push_bytes,
                0,
                format!(":{}", v.tag.ref_str()).as_bytes(),
              );

              for (pi, pt) in v.payload_types.iter().enumerate() {
                f.instruction(&Instruction::LocalGet(0));
                f.instruction(&Instruction::I32Const(b' ' as i32));
                f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
                let sub = if bindings.is_empty() {
                  pt.clone()
                } else {
                  pt.substitute_type_vars(&bindings)
                };
                let p_fn = lookup_edn_fmt_fn(plan, env.registry, sub.as_ref(), true)?;
                let p_vt = wasm_val_type(sub.as_ref());
                f.instruction(&Instruction::LocalGet(0));
                f.instruction(&Instruction::LocalGet(1));
                match p_vt {
                  ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(EnumLayout::payload_offset(pi)))),
                  _ => f.instruction(&Instruction::I32Load(mem_i32(EnumLayout::payload_offset(pi)))),
                };
                f.instruction(&Instruction::I32Const(1));
                f.instruction(&Instruction::Call(p_fn));
              }

              f.instruction(&Instruction::LocalGet(2));
              f.instruction(&Instruction::If(BlockType::Empty));
              f.instruction(&Instruction::LocalGet(0));
              f.instruction(&Instruction::I32Const(b')' as i32));
              f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
              f.instruction(&Instruction::End);
            }

            f.instruction(&Instruction::Else);
          }
          f.instruction(&Instruction::Unreachable);
          for _ in 0..open {
            f.instruction(&Instruction::End);
          }
        } else {
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::If(BlockType::Empty));
          emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"(%::");
          f.instruction(&Instruction::Else);
          emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"%::");
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(b' ' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, format!("'{short_name}").as_bytes());

          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::I32Load(mem_i32(8)));
          f.instruction(&Instruction::LocalSet(5));

          let mut open = 0usize;
          for (v_idx, v) in tmpl.variants.iter().enumerate() {
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::I32Const(v_idx as i32));
            f.instruction(&Instruction::I32Eq);
            f.instruction(&Instruction::If(BlockType::Empty));
            open += 1;

            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Const(b' ' as i32));
            f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
            emit_push_rodata_lit(
              &mut f,
              env.registry,
              plan.fn_sb_push_bytes,
              0,
              format!("'{}", v.tag.ref_str()).as_bytes(),
            );

            for (pi, pt) in v.payload_types.iter().enumerate() {
              f.instruction(&Instruction::LocalGet(0));
              f.instruction(&Instruction::I32Const(b' ' as i32));
              f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
              let sub = if bindings.is_empty() {
                pt.clone()
              } else {
                pt.substitute_type_vars(&bindings)
              };
              let p_fn = lookup_edn_fmt_fn(plan, env.registry, sub.as_ref(), false)?;
              let p_vt = wasm_val_type(sub.as_ref());
              f.instruction(&Instruction::LocalGet(0));
              f.instruction(&Instruction::LocalGet(1));
              match p_vt {
                ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(EnumLayout::payload_offset(pi)))),
                _ => f.instruction(&Instruction::I32Load(mem_i32(EnumLayout::payload_offset(pi)))),
              };
              f.instruction(&Instruction::I32Const(1));
              f.instruction(&Instruction::Call(p_fn));
            }
            f.instruction(&Instruction::Else);
          }
          f.instruction(&Instruction::Unreachable);
          for _ in 0..open {
            f.instruction(&Instruction::End);
          }

          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(b')' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          f.instruction(&Instruction::End);
        }
      } else if matches!(ty, CalcitTypeAnnotation::Enum(d, args) if args.is_empty() && d.definition_ref().map(|r| r.as_ref()) == Some("calcit.core/AnonymousEnum"))
      {
        // Format `DESC_ANON_ENUM` as `(%:: _ <head> <p0> ...)` matching native `str`.
        // Reallocate function with local scratch slots for loop + payload decoding.
        let mut af = Function::new([(6, ValType::I32), (1, ValType::F64)]);
        let head_v = 3u32;
        let arity = 4u32;
        let idx = 5u32;
        let slot = 6u32;
        let tid = 7u32;
        let payload_i32 = 8u32;
        let payload_f64 = 9u32;

        af.instruction(&Instruction::LocalGet(2));
        af.instruction(&Instruction::If(BlockType::Empty));
        emit_push_rodata_lit(&mut af, env.registry, plan.fn_sb_push_bytes, 0, b"(%::");
        af.instruction(&Instruction::Else);
        emit_push_rodata_lit(&mut af, env.registry, plan.fn_sb_push_bytes, 0, b"%::");
        af.instruction(&Instruction::End);
        af.instruction(&Instruction::LocalGet(0));
        af.instruction(&Instruction::I32Const(b' ' as i32));
        af.instruction(&Instruction::Call(plan.fn_sb_push_u8));
        af.instruction(&Instruction::LocalGet(0));
        af.instruction(&Instruction::I32Const(b'_' as i32));
        af.instruction(&Instruction::Call(plan.fn_sb_push_u8));
        af.instruction(&Instruction::LocalGet(0));
        af.instruction(&Instruction::I32Const(b' ' as i32));
        af.instruction(&Instruction::Call(plan.fn_sb_push_u8));

        // Format head (Bool if bit 31 is set, otherwise interned Tag ID).
        af.instruction(&Instruction::LocalGet(1));
        af.instruction(&Instruction::I32Load(mem_i32(8)));
        af.instruction(&Instruction::LocalTee(head_v));
        af.instruction(&Instruction::I32Const(0));
        af.instruction(&Instruction::I32LtS);
        af.instruction(&Instruction::If(BlockType::Empty));
        af.instruction(&Instruction::LocalGet(head_v));
        af.instruction(&Instruction::I32Const(1));
        af.instruction(&Instruction::I32And);
        af.instruction(&Instruction::If(BlockType::Empty));
        emit_push_rodata_lit(&mut af, env.registry, plan.fn_sb_push_bytes, 0, b"true");
        af.instruction(&Instruction::Else);
        emit_push_rodata_lit(&mut af, env.registry, plan.fn_sb_push_bytes, 0, b"false");
        af.instruction(&Instruction::End);
        af.instruction(&Instruction::Else);
        {
          let mut open = 0usize;
          for (tname, &t_id) in &env.registry.tag_ids {
            let rendered = format!(":{tname}");
            let (addr, len) = env.registry.lookup_string(rendered.as_bytes());
            af.instruction(&Instruction::LocalGet(head_v));
            af.instruction(&Instruction::I32Const(t_id));
            af.instruction(&Instruction::I32Eq);
            af.instruction(&Instruction::If(BlockType::Empty));
            open += 1;
            af.instruction(&Instruction::LocalGet(0));
            af.instruction(&Instruction::I32Const(addr));
            af.instruction(&Instruction::I32Const(len));
            af.instruction(&Instruction::Call(plan.fn_sb_push_bytes));
            af.instruction(&Instruction::Else);
          }
          emit_push_rodata_lit(&mut af, env.registry, plan.fn_sb_push_bytes, 0, b":");
          for _ in 0..open {
            af.instruction(&Instruction::End);
          }
        }
        af.instruction(&Instruction::End);

        // Format each payload slot `0..arity`.
        let num_any_id = env.registry.any_type_ids.get("number").copied().unwrap_or(-1);
        let str_any_id = env.registry.any_type_ids.get("string").copied().unwrap_or(-1);
        let tag_any_id = env.registry.any_type_ids.get("tag").copied().unwrap_or(-1);
        let bool_any_id = env.registry.any_type_ids.get("bool").copied().unwrap_or(-1);
        let nil_any_id = env.registry.any_type_ids.get("nil").copied().unwrap_or(-1);
        let unit_any_id = env.registry.any_type_ids.get("unit").copied().unwrap_or(-1);

        af.instruction(&Instruction::LocalGet(1));
        af.instruction(&Instruction::I32Load(mem_i32(12)));
        af.instruction(&Instruction::LocalSet(arity));
        af.instruction(&Instruction::I32Const(0));
        af.instruction(&Instruction::LocalSet(idx));
        af.instruction(&Instruction::Block(BlockType::Empty));
        af.instruction(&Instruction::Loop(BlockType::Empty));
        {
          af.instruction(&Instruction::LocalGet(idx));
          af.instruction(&Instruction::LocalGet(arity));
          af.instruction(&Instruction::I32GeU);
          af.instruction(&Instruction::BrIf(1));

          af.instruction(&Instruction::LocalGet(0));
          af.instruction(&Instruction::I32Const(b' ' as i32));
          af.instruction(&Instruction::Call(plan.fn_sb_push_u8));

          af.instruction(&Instruction::LocalGet(1));
          af.instruction(&Instruction::LocalGet(idx));
          af.instruction(&Instruction::I32Const(4));
          af.instruction(&Instruction::I32Shl);
          af.instruction(&Instruction::I32Add);
          af.instruction(&Instruction::LocalTee(slot));
          af.instruction(&Instruction::I32Load(mem_i32(16)));
          af.instruction(&Instruction::LocalSet(tid));

          // String
          af.instruction(&Instruction::LocalGet(tid));
          af.instruction(&Instruction::I32Const(str_any_id));
          af.instruction(&Instruction::I32Eq);
          af.instruction(&Instruction::If(BlockType::Empty));
          af.instruction(&Instruction::LocalGet(slot));
          af.instruction(&Instruction::I32Load(mem_i32(24)));
          af.instruction(&Instruction::LocalSet(payload_i32));
          af.instruction(&Instruction::LocalGet(0));
          af.instruction(&Instruction::LocalGet(payload_i32));
          af.instruction(&Instruction::I32Const(12));
          af.instruction(&Instruction::I32Add);
          af.instruction(&Instruction::LocalGet(payload_i32));
          af.instruction(&Instruction::I32Load(mem_i32(8)));
          af.instruction(&Instruction::I32Const(0x100 | (b'|' as i32)));
          af.instruction(&Instruction::Call(plan.fn_sb_push_cirru_token));
          af.instruction(&Instruction::Else);
          // Number
          af.instruction(&Instruction::LocalGet(tid));
          af.instruction(&Instruction::I32Const(num_any_id));
          af.instruction(&Instruction::I32Eq);
          af.instruction(&Instruction::If(BlockType::Empty));
          af.instruction(&Instruction::LocalGet(slot));
          af.instruction(&Instruction::F64Load(mem_f64(24)));
          af.instruction(&Instruction::LocalSet(payload_f64));
          af.instruction(&Instruction::LocalGet(0));
          af.instruction(&Instruction::LocalGet(payload_f64));
          af.instruction(&Instruction::Call(plan.fn_sb_push_edn_f64));
          af.instruction(&Instruction::Else);
          // Tag
          af.instruction(&Instruction::LocalGet(tid));
          af.instruction(&Instruction::I32Const(tag_any_id));
          af.instruction(&Instruction::I32Eq);
          af.instruction(&Instruction::If(BlockType::Empty));
          af.instruction(&Instruction::LocalGet(slot));
          af.instruction(&Instruction::I32Load(mem_i32(24)));
          af.instruction(&Instruction::LocalSet(payload_i32));
          {
            let mut open = 0usize;
            for (tname, &t_id) in &env.registry.tag_ids {
              let rendered = format!(":{tname}");
              let (addr, len) = env.registry.lookup_string(rendered.as_bytes());
              af.instruction(&Instruction::LocalGet(payload_i32));
              af.instruction(&Instruction::I32Const(t_id));
              af.instruction(&Instruction::I32Eq);
              af.instruction(&Instruction::If(BlockType::Empty));
              open += 1;
              af.instruction(&Instruction::LocalGet(0));
              af.instruction(&Instruction::I32Const(addr));
              af.instruction(&Instruction::I32Const(len));
              af.instruction(&Instruction::Call(plan.fn_sb_push_bytes));
              af.instruction(&Instruction::Else);
            }
            emit_push_rodata_lit(&mut af, env.registry, plan.fn_sb_push_bytes, 0, b":");
            for _ in 0..open {
              af.instruction(&Instruction::End);
            }
          }
          af.instruction(&Instruction::Else);
          // Bool
          af.instruction(&Instruction::LocalGet(tid));
          af.instruction(&Instruction::I32Const(bool_any_id));
          af.instruction(&Instruction::I32Eq);
          af.instruction(&Instruction::If(BlockType::Empty));
          af.instruction(&Instruction::LocalGet(slot));
          af.instruction(&Instruction::I32Load(mem_i32(24)));
          af.instruction(&Instruction::If(BlockType::Empty));
          emit_push_rodata_lit(&mut af, env.registry, plan.fn_sb_push_bytes, 0, b"true");
          af.instruction(&Instruction::Else);
          emit_push_rodata_lit(&mut af, env.registry, plan.fn_sb_push_bytes, 0, b"false");
          af.instruction(&Instruction::End);
          af.instruction(&Instruction::Else);
          // Nil
          af.instruction(&Instruction::LocalGet(tid));
          af.instruction(&Instruction::I32Const(nil_any_id));
          af.instruction(&Instruction::I32Eq);
          af.instruction(&Instruction::If(BlockType::Empty));
          emit_push_rodata_lit(&mut af, env.registry, plan.fn_sb_push_bytes, 0, b"nil");
          af.instruction(&Instruction::Else);
          // Unit
          af.instruction(&Instruction::LocalGet(tid));
          af.instruction(&Instruction::I32Const(unit_any_id));
          af.instruction(&Instruction::I32Eq);
          af.instruction(&Instruction::If(BlockType::Empty));
          emit_push_rodata_lit(&mut af, env.registry, plan.fn_sb_push_bytes, 0, b"&unit");
          af.instruction(&Instruction::Else);
          af.instruction(&Instruction::LocalGet(0));
          af.instruction(&Instruction::I32Const(b'|' as i32));
          af.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          af.instruction(&Instruction::End);
          af.instruction(&Instruction::End);
          af.instruction(&Instruction::End);
          af.instruction(&Instruction::End);
          af.instruction(&Instruction::End);
          af.instruction(&Instruction::End);

          af.instruction(&Instruction::LocalGet(idx));
          af.instruction(&Instruction::I32Const(1));
          af.instruction(&Instruction::I32Add);
          af.instruction(&Instruction::LocalSet(idx));
          af.instruction(&Instruction::Br(0));
        }
        af.instruction(&Instruction::End);
        af.instruction(&Instruction::End);

        af.instruction(&Instruction::LocalGet(2));
        af.instruction(&Instruction::If(BlockType::Empty));
        af.instruction(&Instruction::LocalGet(0));
        af.instruction(&Instruction::I32Const(b')' as i32));
        af.instruction(&Instruction::Call(plan.fn_sb_push_u8));
        af.instruction(&Instruction::End);
        af.instruction(&Instruction::End);
        return Ok(af);
      } else if matches!(ty, CalcitTypeAnnotation::Buffer) {
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b'(' as i32));
        f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(4));

        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Const(6));
        f.instruction(&Instruction::I32And);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
          emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"&buffer");
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::LocalSet(3));
          f.instruction(&Instruction::Block(BlockType::Empty));
          f.instruction(&Instruction::Loop(BlockType::Empty));
          {
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::LocalGet(4));
            f.instruction(&Instruction::I32GeU);
            f.instruction(&Instruction::BrIf(1));

            emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b" 0x");
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::I32Load8U(mem_u8(12)));
            f.instruction(&Instruction::LocalSet(5));

            for shift in [4i32, 0i32] {
              f.instruction(&Instruction::LocalGet(0));
              f.instruction(&Instruction::LocalGet(5));
              if shift > 0 {
                f.instruction(&Instruction::I32Const(shift));
                f.instruction(&Instruction::I32ShrU);
              }
              f.instruction(&Instruction::I32Const(0x0F));
              f.instruction(&Instruction::I32And);
              f.instruction(&Instruction::I32Const(b'0' as i32));
              f.instruction(&Instruction::I32Add);
              f.instruction(&Instruction::LocalGet(5));
              if shift > 0 {
                f.instruction(&Instruction::I32Const(shift));
                f.instruction(&Instruction::I32ShrU);
              }
              f.instruction(&Instruction::I32Const(0x0F));
              f.instruction(&Instruction::I32And);
              f.instruction(&Instruction::I32Const((b'a' - 10) as i32));
              f.instruction(&Instruction::I32Add);
              f.instruction(&Instruction::LocalGet(5));
              if shift > 0 {
                f.instruction(&Instruction::I32Const(shift));
                f.instruction(&Instruction::I32ShrU);
              }
              f.instruction(&Instruction::I32Const(0x0F));
              f.instruction(&Instruction::I32And);
              f.instruction(&Instruction::I32Const(10));
              f.instruction(&Instruction::I32LtU);
              f.instruction(&Instruction::Select);
              f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
            }

            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(3));
            f.instruction(&Instruction::Br(0));
          }
          f.instruction(&Instruction::End);
          f.instruction(&Instruction::End);
        }
        f.instruction(&Instruction::Else);
        {
          emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"buf");
          f.instruction(&Instruction::LocalGet(4));
          f.instruction(&Instruction::If(BlockType::Empty));
          {
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Const(b' ' as i32));
            f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::LocalSet(3));
            f.instruction(&Instruction::Block(BlockType::Empty));
            f.instruction(&Instruction::Loop(BlockType::Empty));
            {
              f.instruction(&Instruction::LocalGet(3));
              f.instruction(&Instruction::LocalGet(4));
              f.instruction(&Instruction::I32GeU);
              f.instruction(&Instruction::BrIf(1));

              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::LocalGet(3));
              f.instruction(&Instruction::I32Add);
              f.instruction(&Instruction::I32Load8U(mem_u8(12)));
              f.instruction(&Instruction::LocalSet(5));

              for shift in [4i32, 0i32] {
                f.instruction(&Instruction::LocalGet(0));
                f.instruction(&Instruction::LocalGet(5));
                if shift > 0 {
                  f.instruction(&Instruction::I32Const(shift));
                  f.instruction(&Instruction::I32ShrU);
                }
                f.instruction(&Instruction::I32Const(0x0F));
                f.instruction(&Instruction::I32And);
                f.instruction(&Instruction::I32Const(b'0' as i32));
                f.instruction(&Instruction::I32Add);
                f.instruction(&Instruction::LocalGet(5));
                if shift > 0 {
                  f.instruction(&Instruction::I32Const(shift));
                  f.instruction(&Instruction::I32ShrU);
                }
                f.instruction(&Instruction::I32Const(0x0F));
                f.instruction(&Instruction::I32And);
                f.instruction(&Instruction::I32Const((b'a' - 10) as i32));
                f.instruction(&Instruction::I32Add);
                f.instruction(&Instruction::LocalGet(5));
                if shift > 0 {
                  f.instruction(&Instruction::I32Const(shift));
                  f.instruction(&Instruction::I32ShrU);
                }
                f.instruction(&Instruction::I32Const(0x0F));
                f.instruction(&Instruction::I32And);
                f.instruction(&Instruction::I32Const(10));
                f.instruction(&Instruction::I32LtU);
                f.instruction(&Instruction::Select);
                f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
              }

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

        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b')' as i32));
        f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
        f.instruction(&Instruction::End);
      } else if matches!(
        ty,
        CalcitTypeAnnotation::Any | CalcitTypeAnnotation::EnumDef(_) | CalcitTypeAnnotation::StructDef(_)
      ) || is_nominal_named(ty, "CirruNode")
      {
        // Opaque / runtime-tagged values in EDN formatting fallback.
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b'|' as i32));
        f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      } else if matches!(ty, CalcitTypeAnnotation::Fn(_)) {
        // Functions cannot be serialized to Cirru EDN at runtime; trap only if
        // formatting actually reaches a function value so dead/generic paths
        // (such as `assert=` on `Option (Fn ...)`) compile cleanly with native parity.
        f.instruction(&Instruction::Unreachable);
      } else {
        return Err(PerceusCodegenError::new(
          "$edn_fmt",
          format!("unsupported Cirru EDN formatting type `{ty:?}`"),
        ));
      }
    }
  }

  f.instruction(&Instruction::End);
  Ok(f)
}
