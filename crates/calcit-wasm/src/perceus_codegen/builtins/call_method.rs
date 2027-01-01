//! Builtin method call dispatcher for [`FnCodegen`].

use super::super::*;

impl<'a> FnCodegen<'a> {
  pub(in crate::perceus_codegen) fn emit_call_method(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    trait_hint: Option<&CalcitTrait>,
    receiver: &PerceusExpr,
    method: &str,
    args: &[PerceusExpr],
  ) -> Result<(), PerceusCodegenError> {
    let clean_method = method.trim_start_matches('.').trim_start_matches(':');
    let recv_eff = self.effective_type(receiver);
    let recv_ty = recv_eff.as_ref();

    if let CalcitTypeAnnotation::DynTrait(recv_trait) = recv_ty {
      let trait_key = self.registry.trait_canonical_key(recv_trait);
      let slots = self.registry.trait_method_slots(recv_trait);
      let (slot_idx, slot) = slots
        .iter()
        .enumerate()
        .find(|(_, s)| s.method_name == clean_method)
        .ok_or_else(|| {
          PerceusCodegenError::new(
            self.owner,
            format!("trait `{trait_key}` has no object-safe method `.{clean_method}`"),
          )
        })?;
      let method_sig = &slot.method_sig;
      if args.len() + 1 != method_sig.arg_types.len() {
        return Err(PerceusCodegenError::new(
          self.owner,
          format!(
            "dyn trait method `.{clean_method}` expects {} arguments (excluding receiver), got {}",
            method_sig.arg_types.len().saturating_sub(1),
            args.len()
          ),
        ));
      }
      let Some(info) = self.registry.dyn_traits.get(&trait_key) else {
        self.emit_expr(receiver)?;
        self.emit(Instruction::Call(FN_RC_DROP));
        for arg in args {
          self.emit_expr(arg)?;
          if arg.ownership.is_heap_managed() {
            self.emit(Instruction::Call(FN_RC_DROP));
          } else {
            self.emit(Instruction::Drop);
          }
        }
        self.emit(Instruction::Unreachable);
        return Ok(());
      };
      if info.vtables.is_empty() {
        self.emit_expr(receiver)?;
        self.emit(Instruction::Call(FN_RC_DROP));
        for arg in args {
          self.emit_expr(arg)?;
          if arg.ownership.is_heap_managed() {
            self.emit(Instruction::Call(FN_RC_DROP));
          } else {
            self.emit(Instruction::Drop);
          }
        }
        self.emit(Instruction::Unreachable);
        return Ok(());
      }

      let mut sig_params = Vec::with_capacity(method_sig.arg_types.len());
      sig_params.push(ValType::I32);
      for arg_ty in method_sig.arg_types.iter().skip(1) {
        sig_params.push(wasm_val_type(arg_ty.as_ref()));
      }
      let ret_val_ty = wasm_val_type(method_sig.return_type.as_ref());
      let sig_idx = self.intern_sig(sig_params, vec![ret_val_ty]);

      self.emit_expr(receiver)?;
      let dyn_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalSet(dyn_tmp));

      let mut arg_tmps = Vec::with_capacity(args.len());
      for (i, arg) in args.iter().enumerate() {
        let a_ty = wasm_val_type(method_sig.arg_types[i + 1].as_ref());
        self.emit_expr(arg)?;
        let tmp = self.alloc_local(a_ty);
        self.emit(Instruction::LocalSet(tmp));
        arg_tmps.push(tmp);
      }

      self.emit(Instruction::LocalGet(dyn_tmp));
      for tmp in arg_tmps {
        self.emit(Instruction::LocalGet(tmp));
      }
      self.emit(Instruction::LocalGet(dyn_tmp));
      self.emit(Instruction::I32Load(mem_i32(8)));
      if info.methods.len() > 1 {
        self.emit(Instruction::I32Const(info.methods.len() as i32));
        self.emit(Instruction::I32Mul);
      }
      let base_plus_slot = (info.table_base as i32) + (slot_idx as i32);
      if base_plus_slot != 0 {
        self.emit(Instruction::I32Const(base_plus_slot));
        self.emit(Instruction::I32Add);
      }
      self.emit(Instruction::CallIndirect {
        type_index: sig_idx,
        table_index: 0,
      });
      return Ok(());
    }

    let trait_hint_key = trait_hint.map(|t| self.registry.trait_canonical_key(t));
    if let Some(target) = self
      .registry
      .lookup_impl_method_target(recv_ty, trait_hint_key.as_deref(), clean_method)
    {
      let info = match target {
        ImplMethodTarget::ImplFn(idx) => self.impl_fns.get(*idx),
        ImplMethodTarget::UserFn(ns, def) => self.user_fns.get(&(ns.clone(), def.clone())),
      }
      .ok_or_else(|| PerceusCodegenError::new(self.owner, format!("unresolved impl method `.{clean_method}`")))?;
      if args.len() + 1 != info.param_types.len() {
        return Err(PerceusCodegenError::new(
          self.owner,
          format!(
            "method `.{clean_method}` expects {} arguments (excluding receiver), got {}",
            info.param_types.len().saturating_sub(1),
            args.len()
          ),
        ));
      }
      self.emit_expr(receiver)?;
      for arg in args {
        self.emit_expr(arg)?;
      }
      self.emit(Instruction::Call(info.func_idx));
      return Ok(());
    }

    if clean_method == "to-string" && args.is_empty() {
      if matches!(recv_ty, CalcitTypeAnnotation::TypeVar(_) | CalcitTypeAnnotation::Dynamic) {
        return Err(PerceusCodegenError::new(
          self.owner,
          format!("E_WASM_TARGET: `calcit.core/to-string` requires concrete receiver type evidence, got `{recv_eff}`"),
        ));
      }
      if matches!(
        recv_ty,
        CalcitTypeAnnotation::String
          | CalcitTypeAnnotation::Symbol
          | CalcitTypeAnnotation::Number
          | CalcitTypeAnnotation::Numeric(_)
          | CalcitTypeAnnotation::Bool
          | CalcitTypeAnnotation::Tag
      ) {
        self.emit_expr(receiver)?;
        let v_ty = wasm_val_type(recv_ty);
        let tmp = self.alloc_local(v_ty);
        self.emit(Instruction::LocalSet(tmp));
        let s_tmp = self.emit_local_to_str(tmp, recv_ty, false, false)?;
        self.emit(Instruction::LocalGet(s_tmp));
        return Ok(());
      }
    }

    let method = clean_method;
    if crate::perceus_codecs::try_emit_codec_method(self, expr_ty, receiver, recv_ty, method, args)? {
      return Ok(());
    }
    if crate::perceus_component::try_emit_wasi_method(self, expr_ty, receiver, recv_ty, method, args)? {
      return Ok(());
    }
    if matches!(recv_ty, CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_)) {
      return match method {
        "compare" => {
          self.expect_arity(".compare", args, 1)?;
          self.emit_generic_compare(receiver, &args[0])
        }
        "rem" => {
          self.expect_arity(".rem", args, 1)?;
          self.emit_number_rem_checked(receiver, &args[0])
        }
        "abs" => {
          self.expect_arity(".abs", args, 0)?;
          self.emit_expr(receiver)?;
          self.emit(Instruction::F64Abs);
          Ok(())
        }
        "floor" => {
          self.expect_arity(".floor", args, 0)?;
          self.emit_expr(receiver)?;
          self.emit(Instruction::F64Floor);
          Ok(())
        }
        "ceil" => {
          self.expect_arity(".ceil", args, 0)?;
          self.emit_expr(receiver)?;
          self.emit(Instruction::F64Ceil);
          Ok(())
        }
        "round" => {
          self.expect_arity(".round", args, 0)?;
          self.emit_expr(receiver)?;
          self.emit_round_half_away_from_zero();
          Ok(())
        }
        "empty" => {
          self.expect_arity(".empty", args, 0)?;
          self.emit_expr(receiver)?;
          self.emit(Instruction::Drop);
          self.emit(Instruction::F64Const(Ieee64::from(0.0)));
          Ok(())
        }
        _ => Err(PerceusCodegenError::new(
          self.owner,
          format!("unsupported Number method `.{method}` in Perceus RC WASM prototype backend"),
        )),
      };
    }

    if matches!(recv_ty, CalcitTypeAnnotation::String) {
      return match method {
        "len" | "count" => {
          self.expect_arity(".len", args, 0)?;
          self.emit_expr(receiver)?;
          self.emit(Instruction::Call(FN_STR_CHAR_COUNT));
          Ok(())
        }
        "empty?" => {
          self.expect_arity(".empty?", args, 0)?;
          self.emit_call_proc(expr_ty, CalcitProc::NativeStrEmpty, std::slice::from_ref(receiver))
        }
        "blank?" => {
          self.expect_arity(".blank?", args, 0)?;
          self.emit_str_is_blank(receiver)
        }
        "concat" => {
          self.expect_arity(".concat", args, 1)?;
          self.emit_expr(receiver)?;
          let a = self.alloc_local(ValType::I32);
          self.emit(Instruction::LocalSet(a));
          self.emit_expr(&args[0])?;
          let b = self.alloc_local(ValType::I32);
          self.emit(Instruction::LocalSet(b));
          self.emit(Instruction::LocalGet(a));
          self.emit(Instruction::LocalGet(b));
          self.emit(Instruction::Call(FN_STR_CONCAT));
          Ok(())
        }
        "compare" => {
          self.expect_arity(".compare", args, 1)?;
          self.emit_str_compare(receiver, &args[0])
        }
        "includes?" => {
          self.expect_arity(".includes?", args, 1)?;
          self.emit_str_includes(receiver, &args[0])
        }
        "contains?" | "contains-index?" => {
          self.expect_arity(".contains?", args, 1)?;
          self.emit_str_contains_index(receiver, &args[0])
        }
        "find-index" => {
          self.expect_arity(".find-index", args, 1)?;
          self.emit_str_find_index_optional(expr_ty, receiver, &args[0])
        }
        "get-char-code" => {
          self.expect_arity(".get-char-code", args, 0)?;
          self.emit_get_char_code(receiver)
        }
        "nth" | "get" => {
          self.expect_arity(".nth", args, 1)?;
          self.emit_str_nth_or_first(expr_ty, receiver, Some(&args[0]))
        }
        "first" => {
          self.expect_arity(".first", args, 0)?;
          self.emit_str_nth_or_first(expr_ty, receiver, None)
        }
        "last" => {
          self.expect_arity(".last", args, 0)?;
          self.emit_str_last(expr_ty, receiver)
        }
        "rest" => {
          self.expect_arity(".rest", args, 0)?;
          self.emit_str_rest(receiver)
        }
        "slice" | "subs" => {
          let mut full = Vec::with_capacity(1 + args.len());
          full.push(receiver.clone());
          full.extend_from_slice(args);
          self.emit_str_slice(&full)
        }
        "trim" => {
          let mut full = Vec::with_capacity(1 + args.len());
          full.push(receiver.clone());
          full.extend_from_slice(args);
          self.emit_str_trim(&full)
        }
        "replace" => {
          self.expect_arity(".replace", args, 2)?;
          self.emit_str_replace(receiver, &args[0], &args[1])
        }
        "starts-with?" => {
          self.expect_arity(".starts-with?", args, 1)?;
          self.emit_str_affix(receiver, &args[0], false)
        }
        "ends-with?" => {
          self.expect_arity(".ends-with?", args, 1)?;
          self.emit_str_affix(receiver, &args[0], true)
        }
        "strip-prefix" => {
          self.expect_arity(".strip-prefix", args, 1)?;
          self.emit_str_strip_affix(receiver, &args[0], false)
        }
        "strip-suffix" => {
          self.expect_arity(".strip-suffix", args, 1)?;
          self.emit_str_strip_affix(receiver, &args[0], true)
        }
        "pad-left" => {
          self.expect_arity(".pad-left", args, 2)?;
          self.emit_str_pad(receiver, &args[0], &args[1], true)
        }
        "pad-right" => {
          self.expect_arity(".pad-right", args, 2)?;
          self.emit_str_pad(receiver, &args[0], &args[1], false)
        }
        "escape" => {
          self.expect_arity(".escape", args, 0)?;
          self.emit_str_escape(receiver)
        }
        "split" => {
          self.expect_arity(".split", args, 1)?;
          self.emit_str_split(receiver, &args[0], false)
        }
        "split-lines" => {
          self.expect_arity(".split-lines", args, 0)?;
          self.emit_str_split_lines(receiver)
        }
        "utf8-byte-count" => {
          self.expect_arity(".utf8-byte-count", args, 0)?;
          self.emit_call_proc(expr_ty, CalcitProc::NativeStrUtf8ByteCount, std::slice::from_ref(receiver))
        }
        "to-utf8-bytes" => {
          self.expect_arity(".to-utf8-bytes", args, 0)?;
          self.emit_buffer_recode(receiver, DESC_BUFFER)
        }
        "parse-float" => {
          self.expect_arity(".parse-float", args, 0)?;
          self.emit_parse_float_result(expr_ty, receiver)
        }
        "empty" => {
          self.expect_arity(".empty", args, 0)?;
          self.emit_expr(receiver)?;
          if !receiver.borrowed {
            self.emit(Instruction::Call(FN_RC_DROP));
          } else {
            self.emit(Instruction::Drop);
          }
          let (addr, len) = self.registry.lookup_string(b"");
          self.emit(Instruction::I32Const(addr));
          self.emit(Instruction::I32Const(len));
          self.emit(Instruction::Call(FN_STR_FROM_RODATA));
          Ok(())
        }
        _ => Err(PerceusCodegenError::new(
          self.owner,
          format!("unsupported String method `.{method}` in Perceus RC WASM prototype backend"),
        )),
      };
    }

    if matches!(recv_ty, CalcitTypeAnnotation::Buffer) {
      return match method {
        "len" | "count" | "byte-length" => {
          self.expect_arity(".len", args, 0)?;
          self.emit_list_count(receiver)
        }
        "empty?" => {
          self.expect_arity(".empty?", args, 0)?;
          self.emit_list_empty(receiver)
        }
        "to-utf8" => {
          self.expect_arity(".to-utf8", args, 0)?;
          self.emit_buffer_to_utf8(expr_ty, receiver)
        }
        "to-bytes" => {
          self.expect_arity(".to-bytes", args, 0)?;
          self.emit_buffer_to_bytes(receiver)
        }
        "get" => {
          self.expect_arity(".get", args, 1)?;
          self.emit_buffer_get(expr_ty, receiver, &args[0])
        }
        "get-or" => {
          self.expect_arity(".get-or", args, 2)?;
          self.emit_buffer_get_or(receiver, &args[0], &args[1])
        }
        "slice" => {
          let mut full = Vec::with_capacity(1 + args.len());
          full.push(receiver.clone());
          full.extend(args.iter().cloned());
          self.emit_buffer_slice(&full)
        }
        "concat" => {
          self.expect_arity(".concat", args, 1)?;
          self.emit_buffer_concat(receiver, &args[0])
        }
        _ => Err(PerceusCodegenError::new(
          self.owner,
          format!("unsupported Buffer method `.{method}` in Perceus RC WASM prototype backend"),
        )),
      };
    }

    if extract_list_elem_type(recv_ty).is_some() {
      return match method {
        "len" | "count" => {
          self.expect_arity(".len", args, 0)?;
          self.emit_list_count(receiver)
        }
        "empty?" => {
          self.expect_arity(".empty?", args, 0)?;
          self.emit_list_empty(receiver)
        }
        "empty" => {
          self.expect_arity(".empty", args, 0)?;
          self.emit_expr(receiver)?;
          self.emit(Instruction::Call(FN_RC_DROP));
          self.emit_list_literal(recv_ty, None, &[])
        }
        "get" | "nth" => {
          self.expect_arity(".get", args, 1)?;
          self.emit_list_nth_optional(expr_ty, receiver, &args[0])
        }
        "get-or" => {
          self.expect_arity(".get-or", args, 2)?;
          self.emit_list_get_or(expr_ty, receiver, &args[0], &args[1])
        }
        "update" => {
          self.expect_arity(".update", args, 2)?;
          self.emit_core_update(expr_ty, receiver, &args[0], &args[1])
        }
        "first" => {
          self.expect_arity(".first", args, 0)?;
          self.emit_list_edge_optional(expr_ty, receiver, false)
        }
        "last" => {
          self.expect_arity(".last", args, 0)?;
          self.emit_list_edge_optional(expr_ty, receiver, true)
        }
        "rest" => {
          self.expect_arity(".rest", args, 0)?;
          self.emit_list_rest(expr_ty, receiver)
        }
        "butlast" => {
          self.expect_arity(".butlast", args, 0)?;
          self.emit_list_butlast(receiver)
        }
        "reverse" => {
          self.expect_arity(".reverse", args, 0)?;
          self.emit_list_reverse(receiver)
        }
        "slice" => {
          let mut full = Vec::with_capacity(1 + args.len());
          full.push(receiver.clone());
          full.extend_from_slice(args);
          self.emit_list_slice(&full)
        }
        "append" => {
          self.expect_arity(".append", args, 1)?;
          self.emit_list_push(receiver, &args[0], false)
        }
        "prepend" => {
          self.expect_arity(".prepend", args, 1)?;
          self.emit_list_push(receiver, &args[0], true)
        }
        "assoc" => {
          self.expect_arity(".assoc", args, 2)?;
          self.emit_list_assoc(expr_ty, receiver, &args[0], &args[1])
        }
        "dissoc" => {
          self.expect_arity(".dissoc", args, 1)?;
          self.emit_list_dissoc(receiver, &args[0])
        }
        "contains?" | "contains-index?" => {
          self.expect_arity(".contains?", args, 1)?;
          self.emit_list_contains_index(receiver, &args[0])
        }
        "includes?" => {
          self.expect_arity(".includes?", args, 1)?;
          self.emit_list_includes(receiver, &args[0])
        }
        "map" => {
          self.expect_arity(".map", args, 1)?;
          self.emit_list_map(expr_ty, receiver, &args[0])
        }
        "map-indexed" => {
          self.expect_arity(".map-indexed", args, 1)?;
          self.emit_list_map_indexed(expr_ty, receiver, &args[0])
        }
        "flat-map" => {
          self.expect_arity(".flat-map", args, 1)?;
          self.emit_list_flat_map(expr_ty, receiver, &args[0])
        }
        "filter" => {
          self.expect_arity(".filter", args, 1)?;
          self.emit_list_filter(expr_ty, receiver, &args[0])
        }
        "any?" => {
          self.expect_arity(".any?", args, 1)?;
          self.emit_collection_every_or_any(receiver, &args[0], false)
        }
        "every?" => {
          self.expect_arity(".every?", args, 1)?;
          self.emit_collection_every_or_any(receiver, &args[0], true)
        }
        "each" => {
          self.expect_arity(".each", args, 1)?;
          self.emit_list_each(receiver, &args[0])
        }
        "fold" | "foldl" | "reduce" => {
          self.expect_arity(".foldl", args, 2)?;
          self.emit_list_foldl(expr_ty, receiver, &args[0], &args[1])
        }
        "find" => {
          self.expect_arity(".find", args, 1)?;
          self.emit_list_find(expr_ty, receiver, &args[0], false)
        }
        "find-index" => {
          self.expect_arity(".find-index", args, 1)?;
          self.emit_list_find(expr_ty, receiver, &args[0], true)
        }
        "sort" => {
          let mut full = Vec::with_capacity(1 + args.len());
          full.push(receiver.clone());
          full.extend_from_slice(args);
          self.emit_list_sort(&full)
        }
        "sort-by" => {
          self.expect_arity(".sort-by", args, 1)?;
          self.emit_list_sort_by(receiver, &args[0])
        }
        "join-string" | "join" => {
          self.expect_arity(".join-string", args, 1)?;
          self.emit_list_join_string(receiver, &args[0])
        }
        "max" => {
          self.expect_arity(".max", args, 0)?;
          self.emit_collection_min_max(expr_ty, receiver, true)
        }
        "min" => {
          self.expect_arity(".min", args, 0)?;
          self.emit_collection_min_max(expr_ty, receiver, false)
        }
        "to-list" => {
          self.expect_arity(".to-list", args, 0)?;
          self.emit_expr(receiver)
        }
        _ => Err(PerceusCodegenError::new(
          self.owner,
          format!("unsupported List method `.{method}` in Perceus RC WASM prototype backend"),
        )),
      };
    }

    if extract_set_elem_type(recv_ty).is_some() {
      return match method {
        "len" | "count" => {
          self.expect_arity(".len", args, 0)?;
          self.emit_list_count(receiver)
        }
        "empty?" => {
          self.expect_arity(".empty?", args, 0)?;
          self.emit_list_empty(receiver)
        }
        "empty" => {
          self.expect_arity(".empty", args, 0)?;
          self.emit_expr(receiver)?;
          self.emit(Instruction::Call(FN_RC_DROP));
          self.emit_set_literal(recv_ty, None, &[])
        }
        "includes?" | "contains?" => {
          self.expect_arity(".includes?", args, 1)?;
          self.emit_set_contains(receiver, &args[0])
        }
        "include" => {
          if args.is_empty() {
            return Err(PerceusCodegenError::new(self.owner, "`.include` requires at least 1 argument"));
          }
          self.emit_set_include(expr_ty, receiver, args)
        }
        "exclude" => {
          if args.is_empty() {
            return Err(PerceusCodegenError::new(self.owner, "`.exclude` requires at least 1 argument"));
          }
          self.emit_set_exclude(receiver, args)
        }
        "union" => {
          self.expect_arity(".union", args, 1)?;
          self.emit_set_union(expr_ty, receiver, &args[0])
        }
        "difference" => {
          self.expect_arity(".difference", args, 1)?;
          self.emit_set_difference(receiver, &args[0])
        }
        "intersection" => {
          self.expect_arity(".intersection", args, 1)?;
          self.emit_set_intersection(expr_ty, receiver, &args[0])
        }
        "to-list" => {
          self.expect_arity(".to-list", args, 0)?;
          self.emit_set_to_list(receiver)
        }
        "max" => {
          self.expect_arity(".max", args, 0)?;
          self.emit_collection_min_max(expr_ty, receiver, true)
        }
        "min" => {
          self.expect_arity(".min", args, 0)?;
          self.emit_collection_min_max(expr_ty, receiver, false)
        }
        "any?" => {
          self.expect_arity(".any?", args, 1)?;
          self.emit_collection_every_or_any(receiver, &args[0], false)
        }
        "every?" => {
          self.expect_arity(".every?", args, 1)?;
          self.emit_collection_every_or_any(receiver, &args[0], true)
        }
        "filter" => {
          self.expect_arity(".filter", args, 1)?;
          self.emit_list_filter(expr_ty, receiver, &args[0])
        }
        "foldl" => {
          self.expect_arity(".foldl", args, 2)?;
          self.emit_list_foldl(expr_ty, receiver, &args[0], &args[1])
        }
        _ => Err(PerceusCodegenError::new(
          self.owner,
          format!("unsupported Set method `.{method}` in Perceus RC WASM prototype backend"),
        )),
      };
    }

    if let Some((map_k, map_v)) = extract_map_kv_types(recv_ty) {
      return match method {
        "len" | "count" => {
          self.expect_arity(".len", args, 0)?;
          self.emit_list_count(receiver)
        }
        "empty?" => {
          self.expect_arity(".empty?", args, 0)?;
          self.emit_list_empty(receiver)
        }
        "empty" => {
          self.expect_arity(".empty", args, 0)?;
          self.emit_expr(receiver)?;
          self.emit(Instruction::Call(FN_RC_DROP));
          self.emit_map_literal(recv_ty, map_k.as_ref(), map_v.as_ref(), &[])
        }
        "get" => {
          self.expect_arity(".get", args, 1)?;
          self.emit_map_get_optional(expr_ty, receiver, &args[0])
        }
        "get-or" => {
          self.expect_arity(".get-or", args, 2)?;
          let key_eff = self.effective_type(&args[0]);
          let merged_k = merge_type_evidence(&map_k, &key_eff);
          let k_val_ty = wasm_val_type(merged_k.as_ref());
          let k_is_heap = classify_ownership(merged_k.as_ref()).is_heap_managed() && k_val_ty == ValType::I32;
          let val_ty = wasm_val_type(expr_ty);
          let val_is_heap = classify_ownership(map_v.as_ref()).is_heap_managed() && val_ty == ValType::I32;
          let def_eff = self.effective_type(&args[1]);
          let def_is_heap = effective_ownership(args[1].ownership, def_eff.as_ref()).is_heap_managed() && val_ty == ValType::I32;

          self.emit_expr(receiver)?;
          let map_tmp = self.alloc_local(ValType::I32);
          self.emit(Instruction::LocalSet(map_tmp));

          self.emit_expr_coerced(&args[0], merged_k.as_ref())?;
          let k_tmp = self.alloc_local(k_val_ty);
          self.emit(Instruction::LocalSet(k_tmp));

          self.emit_expr_coerced(&args[1], expr_ty)?;
          let def_tmp = self.alloc_local(val_ty);
          self.emit(Instruction::LocalSet(def_tmp));

          let idx_tmp = self.alloc_local(ValType::I32);
          self.emit_map_find_index_with_depth(map_tmp, k_tmp, merged_k.as_ref(), 0)?;
          self.emit(Instruction::LocalSet(idx_tmp));
          if k_is_heap {
            self.emit_rc_drop(k_tmp);
          }

          self.emit(Instruction::LocalGet(idx_tmp));
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::I32GeS);
          self.emit(Instruction::If(BlockType::Result(val_ty)));
          self.block_depth += 1;
          {
            let v_tmp = self.alloc_local(val_ty);
            self.emit_slot_addr(map_tmp, idx_tmp, 4);
            self.emit_load_slot(24, val_ty);
            self.emit(Instruction::LocalSet(v_tmp));
            if val_is_heap {
              self.emit_rc_dup(v_tmp);
            }
            if !receiver.borrowed {
              self.emit_rc_drop(map_tmp);
            }
            if def_is_heap {
              self.emit_rc_drop(def_tmp);
            }
            self.emit(Instruction::LocalGet(v_tmp));
          }
          self.emit(Instruction::Else);
          {
            if !receiver.borrowed {
              self.emit_rc_drop(map_tmp);
            }
            self.emit(Instruction::LocalGet(def_tmp));
          }
          self.emit(Instruction::End);
          self.block_depth -= 1;
          Ok(())
        }
        "update" => {
          self.expect_arity(".update", args, 2)?;
          self.emit_core_update(expr_ty, receiver, &args[0], &args[1])
        }
        "contains-key?" | "contains?" => {
          self.expect_arity(".contains-key?", args, 1)?;
          self.emit_map_contains(receiver, &args[0])
        }
        "includes?" => {
          self.expect_arity(".includes?", args, 1)?;
          self.emit_map_includes(receiver, &args[0])
        }
        "keys" => {
          self.expect_arity(".keys", args, 0)?;
          self.emit_map_keys(expr_ty, receiver)
        }
        "to-pairs" => {
          self.expect_arity(".to-pairs", args, 0)?;
          self.emit_map_to_pairs(expr_ty, receiver, true)
        }
        "to-list" => {
          self.expect_arity(".to-list", args, 0)?;
          self.emit_map_to_pairs(expr_ty, receiver, false)
        }
        "merge" => {
          self.expect_arity(".merge", args, 1)?;
          self.emit_map_merge(expr_ty, receiver, &args[0])
        }
        "filter-map-kv" => {
          self.expect_arity(".filter-map-kv", args, 1)?;
          self.emit_map_filter_map_kv(expr_ty, receiver, &args[0])
        }
        "filter" => {
          self.expect_arity(".filter", args, 1)?;
          self.emit_map_filter(expr_ty, receiver, &args[0])
        }
        "foldl" => {
          self.expect_arity(".foldl", args, 2)?;
          self.emit_list_foldl(expr_ty, receiver, &args[0], &args[1])
        }
        "any?" => {
          self.expect_arity(".any?", args, 1)?;
          self.emit_collection_every_or_any(receiver, &args[0], false)
        }
        "every?" => {
          self.expect_arity(".every?", args, 1)?;
          self.emit_collection_every_or_any(receiver, &args[0], true)
        }
        "assoc" => {
          if args.len() < 2 || !args.len().is_multiple_of(2) {
            return Err(PerceusCodegenError::new(
              self.owner,
              format!("`.assoc` on Map expects key/value pairs, got {} argument(s)", args.len()),
            ));
          }
          self.emit_map_assoc(expr_ty, receiver, args)
        }
        "dissoc" => {
          if args.is_empty() {
            return Err(PerceusCodegenError::new(self.owner, "`.dissoc` on Map requires at least 1 key"));
          }
          self.emit_map_dissoc(receiver, args)
        }
        _ if args.is_empty() && matches!(map_k.as_ref(), CalcitTypeAnnotation::Tag | CalcitTypeAnnotation::Never) => {
          self.emit_map_tag_get_optional(expr_ty, receiver, method)
        }
        _ => Err(PerceusCodegenError::new(
          self.owner,
          format!("unsupported Map method `.{method}` in Perceus RC WASM prototype backend"),
        )),
      };
    }

    if let Ok(s_layout) = self.resolve_struct_layout(None, recv_ty, None) {
      match method {
        "len" | "count" => {
          self.expect_arity(".len", args, 0)?;
          let n = s_layout.fields.len() as f64;
          self.emit_expr(receiver)?;
          self.emit(Instruction::Call(FN_RC_DROP));
          self.emit(Instruction::F64Const(Ieee64::from(n)));
          return Ok(());
        }
        "contains-field?" | "contains?" => {
          self.expect_arity(".contains-field?", args, 1)?;
          return self.emit_struct_contains_field(receiver, &args[0]);
        }
        "to-map" => {
          self.expect_arity(".to-map", args, 0)?;
          return self.emit_struct_to_map(expr_ty, receiver);
        }
        "update" => {
          self.expect_arity(".update", args, 2)?;
          return self.emit_core_update(expr_ty, receiver, &args[0], &args[1]);
        }
        _ => {}
      }
    }

    if recv_ty.resolve_to_fn().is_some() && method == "call" {
      return self.emit_call_dynamic(expr_ty, receiver, args);
    }

    if extract_ref_payload_type(recv_ty).is_some() && method == "deref" {
      self.expect_arity(".deref", args, 0)?;
      return self.emit_ref_deref(expr_ty, receiver);
    }

    if let Ok(e_layout) = self.resolve_enum_layout(None, recv_ty, None) {
      match method {
        "some?" | "none?" | "ok?" | "err?" => {
          self.expect_arity(method, args, 0)?;
          let tag_name = method.trim_end_matches('?');
          let v_idx = e_layout
            .resolve_variant_index(&EdnTag::new(tag_name), None)
            .ok_or_else(|| PerceusCodegenError::new(self.owner, format!("enum does not have `:{tag_name}` for `.{method}`")))?;
          self.emit_expr(receiver)?;
          let r_tmp = self.alloc_local(ValType::I32);
          self.emit(Instruction::LocalTee(r_tmp));
          self.emit(Instruction::I32Load(mem_i32(8)));
          self.emit(Instruction::I32Const(v_idx as i32));
          self.emit(Instruction::I32Eq);
          let res_tmp = self.alloc_local(ValType::I32);
          self.emit(Instruction::LocalSet(res_tmp));
          self.emit(Instruction::LocalGet(r_tmp));
          self.emit(Instruction::Call(FN_RC_DROP));
          self.emit(Instruction::LocalGet(res_tmp));
          return Ok(());
        }
        "unwrap" | "unwrap-or" => {
          let active_tag = if e_layout.resolve_variant_index(&EdnTag::new("some"), None).is_some() {
            "some"
          } else {
            "ok"
          };
          let v_idx = e_layout
            .resolve_variant_index(&EdnTag::new(active_tag), None)
            .ok_or_else(|| PerceusCodegenError::new(self.owner, format!("enum cannot resolve `:{active_tag}` for `.{method}`")))?;
          let val_ty = wasm_val_type(expr_ty);
          let val_is_heap = classify_ownership(expr_ty).is_heap_managed();

          if method == "unwrap" {
            self.expect_arity(".unwrap", args, 0)?;
            if active_tag == "some" {
              match &receiver.kind {
                PerceusExprKind::CallMethod {
                  receiver: inner_recv,
                  method: inner_m,
                  args: inner_args,
                } if matches!(inner_m.as_ref(), "get" | "nth") && inner_args.len() == 1 => {
                  let inner_recv_eff = self.effective_type(inner_recv);
                  if let Some(elem_ty) = extract_list_elem_type(inner_recv_eff.as_ref())
                    && wasm_val_type(elem_ty.as_ref()) == val_ty
                    && classify_ownership(elem_ty.as_ref()).is_heap_managed() == val_is_heap
                  {
                    return self.emit_list_get_unwrap(expr_ty, inner_recv, &inner_args[0]);
                  }
                  if matches!(inner_recv_eff.as_ref(), CalcitTypeAnnotation::Buffer) && val_ty == ValType::F64 {
                    return self.emit_buffer_get_unwrap(inner_recv, &inner_args[0]);
                  }
                }
                PerceusExprKind::CallProc {
                  proc: CalcitProc::NativeBufferGet,
                  args: inner_args,
                } if inner_args.len() == 2 && val_ty == ValType::F64 => {
                  return self.emit_buffer_get_unwrap(&inner_args[0], &inner_args[1]);
                }
                _ => {}
              }
            }
            self.emit_expr(receiver)?;
            let r_tmp = self.alloc_local(ValType::I32);
            self.emit(Instruction::LocalTee(r_tmp));
            self.emit(Instruction::I32Load(mem_i32(8)));
            self.emit(Instruction::I32Const(v_idx as i32));
            self.emit(Instruction::I32Eq);
            self.emit(Instruction::If(BlockType::Result(val_ty)));
            self.block_depth += 1;
            {
              let v_tmp = self.alloc_local(val_ty);
              self.emit(Instruction::LocalGet(r_tmp));
              self.emit_load_slot(EnumLayout::payload_offset(0), val_ty);
              self.emit(Instruction::LocalSet(v_tmp));
              if val_is_heap {
                self.emit(Instruction::LocalGet(v_tmp));
                self.emit(Instruction::Call(FN_RC_DUP));
              }
              self.emit(Instruction::LocalGet(r_tmp));
              self.emit(Instruction::Call(FN_RC_DROP));
              self.emit(Instruction::LocalGet(v_tmp));
            }
            self.emit(Instruction::Else);
            self.emit(Instruction::Unreachable);
            self.emit(Instruction::End);
            self.block_depth -= 1;
            return Ok(());
          } else {
            self.expect_arity(".unwrap-or", args, 1)?;
            if active_tag == "some" {
              match &receiver.kind {
                PerceusExprKind::CallMethod {
                  receiver: inner_recv,
                  method: inner_m,
                  args: inner_args,
                } if matches!(inner_m.as_ref(), "get" | "nth") && inner_args.len() == 1 => {
                  let inner_recv_eff = self.effective_type(inner_recv);
                  if let Some(elem_ty) = extract_list_elem_type(inner_recv_eff.as_ref())
                    && wasm_val_type(elem_ty.as_ref()) == val_ty
                    && classify_ownership(elem_ty.as_ref()).is_heap_managed() == val_is_heap
                  {
                    return self.emit_list_get_or(expr_ty, inner_recv, &inner_args[0], &args[0]);
                  }
                  if matches!(inner_recv_eff.as_ref(), CalcitTypeAnnotation::Buffer) && val_ty == ValType::F64 {
                    return self.emit_buffer_get_or(inner_recv, &inner_args[0], &args[0]);
                  }
                }
                PerceusExprKind::CallDirect {
                  callee_ns,
                  callee_def,
                  args: inner_args,
                } if inner_args.len() == 2
                  && ((callee_ns.as_ref() == "calcit.internal" && callee_def.as_ref() == "&seq-list-nth")
                    || (callee_ns.as_ref() == "calcit.core" && matches!(callee_def.as_ref(), "nth" | "get"))) =>
                {
                  let inner_recv_eff = self.effective_type(&inner_args[0]);
                  if let Some(elem_ty) = extract_list_elem_type(inner_recv_eff.as_ref())
                    && wasm_val_type(elem_ty.as_ref()) == val_ty
                    && classify_ownership(elem_ty.as_ref()).is_heap_managed() == val_is_heap
                  {
                    return self.emit_list_get_or(expr_ty, &inner_args[0], &inner_args[1], &args[0]);
                  }
                }
                PerceusExprKind::CallProc {
                  proc: CalcitProc::NativeBufferGet,
                  args: inner_args,
                } if inner_args.len() == 2 && val_ty == ValType::F64 => {
                  return self.emit_buffer_get_or(&inner_args[0], &inner_args[1], &args[0]);
                }
                _ => {}
              }
            }
            let map_get_pair = match &receiver.kind {
              PerceusExprKind::CallMethod {
                receiver: inner_recv,
                method: inner_m,
                args: inner_args,
              } if inner_m.as_ref() == "get" && inner_args.len() == 1 => Some((inner_recv.as_ref(), &inner_args[0])),
              PerceusExprKind::CallProc {
                proc: CalcitProc::NativeMapGet,
                args: inner_args,
              } if inner_args.len() == 2 => Some((&inner_args[0], &inner_args[1])),
              _ => None,
            };
            if active_tag == "some"
              && let Some((map_expr, key_expr)) = map_get_pair
              && let map_eff = self.effective_type(map_expr)
              && let Some((raw_k, raw_v)) = extract_map_kv_types(map_eff.as_ref())
              && wasm_val_type(raw_v.as_ref()) == val_ty
              && classify_ownership(raw_v.as_ref()).is_heap_managed() == val_is_heap
            {
              let key_eff = self.effective_type(key_expr);
              let merged_k = merge_type_evidence(&raw_k, &key_eff);
              let k_val_ty = wasm_val_type(merged_k.as_ref());
              let k_is_heap = classify_ownership(merged_k.as_ref()).is_heap_managed();
              let def_eff = self.effective_type(&args[0]);
              let def_is_heap = effective_ownership(args[0].ownership, def_eff.as_ref()).is_heap_managed();
              let is_dominating_let_init = self.let_init_dominating_depth == Some(self.block_depth);
              let map_local_info = self.peel_local_wasm_idx(map_expr);
              let key_local_info = (!k_is_heap).then(|| self.peel_local_wasm_idx(key_expr)).flatten();

              let can_elide_dup_drop = if let PerceusExprKind::Dup { local, body, .. } = &map_expr.kind
                && matches!(&body.kind, PerceusExprKind::Local { sym, idx } if *idx == local.idx && sym == &local.sym)
              {
                let trivial_not_map = |e: &PerceusExpr| match &e.kind {
                  PerceusExprKind::Literal(_) => true,
                  PerceusExprKind::Local { sym, idx } => !(*idx == local.idx && sym == &local.sym),
                  _ => false,
                };
                trivial_not_map(key_expr) && trivial_not_map(&args[0])
              } else {
                false
              };

              let map_tmp = self.alloc_local(ValType::I32);
              let needs_map_drop = if can_elide_dup_drop {
                let (_, map_wasm_idx) = map_local_info.as_ref().expect("dup local resolved");
                self.emit(Instruction::LocalGet(*map_wasm_idx));
                self.emit(Instruction::LocalSet(map_tmp));
                false
              } else {
                self.emit_expr(map_expr)?;
                self.emit(Instruction::LocalSet(map_tmp));
                !map_expr.borrowed
              };

              self.emit_expr_coerced(key_expr, merged_k.as_ref())?;
              let k_tmp = self.alloc_local(k_val_ty);
              self.emit(Instruction::LocalSet(k_tmp));

              self.emit_expr(&args[0])?;
              let def_tmp = self.alloc_local(val_ty);
              self.emit(Instruction::LocalSet(def_tmp));

              let idx_tmp = self.alloc_local(ValType::I32);
              if let (Some((_, m_idx)), Some((_, k_idx))) = (&map_local_info, &key_local_info)
                && let Some(cached_idx) = self.lookup_cached_map_index(*m_idx, *k_idx)
              {
                self.emit(Instruction::LocalGet(cached_idx));
                self.emit(Instruction::LocalSet(idx_tmp));
              } else {
                self.emit_map_find_index_with_depth(map_tmp, k_tmp, merged_k.as_ref(), 0)?;
                self.emit(Instruction::LocalSet(idx_tmp));
                if is_dominating_let_init && let (Some((_, m_idx)), Some((_, k_idx))) = (&map_local_info, &key_local_info) {
                  self.pending_let_map_lookups.push((*m_idx, *k_idx, idx_tmp));
                }
              }
              if k_is_heap {
                self.emit_rc_drop(k_tmp);
              }

              self.emit(Instruction::LocalGet(idx_tmp));
              self.emit(Instruction::I32Const(0));
              self.emit(Instruction::I32GeS);
              self.emit(Instruction::If(BlockType::Result(val_ty)));
              self.block_depth += 1;
              {
                let v_tmp = self.alloc_local(val_ty);
                self.emit_slot_addr(map_tmp, idx_tmp, 4);
                self.emit_load_slot(24, val_ty);
                self.emit(Instruction::LocalSet(v_tmp));
                if val_is_heap {
                  self.emit_rc_dup(v_tmp);
                }
                if needs_map_drop {
                  self.emit_rc_drop(map_tmp);
                }
                if def_is_heap {
                  self.emit_rc_drop(def_tmp);
                }
                self.emit(Instruction::LocalGet(v_tmp));
              }
              self.emit(Instruction::Else);
              {
                if needs_map_drop {
                  self.emit_rc_drop(map_tmp);
                }
                self.emit(Instruction::LocalGet(def_tmp));
              }
              self.emit(Instruction::End);
              self.block_depth -= 1;
              return Ok(());
            }

            let def_eff = self.effective_type(&args[0]);
            let def_is_heap = effective_ownership(args[0].ownership, def_eff.as_ref()).is_heap_managed();
            self.emit_expr(receiver)?;
            let r_tmp = self.alloc_local(ValType::I32);
            self.emit(Instruction::LocalSet(r_tmp));
            self.emit_expr(&args[0])?;
            let def_tmp = self.alloc_local(val_ty);
            self.emit(Instruction::LocalSet(def_tmp));

            self.emit(Instruction::LocalGet(r_tmp));
            self.emit(Instruction::I32Load(mem_i32(8)));
            self.emit(Instruction::I32Const(v_idx as i32));
            self.emit(Instruction::I32Eq);
            self.emit(Instruction::If(BlockType::Result(val_ty)));
            self.block_depth += 1;
            {
              let v_tmp = self.alloc_local(val_ty);
              self.emit(Instruction::LocalGet(r_tmp));
              self.emit_load_slot(EnumLayout::payload_offset(0), val_ty);
              self.emit(Instruction::LocalSet(v_tmp));
              if val_is_heap {
                self.emit(Instruction::LocalGet(v_tmp));
                self.emit(Instruction::Call(FN_RC_DUP));
              }
              self.emit(Instruction::LocalGet(r_tmp));
              self.emit(Instruction::Call(FN_RC_DROP));
              if def_is_heap {
                self.emit(Instruction::LocalGet(def_tmp));
                self.emit(Instruction::Call(FN_RC_DROP));
              }
              self.emit(Instruction::LocalGet(v_tmp));
            }
            self.emit(Instruction::Else);
            {
              self.emit(Instruction::LocalGet(r_tmp));
              self.emit(Instruction::Call(FN_RC_DROP));
              self.emit(Instruction::LocalGet(def_tmp));
            }
            self.emit(Instruction::End);
            self.block_depth -= 1;
            return Ok(());
          }
        }
        "unwrap-err" => {
          self.expect_arity(".unwrap-err", args, 0)?;
          let v_idx = e_layout
            .resolve_variant_index(&EdnTag::new("err"), None)
            .ok_or_else(|| PerceusCodegenError::new(self.owner, "enum cannot resolve `:err` for `.unwrap-err`".to_owned()))?;
          let val_ty = wasm_val_type(expr_ty);
          let val_is_heap = classify_ownership(expr_ty).is_heap_managed();
          self.emit_expr(receiver)?;
          let r_tmp = self.alloc_local(ValType::I32);
          self.emit(Instruction::LocalTee(r_tmp));
          self.emit(Instruction::I32Load(mem_i32(8)));
          self.emit(Instruction::I32Const(v_idx as i32));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::If(BlockType::Result(val_ty)));
          self.block_depth += 1;
          {
            let v_tmp = self.alloc_local(val_ty);
            self.emit(Instruction::LocalGet(r_tmp));
            self.emit_load_slot(EnumLayout::payload_offset(0), val_ty);
            self.emit(Instruction::LocalSet(v_tmp));
            if val_is_heap {
              self.emit(Instruction::LocalGet(v_tmp));
              self.emit(Instruction::Call(FN_RC_DUP));
            }
            self.emit(Instruction::LocalGet(r_tmp));
            self.emit(Instruction::Call(FN_RC_DROP));
            self.emit(Instruction::LocalGet(v_tmp));
          }
          self.emit(Instruction::Else);
          self.emit(Instruction::Unreachable);
          self.emit(Instruction::End);
          self.block_depth -= 1;
          return Ok(());
        }
        "or" => {
          self.expect_arity(".or", args, 1)?;
          return self.emit_option_or_result_or(expr_ty, receiver, &args[0]);
        }
        "zip" => {
          self.expect_arity(".zip", args, 1)?;
          return self.emit_option_zip(expr_ty, receiver, &args[0]);
        }
        "ok-or" => {
          self.expect_arity(".ok-or", args, 1)?;
          return self.emit_option_ok_or(expr_ty, receiver, &args[0]);
        }
        "foldl" if e_layout.resolve_variant_index(&EdnTag::new("some"), None).is_some() => {
          self.expect_arity(".foldl", args, 2)?;
          return self.emit_option_foldl(expr_ty, receiver, &args[0], &args[1]);
        }
        "map" | "and-then" | "map-err" | "or-else" | "filter" => {
          self.expect_arity(method, args, 1)?;
          return self.emit_option_result_combinator(expr_ty, receiver, method, &args[0]);
        }
        "contains?" | "contains-index?" => {
          self.expect_arity(".contains?", args, 1)?;
          return self.emit_enum_contains(receiver, &args[0], method == "contains-index?");
        }
        "update" => {
          self.expect_arity(".update", args, 2)?;
          return self.emit_core_update(expr_ty, receiver, &args[0], &args[1]);
        }
        _ => {}
      }
    }

    if is_anonymous_enum_type_or_def(None, recv_ty) {
      if matches!(method, "contains?" | "contains-index?") {
        self.expect_arity(".contains?", args, 1)?;
        return self.emit_enum_contains(receiver, &args[0], method == "contains-index?");
      }
      if method == "update" {
        self.expect_arity(".update", args, 2)?;
        return self.emit_core_update(expr_ty, receiver, &args[0], &args[1]);
      }
    }

    if args.is_empty()
      && let Ok(s_layout) = self.resolve_struct_layout(None, recv_ty, None)
      && let Some(idx) = s_layout.resolve_field_index(&EdnTag::new(method), None)
    {
      let f_layout = &s_layout.fields[idx];
      let offset = s_layout.field_offset(idx);
      self.emit_expr(receiver)?;
      let target_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalTee(target_tmp));
      self.emit_load_slot(offset, f_layout.val_type);
      let val_tmp = self.alloc_local(f_layout.val_type);
      self.emit(Instruction::LocalSet(val_tmp));
      if f_layout.ownership.is_heap_managed() {
        self.emit(Instruction::LocalGet(val_tmp));
        self.emit(Instruction::Call(FN_RC_DUP));
      }
      if receiver.ownership.is_heap_managed() {
        self.emit(Instruction::LocalGet(target_tmp));
        self.emit(Instruction::Call(FN_RC_DROP));
      }
      self.emit(Instruction::LocalGet(val_tmp));
      return Ok(());
    }

    if clean_method == "eq?" && args.len() == 1 && matches!(recv_ty, CalcitTypeAnnotation::Symbol) {
      return self.emit_equals_proc(&[receiver.clone(), args[0].clone()]);
    }
    if clean_method == "compare" && args.len() == 1 && matches!(recv_ty, CalcitTypeAnnotation::Symbol) {
      return self.emit_str_compare(receiver, &args[0]);
    }
    if clean_method == "hash" && args.is_empty() {
      return self.emit_hash_proc(receiver);
    }
    if clean_method == "debug" && args.is_empty() {
      return self.emit_call_proc(expr_ty, CalcitProc::NativeStr, std::slice::from_ref(receiver));
    }
    if clean_method == "count" && args.is_empty() {
      if self.registry.resolve_struct_template(None, recv_ty).is_some() {
        return self.emit_call_proc(expr_ty, CalcitProc::NativeStructCount, std::slice::from_ref(receiver));
      }
      if self.registry.resolve_enum_template(None, recv_ty).is_some() || is_anonymous_enum_type_or_def(None, recv_ty) {
        return self.emit_enum_count_proc(receiver);
      }
    }

    if matches!(recv_ty, CalcitTypeAnnotation::Dynamic) && matches!(method, "assoc" | "dissoc" | "contains?" | "contains-index?") {
      for item in std::iter::once(receiver).chain(args.iter()) {
        let a_eff = self.effective_type(item);
        self.emit_expr(item)?;
        if effective_ownership(item.ownership, a_eff.as_ref()).is_heap_managed() && wasm_val_type(a_eff.as_ref()) == ValType::I32 {
          self.emit(Instruction::Call(FN_RC_DROP));
        } else {
          self.emit(Instruction::Drop);
        }
      }
      if matches!(method, "contains?" | "contains-index?") {
        self.emit(Instruction::I32Const(0));
      } else {
        self.emit(Instruction::Unreachable);
      }
      return Ok(());
    }
    if matches!(recv_ty, CalcitTypeAnnotation::Never) && matches!(method, "contains?" | "contains-index?") {
      self.emit_expr(receiver)?;
      self.emit(Instruction::Unreachable);
      return Ok(());
    }

    Err(PerceusCodegenError::new(
      self.owner,
      format!("unsupported method call `.{method}` in Perceus RC WASM prototype backend"),
    ))
  }
}
