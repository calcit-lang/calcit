//! Shared low-level WASM instruction emission helpers for expression lowering.

use super::*;

const MAX_INLINE_RC_SITES: u32 = 32;

fn is_guaranteed_childless_scalar(ty: &CalcitTypeAnnotation) -> bool {
  let eff = unwrap_schema_alias(ty).unwrap_or_else(|| Arc::new(ty.clone()));
  if resolve_union_def(eff.as_ref()).is_some() {
    return false;
  }
  matches!(
    eff.as_ref(),
    CalcitTypeAnnotation::Number
      | CalcitTypeAnnotation::Numeric(_)
      | CalcitTypeAnnotation::Bool
      | CalcitTypeAnnotation::Tag
      | CalcitTypeAnnotation::Nil
      | CalcitTypeAnnotation::Unit
  )
}

impl<'a> FnCodegen<'a> {
  /// Allocates a new local of type `vt` and emits `local.set` into it.
  pub(super) fn alloc_set(&mut self, vt: ValType) -> u32 {
    let local = self.alloc_local(vt);
    self.emit(Instruction::LocalSet(local));
    local
  }

  /// Emits `rc_dup(ptr)`, inlining `if ptr != 0 { *ptr += 1 }` when under the per-function cap.
  pub(in crate::perceus_codegen) fn emit_dup_ptr(&mut self, ptr: u32) {
    if self.inline_dup_sites < MAX_INLINE_RC_SITES {
      self.inline_dup_sites += 1;
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Load(mem_i32(0)));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::I32Store(mem_i32(0)));
      self.emit(Instruction::End);
      self.block_depth -= 1;
    } else {
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::Call(FN_RC_DUP));
    }
  }

  /// Emits `rc_drop(ptr)`.
  pub(super) fn emit_drop_ptr(&mut self, ptr: u32) {
    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::Call(FN_RC_DROP));
  }

  /// Type-directed Perceus drop:
  /// - Fixed-size guaranteed childless `Struct` / `Enum` -> inline free-list push (`emit_drop_flat_const_bytes`).
  /// - Variable-size guaranteed childless `List<Scalar>` / `Set<Scalar>` / `Map<Scalar, Scalar>` /
  ///   `String` / `Buffer` -> inline rc check + direct `$free` (`emit_drop_childless_dynamic_bytes`).
  /// - All other types or beyond per-function inline cap -> `call $rc_drop`.
  pub(in crate::perceus_codegen) fn emit_drop_ptr_typed(&mut self, ptr_local: u32, eff_ty: &CalcitTypeAnnotation) {
    if self.inline_drop_sites >= MAX_INLINE_RC_SITES {
      self.emit_drop_ptr(ptr_local);
      return;
    }
    let eff = unwrap_schema_alias(eff_ty).unwrap_or_else(|| Arc::new(eff_ty.clone()));
    if resolve_union_def(eff.as_ref()).is_some()
      || matches!(
        eff.as_ref(),
        CalcitTypeAnnotation::Dynamic
          | CalcitTypeAnnotation::Any
          | CalcitTypeAnnotation::DynTrait(_)
          | CalcitTypeAnnotation::TypeVar(_)
          | CalcitTypeAnnotation::Never
          | CalcitTypeAnnotation::OpenFamily(_)
      )
    {
      self.emit_drop_ptr(ptr_local);
      return;
    }

    if !is_anonymous_enum_type_or_def(None, eff.as_ref()) {
      if let Ok(s_layout) = self.resolve_struct_layout(None, eff.as_ref(), None) {
        if !s_layout.has_heap_fields()
          && !self.component.is_resource_desc(s_layout.desc_id)
          && !s_layout.fields.iter().any(|f| super::core_expr::type_has_unresolved_generic(&f.ty))
          && s_layout.total_bytes < FREE_LIST_MAX_BYTES
        {
          let total_bytes = s_layout.total_bytes;
          self.inline_drop_sites += 1;
          emit_drop_flat_const_bytes(self, ptr_local, total_bytes);
          return;
        }
        self.emit_drop_ptr(ptr_local);
        return;
      }
      if let Ok(e_layout) = self.resolve_enum_layout(None, eff.as_ref(), None) {
        if !e_layout.has_heap_payloads()
          && !e_layout
            .variants
            .iter()
            .any(|v| v.payload_types.iter().any(|pt| super::core_expr::type_has_unresolved_generic(pt)))
          && e_layout.total_bytes < FREE_LIST_MAX_BYTES
        {
          let total_bytes = e_layout.total_bytes;
          self.inline_drop_sites += 1;
          emit_drop_flat_const_bytes(self, ptr_local, total_bytes);
          return;
        }
        self.emit_drop_ptr(ptr_local);
        return;
      }
    }

    let is_childless_dynamic = match eff.as_ref() {
      CalcitTypeAnnotation::String | CalcitTypeAnnotation::Buffer => true,
      CalcitTypeAnnotation::List(elem) | CalcitTypeAnnotation::Set(elem) => is_guaranteed_childless_scalar(elem.as_ref()),
      CalcitTypeAnnotation::Map(k, v) => is_guaranteed_childless_scalar(k.as_ref()) && is_guaranteed_childless_scalar(v.as_ref()),
      _ => false,
    };
    if is_childless_dynamic {
      self.inline_drop_sites += 1;
      emit_drop_childless_dynamic_bytes(self, ptr_local);
      return;
    }

    self.emit_drop_ptr(ptr_local);
  }

  /// Allocates a heap object of `total_bytes` into existing local `ptr` and writes `kind_and_size` at header offset 4.
  pub(super) fn emit_alloc_header_into(&mut self, ptr: u32, total_bytes: i32, kind_and_size: i32) {
    self.emit(Instruction::I32Const(total_bytes));
    self.emit(Instruction::Call(FN_ALLOC));
    self.emit(Instruction::LocalTee(ptr));
    self.emit(Instruction::I32Const(kind_and_size));
    self.emit(Instruction::I32Store(mem_i32(4)));
  }

  /// Allocates a new `i32` local, allocates a heap object of `total_bytes`, writes `kind_and_size` at offset 4, and returns the local.
  pub(super) fn emit_alloc_header(&mut self, total_bytes: i32, kind_and_size: i32) -> u32 {
    let ptr = self.alloc_local(ValType::I32);
    self.emit_alloc_header_into(ptr, total_bytes, kind_and_size);
    ptr
  }
}
