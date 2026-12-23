use std::collections::HashMap;
use std::sync::{Arc, Weak};

use cirru_edn::EdnTag;

use crate::builtins;
use crate::calcit::{
  CORE_NS, Calcit, CalcitAnyBox, CalcitArgLabel, CalcitDynTrait, CalcitEnumDef, CalcitEnumValue, CalcitErr, CalcitErrKind, CalcitFn,
  CalcitFnArgs, CalcitFnCallShape, CalcitFnUsageMeta, CalcitImpl, CalcitProc, CalcitScope, CalcitStructDef, CalcitStructValue,
  CalcitTypeAnnotation, MethodKind, gen_core_id,
};
use crate::call_stack::{CallStackList, StackKind, using_stack};
use crate::runner;
use crate::typed_ir::{
  TypedDefKind, TypedExportKind, TypedExpr, TypedExprKind, TypedFn, TypedLiteral, TypedMatchPattern, TypedProgram, TypedTypeValue,
};

use super::data_shape::{
  eval_decode_map_as_intrinsic, eval_encode_map_as_intrinsic, eval_format_cirru_edn_as_intrinsic, eval_format_json_as_intrinsic,
  eval_parse_cirru_edn_as_intrinsic, eval_parse_json_as_intrinsic,
};
use super::fallback_lowering::lower_typed_expr_to_calcit_fallback;
use super::{native_typed_ir_err, native_typed_ir_err_at};

enum EvalOutcome {
  Value(Calcit),
  Recur(Vec<Calcit>),
}

#[derive(Clone)]
struct TypedClosure {
  ns: Arc<str>,
  name: Arc<str>,
  func: TypedFn,
  captured_scope: CalcitScope,
  owner: Weak<CalcitFn>,
}

/// Prototype direct evaluator for verified [`TypedProgram`] modules.
///
/// Covers the portable static-core expression subset directly without falling back
/// to legacy `Calcit` AST evaluation, while interoperating cleanly with `calcit.core`
/// procs and definitions and reporting explicit fail-closed diagnostics for unsupported
/// host/opaque forms.
pub struct TypedIrEvaluator<'a> {
  program: &'a TypedProgram,
  /// Memoized top-level values (`Const`, `GlobalRef`, `StructDef`, `EnumDef`, `TraitDef`, `ImplDef`, `Function`).
  globals: HashMap<(Arc<str>, Arc<str>), Calcit>,
  /// Closure registry keyed by `Calcit::Fn { id, .. }` so first-class `TypedFn` closures
  /// called via `CallDynamic` execute directly in `TypedIrEvaluator`.
  closures: HashMap<Arc<str>, TypedClosure>,
}

impl<'a> TypedIrEvaluator<'a> {
  pub fn new(program: &'a TypedProgram) -> Self {
    Self {
      program,
      globals: HashMap::new(),
      closures: HashMap::new(),
    }
  }

  /// Evaluate a top-level entry function `(init_ns, init_def)` with `params`.
  pub fn eval_entry(
    &mut self,
    init_ns: &str,
    init_def: &str,
    params: &[Calcit],
    call_stack: &CallStackList,
  ) -> Result<Calcit, CalcitErr> {
    let Some(def) = self.program.modules.get(init_ns).and_then(|m| m.defs.get(init_def)) else {
      return Err(native_typed_ir_err(
        CalcitErrKind::Var,
        format!("Typed Core IR entry `{init_ns}/{init_def}` not found in verified program"),
        call_stack,
      ));
    };

    match &def.kind {
      TypedDefKind::Function(func) => {
        let ns_arc = Arc::from(init_ns);
        let name_arc = Arc::from(init_def);
        self.eval_typed_fn(&ns_arc, &name_arc, func, &CalcitScope::default(), params, call_stack)
      }
      _ => Err(native_typed_ir_err(
        CalcitErrKind::Type,
        format!("expected function entry for `{init_ns}/{init_def}`"),
        call_stack,
      )),
    }
  }

  /// Evaluate a single [`TypedExpr`] in the given namespace and lexical scope.
  pub fn eval_expr(
    &mut self,
    expr: &TypedExpr,
    scope: &CalcitScope,
    current_ns: &Arc<str>,
    call_stack: &CallStackList,
  ) -> Result<Calcit, CalcitErr> {
    match self.eval_expr_step(expr, scope, current_ns, call_stack)? {
      EvalOutcome::Value(v) => Ok(v),
      EvalOutcome::Recur(_) => Err(native_typed_ir_err_at(
        CalcitErrKind::Unexpected,
        "unexpected `recur` escaping enclosing function or loop in Typed Core IR evaluator",
        call_stack,
        expr.location.as_deref().cloned(),
      )),
    }
  }

  fn eval_typed_fn(
    &mut self,
    fn_ns: &Arc<str>,
    fn_name: &Arc<str>,
    func: &TypedFn,
    captured_scope: &CalcitScope,
    initial_args: &[Calcit],
    call_stack: &CallStackList,
  ) -> Result<Calcit, CalcitErr> {
    match &func.export_kind {
      TypedExportKind::Normal | TypedExportKind::WasmExport { .. } => {}
      TypedExportKind::WasmImport { module, symbol } => {
        return Err(native_typed_ir_err(
          CalcitErrKind::Unexpected,
          format!("cannot execute WASM host import `{fn_ns}/{fn_name}` (`{module}`.`{symbol}`) in Native Typed Core IR evaluator"),
          call_stack,
        ));
      }
      TypedExportKind::JsFfi { .. } => {
        return Err(native_typed_ir_err(
          CalcitErrKind::Unexpected,
          format!("cannot execute `:js-ffi` boundary function `{fn_ns}/{fn_name}` in Native Typed Core IR evaluator"),
          call_stack,
        ));
      }
    }

    let frame_stack;
    let eval_stack = if using_stack() {
      frame_stack = call_stack.extend(fn_ns.clone(), fn_name.clone(), StackKind::Fn, &Calcit::Nil, initial_args);
      &frame_stack
    } else {
      call_stack
    };

    let mut current_args: Vec<Calcit> = initial_args.to_vec();
    let mut fn_scope = CalcitScope::from_parent(captured_scope, func.params.len() + usize::from(func.rest_param.is_some()));
    let checkpoint = fn_scope.frame_checkpoint();

    loop {
      runner::check_shutdown(eval_stack)?;
      runner::check_stack_budget(eval_stack)?;
      fn_scope.restore_frame(checkpoint);
      bind_fn_params(fn_name, func, &current_args, &mut fn_scope, eval_stack)?;

      let mut last_value = Calcit::Unit;
      let mut recur_args: Option<Vec<Calcit>> = None;
      for (idx, stmt) in func.body.iter().enumerate() {
        let is_last = idx + 1 == func.body.len();
        match self.eval_expr_step(stmt, &fn_scope, fn_ns, eval_stack)? {
          EvalOutcome::Value(v) => {
            last_value = v;
          }
          EvalOutcome::Recur(next_args) => {
            if !is_last {
              return Err(native_typed_ir_err_at(
                CalcitErrKind::Unexpected,
                format!("non-tail `recur` in `{fn_ns}/{fn_name}`"),
                eval_stack,
                stmt.location.as_deref().cloned(),
              ));
            }
            recur_args = Some(next_args);
            break;
          }
        }
      }

      if let Some(next_args) = recur_args {
        current_args = next_args;
      } else {
        return Ok(last_value);
      }
    }
  }

  fn eval_expr_step(
    &mut self,
    expr: &TypedExpr,
    scope: &CalcitScope,
    current_ns: &Arc<str>,
    call_stack: &CallStackList,
  ) -> Result<EvalOutcome, CalcitErr> {
    runner::check_shutdown(call_stack)?;
    runner::check_stack_budget(call_stack)?;
    let loc = || expr.location.as_deref().cloned();
    match &expr.kind {
      TypedExprKind::Literal(lit) => Ok(EvalOutcome::Value(eval_literal(lit))),

      TypedExprKind::Local { sym, idx } => {
        if let Some(v) = scope.get(*idx) {
          Ok(EvalOutcome::Value(v.to_owned()))
        } else if let Some(v) = scope.get_by_name(sym.as_ref()) {
          Ok(EvalOutcome::Value(v.to_owned()))
        } else {
          Err(native_typed_ir_err_at(
            CalcitErrKind::Var,
            format!("unbound local `{sym}` (idx {idx}) in Typed Core IR evaluator"),
            call_stack,
            loc(),
          ))
        }
      }

      TypedExprKind::GlobalRef { ns, def, def_id } => {
        let v = self.resolve_global(ns, def, *def_id, call_stack)?;
        Ok(EvalOutcome::Value(v))
      }

      TypedExprKind::Let { binding, init, body } => {
        let init_val = self.eval_expr(init, scope, current_ns, call_stack)?;
        let mut inner_scope = CalcitScope::from_parent(scope, 1);
        inner_scope.insert_mut(binding.idx, init_val);
        self.eval_body_sequence(body, &inner_scope, current_ns, call_stack)
      }

      TypedExprKind::Do(items) => self.eval_body_sequence(items, scope, current_ns, call_stack),

      TypedExprKind::If {
        cond,
        then_branch,
        else_branch,
      } => {
        let cond_val = self.eval_expr(cond, scope, current_ns, call_stack)?;
        match cond_val {
          Calcit::Bool(true) => self.eval_expr_step(then_branch, scope, current_ns, call_stack),
          Calcit::Bool(false) | Calcit::Nil => self.eval_expr_step(else_branch, scope, current_ns, call_stack),
          other => Err(native_typed_ir_err_at(
            CalcitErrKind::Type,
            format!("`if` condition expected Bool, got: {other}"),
            call_stack,
            cond.location.as_deref().cloned(),
          )),
        }
      }

      TypedExprKind::Recur(args) => {
        let mut evaluated = Vec::with_capacity(args.len());
        for arg in args {
          evaluated.push(self.eval_expr(arg, scope, current_ns, call_stack)?);
        }
        Ok(EvalOutcome::Recur(evaluated))
      }

      TypedExprKind::CallDirect {
        callee_ns,
        callee_def,
        args,
      } => {
        // Handle synthetic `&try-catch` lazily so the handler expression is only evaluated
        // when the body thunk fails (matching `builtins::syntax::call_try`).
        if callee_ns.as_ref() == CORE_NS && callee_def.as_ref() == "&try-catch" {
          if args.len() != 2 {
            return Err(native_typed_ir_err_at(
              CalcitErrKind::Arity,
              format!("`&try-catch` expected 2 arguments (body thunk, handler), got {}", args.len()),
              call_stack,
              loc(),
            ));
          }
          let body_res = if let TypedExprKind::Lambda(body_fn) = &args[0].kind
            && body_fn.params.is_empty()
            && body_fn.rest_param.is_none()
          {
            self.eval_body_sequence(&body_fn.body, scope, current_ns, call_stack)
          } else if let TypedExprKind::Lambda(body_fn) = &args[0].kind {
            self
              .eval_typed_fn(current_ns, &Arc::from("<try>"), body_fn, scope, &[], call_stack)
              .map(EvalOutcome::Value)
          } else {
            let thunk_val = self.eval_expr(&args[0], scope, current_ns, call_stack)?;
            self.invoke_value(&thunk_val, &[], call_stack).map(EvalOutcome::Value)
          };
          return match body_res {
            Ok(outcome) => Ok(outcome),
            Err(failure) => {
              let handler_val = self.eval_expr(&args[1], scope, current_ns, call_stack)?;
              let err_data = Calcit::Str(failure.msg.into());
              let val = self.invoke_value(&handler_val, &[err_data], call_stack)?;
              Ok(EvalOutcome::Value(val))
            }
          };
        }

        let mut arg_vals = Vec::with_capacity(args.len());
        for arg in args {
          arg_vals.push(self.eval_expr(arg, scope, current_ns, call_stack)?);
        }
        let val = self.invoke_direct(callee_ns, callee_def, &arg_vals, call_stack)?;
        Ok(EvalOutcome::Value(val))
      }

      TypedExprKind::CallProc { proc, args } => {
        let mut arg_vals = Vec::with_capacity(args.len());
        for arg in args {
          arg_vals.push(self.eval_expr(arg, scope, current_ns, call_stack)?);
        }
        let val = builtins::handle_proc(*proc, &arg_vals, call_stack)?;
        Ok(EvalOutcome::Value(val))
      }

      TypedExprKind::CallDynamic { callee, args } => {
        // Fast path: immediately-invoked Lambda (including lowered `loop`/`recur`).
        if let TypedExprKind::Lambda(func) = &callee.kind {
          let mut arg_vals = Vec::with_capacity(args.len());
          for arg in args {
            arg_vals.push(self.eval_expr(arg, scope, current_ns, call_stack)?);
          }
          let val = self.eval_typed_fn(current_ns, &Arc::from("<lambda>"), func, scope, &arg_vals, call_stack)?;
          return Ok(EvalOutcome::Value(val));
        }

        let callee_val = self.eval_expr(callee, scope, current_ns, call_stack)?;
        let mut arg_vals = Vec::with_capacity(args.len());
        for arg in args {
          arg_vals.push(self.eval_expr(arg, scope, current_ns, call_stack)?);
        }
        let val = self.invoke_value(&callee_val, &arg_vals, call_stack)?;
        Ok(EvalOutcome::Value(val))
      }

      TypedExprKind::CallMethod { receiver, method, args } => {
        let mut method_args = Vec::with_capacity(args.len() + 1);
        method_args.push(self.eval_expr(receiver, scope, current_ns, call_stack)?);
        for arg in args {
          method_args.push(self.eval_expr(arg, scope, current_ns, call_stack)?);
        }
        let warn_dynamic = receiver.ty.contains_dynamic();
        let invoke_res = if using_stack() {
          let next_stack = call_stack.extend(current_ns.clone(), method.clone(), StackKind::Method, &Calcit::Nil, &method_args);
          builtins::meta::invoke_method_with_warning(method.as_ref(), &method_args, &next_stack, warn_dynamic)
        } else {
          builtins::meta::invoke_method_with_warning(method.as_ref(), &method_args, call_stack, warn_dynamic)
        };
        let val = match invoke_res {
          Ok(v) => v,
          Err(err)
            if args.is_empty()
              && matches!(method_args[0], Calcit::Map(_) | Calcit::Struct(_))
              && err.kind == CalcitErrKind::Type
              && err.msg.starts_with("unknown method ") =>
          {
            eval_tag_accessor(&EdnTag::new(method.as_ref()), &method_args, call_stack)?
          }
          Err(err) => return Err(err),
        };
        Ok(EvalOutcome::Value(val))
      }

      TypedExprKind::TraitCall {
        trait_def,
        trait_ref,
        method,
        receiver,
        args,
      } => {
        let trait_val = match trait_def {
          Some(td) => Calcit::Trait(td.clone()),
          None => self.eval_expr(trait_ref, scope, current_ns, call_stack)?,
        };
        let mut call_args = Vec::with_capacity(args.len() + 3);
        call_args.push(trait_val);
        call_args.push(Calcit::Tag(method.clone()));
        call_args.push(self.eval_expr(receiver, scope, current_ns, call_stack)?);
        for arg in args {
          call_args.push(self.eval_expr(arg, scope, current_ns, call_stack)?);
        }
        let val = builtins::meta::trait_call(&call_args, call_stack)?;
        Ok(EvalOutcome::Value(val))
      }

      TypedExprKind::StructConstruct { struct_def, fields } => {
        let mut evaluated_fields: Vec<(EdnTag, Calcit)> = Vec::with_capacity(fields.len());
        for (tag, field_expr) in fields {
          let val = self.eval_expr(field_expr, scope, current_ns, call_stack)?;
          evaluated_fields.push((tag.clone(), val));
        }

        if let Some(def) = struct_def {
          let resolved_def = resolve_runtime_struct_def(def, call_stack);
          let mut ordered = Vec::with_capacity(resolved_def.fields.len());
          for declared_field in resolved_def.fields.iter() {
            if let Some((_, val)) = evaluated_fields.iter().find(|(tag, _)| tag == declared_field) {
              ordered.push(val.clone());
            } else {
              return Err(native_typed_ir_err_at(
                CalcitErrKind::Type,
                format!("struct `{}` construction missing field `:{declared_field}`", resolved_def.name),
                call_stack,
                loc(),
              ));
            }
          }
          Ok(EvalOutcome::Value(Calcit::Struct(CalcitStructValue::from_values(
            resolved_def,
            ordered,
          ))))
        } else {
          // Sort anonymous struct fields alphabetically to match `builtins::structs::call_loose_struct`.
          evaluated_fields.sort_by(|a, b| a.0.ref_str().cmp(b.0.ref_str()));
          let (tags, vals): (Vec<EdnTag>, Vec<Calcit>) = evaluated_fields.into_iter().unzip();
          Ok(EvalOutcome::Value(Calcit::Struct(CalcitStructValue::from_anonymous_pairs(
            tags, vals,
          ))))
        }
      }

      TypedExprKind::StructFieldGet {
        target,
        field,
        field_index,
      } => {
        let target_val = self.eval_expr(target, scope, current_ns, call_stack)?;
        let Calcit::Struct(struct_val) = target_val else {
          return Err(native_typed_ir_err_at(
            CalcitErrKind::Type,
            format!("struct field access `:{field}` expected a struct value, got: {target_val}"),
            call_stack,
            loc(),
          ));
        };
        if let Some(idx) = *field_index
          && struct_val.struct_ref.fields.get(idx) == Some(field)
          && let Some(val) = struct_val.values.get(idx)
        {
          return Ok(EvalOutcome::Value(val.clone()));
        }
        let val = struct_val.get(field.ref_str()).cloned().ok_or_else(|| {
          native_typed_ir_err_at(
            CalcitErrKind::Type,
            format!("struct `{}` does not define field `:{field}`", struct_val.struct_ref.name),
            call_stack,
            loc(),
          )
        })?;
        Ok(EvalOutcome::Value(val))
      }

      TypedExprKind::StructFieldUpdate { target, updates } => {
        let target_val = self.eval_expr(target, scope, current_ns, call_stack)?;
        let Calcit::Struct(struct_val) = target_val else {
          return Err(native_typed_ir_err_at(
            CalcitErrKind::Type,
            format!("struct field update expected a struct value, got: {target_val}"),
            call_stack,
            loc(),
          ));
        };
        let mut new_values = struct_val.values.to_vec();
        for upd in updates {
          let new_val = self.eval_expr(&upd.value, scope, current_ns, call_stack)?;
          let idx = if let Some(idx) = upd.field_index
            && struct_val.struct_ref.fields.get(idx) == Some(&upd.field)
          {
            idx
          } else {
            struct_val.struct_ref.fields.iter().position(|f| f == &upd.field).ok_or_else(|| {
              native_typed_ir_err_at(
                CalcitErrKind::Type,
                format!(
                  "struct `{}` does not define field `:{}` for update",
                  struct_val.struct_ref.name, upd.field
                ),
                call_stack,
                loc(),
              )
            })?
          };
          new_values[idx] = new_val;
        }
        Ok(EvalOutcome::Value(Calcit::Struct(CalcitStructValue::from_values(
          struct_val.struct_ref,
          new_values,
        ))))
      }

      TypedExprKind::EnumConstruct {
        enum_def,
        variant,
        payloads,
        ..
      } => {
        let mut evaluated_payloads = Vec::with_capacity(payloads.len());
        for payload in payloads {
          evaluated_payloads.push(self.eval_expr(payload, scope, current_ns, call_stack)?);
        }
        let resolved_enum = enum_def
          .as_ref()
          .filter(|e| !is_anonymous_enum_def(e))
          .map(|e| resolve_runtime_enum_def(e, call_stack));
        // Allocate a fresh `Arc<[Calcit]>` per construction (matching `builtins::meta::new_named_enum_value`)
        // so `identical?` distinguishes separate constructions of 0-payload variants such as `None`.
        Ok(EvalOutcome::Value(Calcit::Enum(CalcitEnumValue {
          tag: Arc::new(Calcit::Tag(variant.clone())),
          extra: evaluated_payloads.into(),
          sum_type: resolved_enum,
        })))
      }

      TypedExprKind::Match { scrutinee, arms, .. } => {
        let scrutinee_val = self.eval_expr(scrutinee, scope, current_ns, call_stack)?;
        for arm in arms {
          match &arm.pattern {
            TypedMatchPattern::Wildcard => {
              return self.eval_expr_step(&arm.body, scope, current_ns, call_stack);
            }
            TypedMatchPattern::Variant { tag, bindings, .. } => {
              if let Calcit::Enum(enum_val) = &scrutinee_val
                && matches!(enum_val.tag.as_ref(), Calcit::Tag(t) if t == tag)
                && enum_val.extra.len() == bindings.len()
              {
                let mut arm_scope = CalcitScope::from_parent(scope, bindings.len());
                for (binding, payload) in bindings.iter().zip(enum_val.extra.iter()) {
                  arm_scope.insert_mut(binding.idx, payload.clone());
                }
                return self.eval_expr_step(&arm.body, &arm_scope, current_ns, call_stack);
              }
            }
          }
        }
        Err(native_typed_ir_err_at(
          CalcitErrKind::Unexpected,
          format!("non-exhaustive `match` in Typed Core IR evaluator for value: {scrutinee_val}"),
          call_stack,
          loc(),
        ))
      }

      TypedExprKind::ListLiteral { elements, .. } | TypedExprKind::TupleLiteral { elements } => {
        let mut vals = Vec::with_capacity(elements.len());
        for elem in elements {
          vals.push(self.eval_expr(elem, scope, current_ns, call_stack)?);
        }
        Ok(EvalOutcome::Value(Calcit::from(vals)))
      }

      TypedExprKind::TupleNth { tuple, index } => {
        let tuple_val = self.eval_expr(tuple, scope, current_ns, call_stack)?;
        let Calcit::List(xs) = tuple_val else {
          return Err(native_typed_ir_err_at(
            CalcitErrKind::Type,
            format!("tuple index `{index}` expected a tuple/list value, got: {tuple_val}"),
            call_stack,
            loc(),
          ));
        };
        let item = xs.get(*index).cloned().ok_or_else(|| {
          native_typed_ir_err_at(
            CalcitErrKind::Unexpected,
            format!("tuple index `{index}` out of bounds for length {}", xs.len()),
            call_stack,
            loc(),
          )
        })?;
        Ok(EvalOutcome::Value(item))
      }

      TypedExprKind::MapLiteral { entries, .. } => {
        let mut map = rpds::HashTrieMapSync::new_sync();
        for (k_expr, v_expr) in entries {
          let k = self.eval_expr(k_expr, scope, current_ns, call_stack)?;
          let v = self.eval_expr(v_expr, scope, current_ns, call_stack)?;
          map.insert_mut(k, v);
        }
        Ok(EvalOutcome::Value(Calcit::Map(map)))
      }

      TypedExprKind::SetLiteral { elements, .. } => {
        let mut set = rpds::HashTrieSetSync::new_sync();
        for elem in elements {
          let v = self.eval_expr(elem, scope, current_ns, call_stack)?;
          set.insert_mut(v);
        }
        Ok(EvalOutcome::Value(Calcit::Set(set)))
      }

      TypedExprKind::TypeValue(tv) => Ok(EvalOutcome::Value(match tv {
        TypedTypeValue::StructDef(s) => Calcit::StructDef(resolve_runtime_struct_def(s, call_stack)),
        TypedTypeValue::EnumDef(e) => Calcit::EnumDef(resolve_runtime_enum_def(e, call_stack)),
        TypedTypeValue::Trait(t) => Calcit::Trait(t.clone()),
        TypedTypeValue::Impl(i) => Calcit::Impl(i.clone()),
      })),

      TypedExprKind::DynBox { value, trait_def } => {
        let val = self.eval_expr(value, scope, current_ns, call_stack)?;
        if matches!(val, Calcit::DynTrait(_)) {
          return Err(CalcitErr::use_msg_stack_location_with_code(
            CalcitErrKind::Type,
            "dyn:box cannot re-box an existing `(Dyn ...)` trait object",
            "E_DYN_BOX_TYPE",
            call_stack,
            loc(),
          ));
        }
        let vtable = builtins::meta::build_dyn_trait_vtable(&val, trait_def, call_stack)?;
        Ok(EvalOutcome::Value(Calcit::DynTrait(Arc::new(CalcitDynTrait {
          trait_def: trait_def.clone(),
          value: val,
          vtable: Arc::new(vtable),
        }))))
      }

      TypedExprKind::AnyBox {
        value,
        type_key,
        type_hash,
      } => {
        let val = self.eval_expr(value, scope, current_ns, call_stack)?;
        Ok(EvalOutcome::Value(Calcit::AnyBox(Arc::new(CalcitAnyBox {
          type_key: type_key.clone(),
          type_hash: *type_hash,
          value: val,
        }))))
      }

      TypedExprKind::AnyDowncast {
        boxed,
        type_key,
        type_hash,
        ..
      } => {
        let input = self.eval_expr(boxed, scope, current_ns, call_stack)?;
        let Calcit::AnyBox(any_box) = input else {
          return Err(CalcitErr::use_msg_stack_location_with_code(
            CalcitErrKind::Type,
            format!(
              "any:downcast expected an `Any` value, but received `{}`",
              crate::calcit::brief_type_of_value(&input)
            ),
            "E_ANY_OPEN_TYPE",
            call_stack,
            loc(),
          ));
        };
        let out = if any_box.type_hash == *type_hash && any_box.type_key == *type_key {
          builtins::core_enum_value("Option", "some", vec![any_box.value.clone()])?
        } else {
          builtins::core_enum_value("Option", "none", vec![])?
        };
        Ok(EvalOutcome::Value(out))
      }

      TypedExprKind::Lambda(func) => {
        if let Some(proc) = unwrap_proc_eta_lambda(func) {
          return Ok(EvalOutcome::Value(Calcit::Proc(proc)));
        }
        let closure_val = self.make_closure(current_ns, &Arc::from("<lambda>"), func, scope);
        Ok(EvalOutcome::Value(closure_val))
      }

      TypedExprKind::ResetRef { target, value } => {
        let target_val = self.eval_expr(target, scope, current_ns, call_stack)?;
        let new_val = self.eval_expr(value, scope, current_ns, call_stack)?;
        match target_val {
          Calcit::Ref(_path, locked_cell) => {
            builtins::modify_ref(locked_cell, new_val.clone());
            Ok(EvalOutcome::Value(new_val))
          }
          other => Err(native_typed_ir_err_at(
            CalcitErrKind::Type,
            format!("reset! expected a ref, got: {other}"),
            call_stack,
            loc(),
          )),
        }
      }

      TypedExprKind::JsHostBoundary(op) => Err(native_typed_ir_err_at(
        CalcitErrKind::Unexpected,
        format!("cannot evaluate `:js-ffi` JsHostBoundary `{op:?}` in Native Typed Core IR evaluator"),
        call_stack,
        loc(),
      )),

      TypedExprKind::Opaque(raw) => Err(native_typed_ir_err_at(
        CalcitErrKind::Unexpected,
        format!("cannot evaluate unlowered Opaque/macro/host form `{raw}` in Native Typed Core IR evaluator"),
        call_stack,
        loc(),
      )),
    }
  }

  fn eval_body_sequence(
    &mut self,
    body: &[TypedExpr],
    scope: &CalcitScope,
    current_ns: &Arc<str>,
    call_stack: &CallStackList,
  ) -> Result<EvalOutcome, CalcitErr> {
    let mut last = Calcit::Unit;
    for (idx, item) in body.iter().enumerate() {
      let is_last = idx + 1 == body.len();
      match self.eval_expr_step(item, scope, current_ns, call_stack)? {
        EvalOutcome::Value(v) => last = v,
        EvalOutcome::Recur(args) => {
          if !is_last {
            return Err(native_typed_ir_err_at(
              CalcitErrKind::Unexpected,
              "non-tail `recur` inside block in Typed Core IR evaluator",
              call_stack,
              item.location.as_deref().cloned(),
            ));
          }
          return Ok(EvalOutcome::Recur(args));
        }
      }
    }
    Ok(EvalOutcome::Value(last))
  }

  fn resolve_global(
    &mut self,
    ns: &Arc<str>,
    def_name: &Arc<str>,
    def_id: Option<u32>,
    call_stack: &CallStackList,
  ) -> Result<Calcit, CalcitErr> {
    let key = (ns.clone(), def_name.clone());
    if let Some(cached) = self.globals.get(&key) {
      return Ok(cached.clone());
    }

    if let Some(def) = self.program.modules.get(ns.as_ref()).and_then(|m| m.defs.get(def_name.as_ref())) {
      let val = match &def.kind {
        TypedDefKind::Function(func) => self.make_closure(ns, def_name, func, &CalcitScope::default()),
        TypedDefKind::Const(expr) => self.eval_expr(expr, &CalcitScope::default(), ns, call_stack)?,
        TypedDefKind::GlobalRef { init, .. } => {
          // Prefer the live runtime Ref when already registered so `defref` identity matches
          // any `calcit.core` helpers that inspect the same global ref. If evaluating the
          // runtime cell fails with a non-Var error, propagate it without re-running `init`.
          match runner::evaluate_symbol_from_program(def_name.as_ref(), ns.as_ref(), def_id, call_stack) {
            Ok(existing @ Calcit::Ref(..)) => existing,
            Ok(other) => other,
            Err(err) if err.kind == CalcitErrKind::Var => {
              let init_val = self.eval_expr(init, &CalcitScope::default(), ns, call_stack)?;
              builtins::quick_build_atom(init_val)
            }
            Err(err) => return Err(err),
          }
        }
        TypedDefKind::StructDef(s) => Calcit::StructDef(resolve_runtime_struct_def(s, call_stack)),
        TypedDefKind::EnumDef(e) => Calcit::EnumDef(resolve_runtime_enum_def(e, call_stack)),
        TypedDefKind::TraitDef(t) => Calcit::Trait(t.clone()),
        TypedDefKind::ImplDef(impl_def) => {
          match runner::evaluate_symbol_from_program(def_name.as_ref(), ns.as_ref(), def_id, call_stack) {
            Ok(existing) => existing,
            Err(err) if err.kind == CalcitErrKind::Var => {
              let mut pairs: Vec<(EdnTag, Calcit)> = Vec::with_capacity(impl_def.methods.len());
              for (method_tag, method_expr) in &impl_def.methods {
                let method_val = self.eval_expr(method_expr, &CalcitScope::default(), ns, call_stack)?;
                pairs.push((method_tag.clone(), method_val));
              }
              pairs.sort_by(|a, b| a.0.ref_str().cmp(b.0.ref_str()));
              let (fields, values): (Vec<EdnTag>, Vec<Calcit>) = pairs.into_iter().unzip();
              Calcit::Impl(Arc::new(CalcitImpl {
                name: impl_def.name.clone(),
                origin: impl_def.origin.clone(),
                fields: Arc::new(fields),
                values: Arc::new(values),
                associated_types: Arc::new(vec![]),
              }))
            }
            Err(err) => return Err(err),
          }
        }
      };
      self.globals.insert(key, val.clone());
      return Ok(val);
    }

    // External (`calcit.core` or precompiled runtime) symbol bridge.
    if ns.as_ref() == CORE_NS && builtins::is_registered_proc(def_name.as_ref()) {
      return Ok(Calcit::Registered(def_name.clone()));
    }
    runner::evaluate_symbol_from_program(def_name.as_ref(), ns.as_ref(), def_id, call_stack)
  }

  fn invoke_direct(
    &mut self,
    callee_ns: &Arc<str>,
    callee_def: &Arc<str>,
    args: &[Calcit],
    call_stack: &CallStackList,
  ) -> Result<Calcit, CalcitErr> {
    if let Some(def) = self
      .program
      .modules
      .get(callee_ns.as_ref())
      .and_then(|m| m.defs.get(callee_def.as_ref()))
    {
      if let TypedDefKind::Function(func) = &def.kind {
        return self.eval_typed_fn(callee_ns, callee_def, func, &CalcitScope::default(), args, call_stack);
      }
      let target = self.resolve_global(callee_ns, callee_def, None, call_stack)?;
      return self.invoke_value(&target, args, call_stack);
    }

    if callee_ns.as_ref() == CORE_NS {
      match callee_def.as_ref() {
        "&try-catch" => return self.eval_try_catch_intrinsic(args, call_stack),
        "&call-spread" => return self.eval_call_spread_intrinsic(args, call_stack),
        "&apply-proc" => return self.eval_apply_proc_intrinsic(args, call_stack),
        "&method-spread" => return self.eval_method_spread_intrinsic(args, call_stack),
        "&assert-numeric" => {
          if args.len() != 1 {
            return Err(native_typed_ir_err(
              CalcitErrKind::Arity,
              format!("`&assert-numeric` expected 1 argument, got {}", args.len()),
              call_stack,
            ));
          }
          return Ok(args[0].clone());
        }
        "parse-cirru-edn-as" => return eval_parse_cirru_edn_as_intrinsic(args, call_stack),
        "try-parse-cirru-edn-as" => {
          return match eval_parse_cirru_edn_as_intrinsic(args, call_stack) {
            Ok(value) => builtins::core_enum_value("Result", "ok", vec![value]),
            Err(failure) => builtins::core_enum_value("Result", "err", vec![Calcit::Str(failure.msg.into())]),
          };
        }
        "try-parse-json-as" => {
          return match eval_parse_json_as_intrinsic(args, call_stack) {
            Ok(value) => builtins::core_enum_value("Result", "ok", vec![value]),
            Err(failure) => builtins::core_enum_value("Result", "err", vec![Calcit::Str(failure.msg.into())]),
          };
        }
        "format-cirru-edn-as" => return eval_format_cirru_edn_as_intrinsic(args, call_stack),
        "format-json-as" => return eval_format_json_as_intrinsic(args, call_stack),
        "decode-map-as" => return eval_decode_map_as_intrinsic(args, call_stack),
        "try-decode-map-as" => {
          return match eval_decode_map_as_intrinsic(args, call_stack) {
            Ok(value) => builtins::core_enum_value("Result", "ok", vec![value]),
            Err(failure) => builtins::core_enum_value("Result", "err", vec![Calcit::Str(failure.msg.into())]),
          };
        }
        "encode-map-as" => return eval_encode_map_as_intrinsic(args, call_stack),
        _ => {}
      }
      if builtins::is_registered_proc(callee_def.as_ref()) {
        return builtins::call_registered_proc(callee_def, args.to_vec(), call_stack);
      }
    }

    let callee = runner::evaluate_symbol_from_program(callee_def.as_ref(), callee_ns.as_ref(), None, call_stack)?;
    self.invoke_value(&callee, args, call_stack)
  }

  fn eval_try_catch_intrinsic(&mut self, args: &[Calcit], call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
    if args.len() != 2 {
      return Err(native_typed_ir_err(
        CalcitErrKind::Arity,
        format!("`&try-catch` expected 2 arguments, got {}", args.len()),
        call_stack,
      ));
    }
    match self.invoke_value(&args[0], &[], call_stack) {
      Ok(v) => Ok(v),
      Err(failure) => self.invoke_value(&args[1], &[Calcit::Str(failure.msg.into())], call_stack),
    }
  }

  fn eval_call_spread_intrinsic(&mut self, args: &[Calcit], call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
    if args.len() < 2 {
      return Err(native_typed_ir_err(
        CalcitErrKind::Arity,
        format!("`&call-spread` expected callee and spread list, got {} argument(s)", args.len()),
        call_stack,
      ));
    }
    let flat_args = flatten_spread_args(&args[1..], "&call-spread", call_stack)?;
    self.invoke_value(&args[0], &flat_args, call_stack)
  }

  fn eval_apply_proc_intrinsic(&mut self, args: &[Calcit], call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
    if args.len() < 2 {
      return Err(native_typed_ir_err(
        CalcitErrKind::Arity,
        format!("`&apply-proc` expected callee and spread list, got {} argument(s)", args.len()),
        call_stack,
      ));
    }
    let flat_args = flatten_spread_args(&args[1..], "&apply-proc", call_stack)?;
    match &args[0] {
      Calcit::Str(proc_name) => {
        let proc: CalcitProc = proc_name.as_ref().parse().map_err(|_| {
          native_typed_ir_err(
            CalcitErrKind::Var,
            format!("`&apply-proc` targets unknown proc `{proc_name}`"),
            call_stack,
          )
        })?;
        builtins::handle_proc(proc, &flat_args, call_stack)
      }
      callee => self.invoke_value(callee, &flat_args, call_stack),
    }
  }

  fn eval_method_spread_intrinsic(&mut self, args: &[Calcit], call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
    if args.len() < 2 {
      return Err(native_typed_ir_err(
        CalcitErrKind::Arity,
        format!(
          "`&method-spread` expected method name and spread list, got {} argument(s)",
          args.len()
        ),
        call_stack,
      ));
    }
    let Calcit::Str(method_name) = &args[0] else {
      return Err(native_typed_ir_err(
        CalcitErrKind::Type,
        format!("`&method-spread` expected method name string, got: {}", args[0]),
        call_stack,
      ));
    };
    let method_args = flatten_spread_args(&args[1..], "&method-spread", call_stack)?;
    if using_stack() {
      let next_stack = call_stack.extend(
        Arc::from(CORE_NS),
        method_name.clone(),
        StackKind::Method,
        &Calcit::Nil,
        &method_args,
      );
      builtins::meta::invoke_method(method_name.as_ref(), &method_args, &next_stack)
    } else {
      builtins::meta::invoke_method(method_name.as_ref(), &method_args, call_stack)
    }
  }

  fn invoke_value(&mut self, callee: &Calcit, args: &[Calcit], call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
    match callee {
      Calcit::Fn { id, info } => {
        if let Some(closure) = self.closures.get(id).cloned() {
          self.eval_typed_fn(&closure.ns, &closure.name, &closure.func, &closure.captured_scope, args, call_stack)
        } else {
          runner::run_fn(args, info, call_stack)
        }
      }
      Calcit::Proc(proc) => builtins::handle_proc(*proc, args, call_stack),
      Calcit::Registered(alias) => builtins::call_registered_proc(alias, args.to_vec(), call_stack),
      Calcit::Tag(tag) => eval_tag_accessor(tag, args, call_stack),
      Calcit::StructDef(struct_def) => {
        let resolved = resolve_runtime_struct_def(struct_def, call_stack);
        let mut call_args = Vec::with_capacity(args.len() + 1);
        call_args.push(Calcit::StructDef(resolved));
        call_args.extend_from_slice(args);
        builtins::structs::call_struct(&call_args)
      }
      Calcit::EnumDef(enum_def) => {
        let resolved = resolve_runtime_enum_def(enum_def, call_stack);
        let mut call_args = Vec::with_capacity(args.len() + 1);
        call_args.push(Calcit::EnumDef(resolved));
        call_args.extend_from_slice(args);
        builtins::meta::new_named_enum_value(&call_args)
      }
      Calcit::Method(name, MethodKind::Invoke(_)) => builtins::meta::invoke_method(name.as_ref(), args, call_stack),
      Calcit::Method(name, MethodKind::TagAccess) => eval_tag_accessor(&EdnTag::new(name.as_ref()), args, call_stack),
      other => Err(native_typed_ir_err(
        CalcitErrKind::Type,
        format!("cannot invoke non-callable value `{other}` in Typed Core IR evaluator"),
        call_stack,
      )),
    }
  }

  fn make_closure(&mut self, ns: &Arc<str>, name: &Arc<str>, func: &TypedFn, captured_scope: &CalcitScope) -> Calcit {
    // Reclaim entries whose corresponding `Calcit::Fn` values have been dropped so tail
    // loops that allocate transient lambdas do not accumulate closure state.
    if self.closures.len() >= 256 {
      self.closures.retain(|_, entry| entry.owner.strong_count() > 0);
    }

    let id = gen_core_id();

    // Synthesize a matching `Calcit::Fn` body so if this closure is passed to a
    // `calcit.core` higher-order function (like `map`/`filter`/`foldl`), `runner::run_fn`
    // can invoke it accurately (or raise an explicit unsupported error instead of returning Nil).
    let mut arg_types: Vec<Arc<CalcitTypeAnnotation>> = func.params.iter().map(|p| p.ty.clone()).collect();
    let fn_args = if let Some(rest) = &func.rest_param {
      let mut marked: Vec<CalcitArgLabel> = func.params.iter().map(|p| CalcitArgLabel::Idx(p.idx)).collect();
      marked.push(CalcitArgLabel::RestMark);
      marked.push(CalcitArgLabel::Idx(rest.idx));
      arg_types.push(rest.ty.clone());
      CalcitFnArgs::MarkedArgs(marked)
    } else {
      CalcitFnArgs::Args(func.params.iter().map(|p| p.idx).collect())
    };
    let rest_type = func.rest_param.as_ref().map(|r| r.ty.clone());
    let call_shape = CalcitFnCallShape::from_parts(&fn_args, &arg_types, rest_type.is_some());
    let body = func.body.iter().map(|expr| lower_typed_expr_to_calcit_fallback(expr, ns)).collect();

    let info = Arc::new(CalcitFn {
      name: name.clone(),
      def_ns: ns.clone(),
      def_ref: None,
      usage: CalcitFnUsageMeta::default(),
      scope: Arc::new(captured_scope.clone()),
      args: Arc::new(fn_args),
      call_shape,
      body,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      return_type: func.return_ty.clone(),
      arg_types,
      rest_type,
    });

    self.closures.insert(
      id.clone(),
      TypedClosure {
        ns: ns.clone(),
        name: name.clone(),
        func: func.clone(),
        captured_scope: captured_scope.clone(),
        owner: Arc::downgrade(&info),
      },
    );

    Calcit::Fn { id, info }
  }
}

pub(super) fn eval_literal(lit: &TypedLiteral) -> Calcit {
  match lit {
    TypedLiteral::Unit => Calcit::Unit,
    TypedLiteral::Nil => Calcit::Nil,
    TypedLiteral::Bool(b) => Calcit::Bool(*b),
    TypedLiteral::Number(n) => Calcit::Number(*n),
    TypedLiteral::Str(s) => Calcit::Str(s.clone()),
    TypedLiteral::Tag(t) => Calcit::Tag(t.clone()),
    TypedLiteral::Buffer(bytes) => Calcit::Buffer(bytes.clone()),
  }
}

/// Recognizes the synthetic eta-wrapper produced by `lower_proc_as_lambda` so
/// Native Typed-IR evaluation preserves first-class `Calcit::Proc` values (and
/// their optional/variadic arity semantics when passed to higher-order helpers).
pub(super) fn unwrap_proc_eta_lambda(func: &TypedFn) -> Option<CalcitProc> {
  if func.rest_param.is_some() || func.body.len() != 1 || func.params.is_empty() {
    return None;
  }
  let TypedExprKind::CallProc { proc, args } = &func.body[0].kind else {
    return None;
  };
  if args.len() != func.params.len() {
    return None;
  }
  for (i, (param, arg)) in func.params.iter().zip(args.iter()).enumerate() {
    if param.idx != (60_000 + i) as u16 || !param.sym.starts_with("__proc_arg_") {
      return None;
    }
    match &arg.kind {
      TypedExprKind::Local { idx, .. } if *idx == param.idx => {}
      _ => return None,
    }
  }
  Some(*proc)
}

fn bind_fn_params(
  fn_name: &str,
  func: &TypedFn,
  args: &[Calcit],
  scope: &mut CalcitScope,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  let required = func.params.len();
  if let Some(rest) = &func.rest_param {
    if args.len() < required {
      return Err(native_typed_ir_err(
        CalcitErrKind::Arity,
        format!("function `{fn_name}` expected at least {required} argument(s), got {}", args.len()),
        call_stack,
      ));
    }
    for (param, val) in func.params.iter().zip(args.iter()) {
      scope.insert_mut(param.idx, val.clone());
    }
    let rest_list = Calcit::from(args[required..].to_vec());
    scope.insert_mut(rest.idx, rest_list);
  } else {
    let trailing_option_count = func.params.iter().rev().take_while(|p| p.ty.is_option_type()).count();
    let min_required = required - trailing_option_count;
    if args.len() < min_required || args.len() > required {
      return Err(native_typed_ir_err(
        CalcitErrKind::Arity,
        format!(
          "function `{fn_name}` expected {min_required}..={required} argument(s), got {}",
          args.len()
        ),
        call_stack,
      ));
    }
    for (i, param) in func.params.iter().enumerate() {
      let val = match args.get(i) {
        Some(v) => v.clone(),
        None => builtins::core_enum_value("Option", "none", vec![])?,
      };
      scope.insert_mut(param.idx, val);
    }
  }
  Ok(())
}

pub(super) fn is_anonymous_enum_def(def: &CalcitEnumDef) -> bool {
  CalcitTypeAnnotation::is_anonymous_enum_def(def) || (def.definition_ref().is_none() && def.name().ref_str() == "AnonymousEnum")
}

fn flatten_spread_args(parts: &[Calcit], intrinsic_name: &str, call_stack: &CallStackList) -> Result<Vec<Calcit>, CalcitErr> {
  let Some((last, prefix)) = parts.split_last() else {
    return Err(native_typed_ir_err(
      CalcitErrKind::Arity,
      format!("`{intrinsic_name}` expected a trailing spread list"),
      call_stack,
    ));
  };
  let Calcit::List(tail) = last else {
    return Err(native_typed_ir_err(
      CalcitErrKind::Type,
      format!("`{intrinsic_name}` expected a List as final spread argument, got: {last}"),
      call_stack,
    ));
  };
  let mut flat = Vec::with_capacity(prefix.len() + tail.len());
  flat.extend_from_slice(prefix);
  for item in tail.iter() {
    flat.push(item.to_owned());
  }
  Ok(flat)
}

pub(super) fn eval_tag_accessor(tag: &EdnTag, args: &[Calcit], call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
  if args.len() != 1 {
    return Err(native_typed_ir_err(
      CalcitErrKind::Arity,
      format!("tag accessor `:{tag}` expected 1 argument, got {}", args.len()),
      call_stack,
    ));
  }
  match &args[0] {
    Calcit::Struct(s) => s.get(tag.ref_str()).cloned().ok_or_else(|| {
      native_typed_ir_err(
        CalcitErrKind::Type,
        format!("struct `{}` does not define field `:{tag}`", s.struct_ref.name),
        call_stack,
      )
    }),
    Calcit::Map(m) => Ok(m.get(&Calcit::Tag(tag.clone())).cloned().unwrap_or(Calcit::Nil)),
    other => Err(native_typed_ir_err(
      CalcitErrKind::Type,
      format!("tag accessor `:{tag}` expected a struct or map, got: {other}"),
      call_stack,
    )),
  }
}

pub(super) fn resolve_runtime_struct_def(def: &Arc<CalcitStructDef>, call_stack: &CallStackList) -> Arc<CalcitStructDef> {
  if let Some(fqn) = &def.definition_ref
    && let Some((ns, name)) = fqn.rsplit_once('/')
    && let Ok(Calcit::StructDef(live)) = runner::evaluate_symbol_from_program(name, ns, None, call_stack)
  {
    return live;
  }
  def.clone()
}

pub(super) fn resolve_runtime_enum_def(def: &Arc<CalcitEnumDef>, call_stack: &CallStackList) -> Arc<CalcitEnumDef> {
  if let Some(fqn) = def.definition_ref()
    && let Some((ns, name)) = fqn.rsplit_once('/')
    && let Ok(Calcit::EnumDef(live)) = runner::evaluate_symbol_from_program(name, ns, None, call_stack)
  {
    return live;
  }
  def.clone()
}
