use std::collections::HashMap;
use std::sync::{Arc, OnceLock, Weak};

use cirru_edn::EdnTag;
use foldhash::fast::FixedState;

use crate::builtins;
use crate::calcit::{
  CORE_NS, Calcit, CalcitAnyBox, CalcitArgLabel, CalcitDynTrait, CalcitEnumDef, CalcitEnumValue, CalcitErr, CalcitErrKind, CalcitFn,
  CalcitFnArgs, CalcitFnCallShape, CalcitFnUsageMeta, CalcitImpl, CalcitLocal, CalcitProc, CalcitScope, CalcitStructDef,
  CalcitStructValue, CalcitTypeAnnotation, MethodKind, ScopePair, empty_struct_values, gen_core_id, number_value_eq,
};
use crate::call_stack::{CallStackList, FrameArgs, FrameCode, FrameStr, StackKind, using_stack, with_frame};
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
  /// Next iteration's evaluated arguments are stored in `self.recur_buf`.
  Recur,
}

struct TypedClosure {
  ns: Arc<str>,
  name: Arc<str>,
  func: TypedFn,
  trailing_option_count: usize,
  captured_scope: CalcitScope,
  owner: Weak<CalcitFn>,
}

#[derive(Clone, Copy)]
struct IndexedTypedFn<'a> {
  ns: &'a Arc<str>,
  name: &'a Arc<str>,
  func: &'a TypedFn,
  trailing_option_count: usize,
  is_fixed_normal: bool,
}

#[inline]
fn count_trailing_option_params(func: &TypedFn) -> usize {
  if func.rest_param.is_some() {
    0
  } else {
    func.params.iter().rev().take_while(|p| p.ty.is_option_type()).count()
  }
}

#[inline]
fn attach_stack_if_empty(result: Result<Calcit, CalcitErr>, call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
  if using_stack() {
    result.map_err(|err| {
      if err.stack.is_empty() {
        let mut stacked = err;
        call_stack.clone_into(&mut stacked.stack);
        stacked
      } else {
        err
      }
    })
  } else {
    result
  }
}

/// Direct evaluator for verified [`TypedProgram`] modules.
///
/// Covers the portable static-core expression subset directly without falling back
/// to legacy `Calcit` AST evaluation, while interoperating cleanly with `calcit.core`
/// procs and definitions and reporting explicit fail-closed diagnostics for unsupported
/// host/opaque forms.
pub struct TypedIrEvaluator<'a> {
  program: &'a TypedProgram,
  /// Pre-indexed top-level functions for O(1) `CallDirect` dispatch without `Arc<str>` clones.
  fn_table: HashMap<&'a str, HashMap<&'a str, IndexedTypedFn<'a>, FixedState>, FixedState>,
  /// 1-entry MRU pointer cache (`(callee_ns_ptr, callee_def_ptr) -> IndexedTypedFn`) avoiding
  /// string hashing on recursive and tight-loop `CallDirect` sites.
  last_direct_fn: Option<((usize, usize), IndexedTypedFn<'a>)>,
  /// Memoized top-level values (`Const`, `GlobalRef`, `StructDef`, `EnumDef`, `TraitDef`, `ImplDef`, `Function`, external `calcit.core`).
  globals: HashMap<(Arc<str>, Arc<str>), Calcit, FixedState>,
  /// Closure registry keyed by `Calcit::Fn { id, .. }` so first-class `TypedFn` closures
  /// called via `CallDynamic` execute directly in `TypedIrEvaluator` without deep-cloning ASTs.
  closures: HashMap<Arc<str>, Arc<TypedClosure>, FixedState>,
  /// Contiguous lexical binding stack shared across all active function, `let`, and `match` frames.
  scope_stack: Vec<ScopePair>,
  /// Reusable scratch buffer holding evaluated `recur` arguments between `Recur` and the enclosing loop head.
  recur_buf: Vec<Calcit>,
  /// Memoized live runtime `StructDef` resolutions keyed by `Arc::as_ptr` address.
  resolved_struct_defs: HashMap<usize, Arc<CalcitStructDef>, FixedState>,
  /// Memoized live runtime `EnumDef` resolutions keyed by `Arc::as_ptr` address.
  resolved_enum_defs: HashMap<usize, Arc<CalcitEnumDef>, FixedState>,
  /// Cached `Arc<Calcit::Tag>` handles for enum variant construction.
  variant_tags: HashMap<EdnTag, Arc<Calcit>, FixedState>,
}

impl<'a> TypedIrEvaluator<'a> {
  pub fn new(program: &'a TypedProgram) -> Self {
    let mut fn_table: HashMap<&'a str, HashMap<&'a str, IndexedTypedFn<'a>, FixedState>, FixedState> =
      HashMap::with_capacity_and_hasher(program.modules.len(), FixedState::default());
    for (ns_key, module) in &program.modules {
      let mut mod_fns: HashMap<&'a str, IndexedTypedFn<'a>, FixedState> = HashMap::with_hasher(FixedState::default());
      for (def_key, def) in &module.defs {
        if let TypedDefKind::Function(func) = &def.kind {
          let trailing_option_count = count_trailing_option_params(func);
          let is_fixed_normal = func.rest_param.is_none()
            && trailing_option_count == 0
            && matches!(func.export_kind, TypedExportKind::Normal | TypedExportKind::WasmExport { .. });
          mod_fns.insert(
            def_key.as_ref(),
            IndexedTypedFn {
              ns: ns_key,
              name: def_key,
              func,
              trailing_option_count,
              is_fixed_normal,
            },
          );
        }
      }
      if !mod_fns.is_empty() {
        fn_table.insert(ns_key.as_ref(), mod_fns);
      }
    }

    Self {
      program,
      fn_table,
      last_direct_fn: None,
      globals: HashMap::with_hasher(FixedState::default()),
      closures: HashMap::with_hasher(FixedState::default()),
      scope_stack: Vec::with_capacity(64),
      recur_buf: Vec::with_capacity(8),
      resolved_struct_defs: HashMap::with_hasher(FixedState::default()),
      resolved_enum_defs: HashMap::with_hasher(FixedState::default()),
      variant_tags: HashMap::with_hasher(FixedState::default()),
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
    if let Some(&indexed) = self.fn_table.get(init_ns).and_then(|m| m.get(init_def)) {
      return self.eval_typed_fn_with_meta(
        indexed.ns,
        indexed.name,
        indexed.func,
        indexed.trailing_option_count,
        &[],
        params,
        call_stack,
      );
    }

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
        self.eval_typed_fn_with_meta(
          &ns_arc,
          &name_arc,
          func,
          count_trailing_option_params(func),
          &[],
          params,
          call_stack,
        )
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
    let saved_len = self.scope_stack.len();
    if !scope.is_empty() {
      self.scope_stack.extend_from_slice(scope.as_slice());
    }
    let res = self.eval_expr_in_frame(expr, saved_len, current_ns, call_stack);
    self.scope_stack.truncate(saved_len);
    res
  }

  #[inline]
  fn eval_expr_in_frame(
    &mut self,
    expr: &TypedExpr,
    frame_base: usize,
    current_ns: &Arc<str>,
    call_stack: &CallStackList,
  ) -> Result<Calcit, CalcitErr> {
    match self.eval_expr_step_in_frame(expr, frame_base, current_ns, call_stack)? {
      EvalOutcome::Value(v) => Ok(v),
      EvalOutcome::Recur => {
        self.recur_buf.clear();
        Err(native_typed_ir_err_at(
          CalcitErrKind::Unexpected,
          "unexpected `recur` escaping enclosing function or loop in Typed Core IR evaluator",
          call_stack,
          expr.location.as_deref().cloned(),
        ))
      }
    }
  }

  #[allow(clippy::too_many_arguments)]
  fn eval_typed_fn_with_meta(
    &mut self,
    fn_ns: &Arc<str>,
    fn_name: &Arc<str>,
    func: &TypedFn,
    trailing_option_count: usize,
    captured_pairs: &[ScopePair],
    initial_args: &[Calcit],
    call_stack: &CallStackList,
  ) -> Result<Calcit, CalcitErr> {
    match &func.export_kind {
      TypedExportKind::Normal | TypedExportKind::WasmExport { .. } => {}
      TypedExportKind::WasmImport { module, symbol } => {
        return crate::wasm::host_bridge::invoke_wasm_import_host_bridge(
          module,
          symbol,
          initial_args,
          &func.return_ty,
          fn_ns,
          call_stack,
        );
      }
      TypedExportKind::JsFfi { .. } => {
        return Err(native_typed_ir_err(
          CalcitErrKind::Unexpected,
          format!("cannot execute `:js-ffi` boundary function `{fn_ns}/{fn_name}` in Native Typed Core IR evaluator"),
          call_stack,
        ));
      }
    }

    with_frame(
      call_stack,
      FrameStr::Arc(fn_ns),
      FrameStr::Arc(fn_name),
      StackKind::Fn,
      FrameCode::Nil,
      FrameArgs::Slice(initial_args),
      |eval_stack| {
        runner::check_recursion_step(eval_stack)?;
        let saved_len = self.scope_stack.len();
        if !captured_pairs.is_empty() {
          self.scope_stack.extend_from_slice(captured_pairs);
        }
        let params_start = self.scope_stack.len();
        if let Err(err) = bind_fn_params_into(
          fn_name,
          func,
          trailing_option_count,
          initial_args,
          &mut self.scope_stack,
          eval_stack,
        ) {
          self.scope_stack.truncate(saved_len);
          return Err(err);
        }
        let params_end = self.scope_stack.len();
        let res = self.run_typed_fn_loop(
          fn_ns,
          fn_name,
          func,
          trailing_option_count,
          saved_len,
          params_start,
          params_end,
          eval_stack,
        );
        self.scope_stack.truncate(saved_len);
        res
      },
    )
  }

  #[allow(clippy::too_many_arguments)]
  fn run_typed_fn_loop(
    &mut self,
    fn_ns: &Arc<str>,
    fn_name: &Arc<str>,
    func: &TypedFn,
    trailing_option_count: usize,
    frame_base: usize,
    params_start: usize,
    mut params_end: usize,
    eval_stack: &CallStackList,
  ) -> Result<Calcit, CalcitErr> {
    let fixed_exact = func.rest_param.is_none() && trailing_option_count == 0;
    let required_len = func.params.len();

    if let [only_stmt] = func.body.as_slice() {
      loop {
        match self.eval_expr_step_in_frame(only_stmt, frame_base, fn_ns, eval_stack)? {
          EvalOutcome::Value(v) => return Ok(v),
          EvalOutcome::Recur => {
            runner::check_shutdown(eval_stack)?;
            if fixed_exact && self.recur_buf.len() == required_len && params_end == params_start + required_len {
              self.scope_stack.truncate(params_end);
              for (offset, val) in self.recur_buf.drain(..).enumerate() {
                self.scope_stack[params_start + offset].value = val;
              }
            } else {
              self.scope_stack.truncate(params_start);
              let next_args = std::mem::take(&mut self.recur_buf);
              bind_fn_params_into(fn_name, func, trailing_option_count, &next_args, &mut self.scope_stack, eval_stack)?;
              params_end = self.scope_stack.len();
            }
          }
        }
      }
    }

    loop {
      let mut last_value = Calcit::Unit;
      let mut did_recur = false;
      let body_len = func.body.len();
      for (idx, stmt) in func.body.iter().enumerate() {
        let is_last = idx + 1 == body_len;
        match self.eval_expr_step_in_frame(stmt, frame_base, fn_ns, eval_stack)? {
          EvalOutcome::Value(v) => {
            last_value = v;
          }
          EvalOutcome::Recur => {
            if !is_last {
              self.recur_buf.clear();
              return Err(native_typed_ir_err_at(
                CalcitErrKind::Unexpected,
                format!("non-tail `recur` in `{fn_ns}/{fn_name}`"),
                eval_stack,
                stmt.location.as_deref().cloned(),
              ));
            }
            did_recur = true;
            break;
          }
        }
      }

      if !did_recur {
        return Ok(last_value);
      }

      runner::check_shutdown(eval_stack)?;
      if fixed_exact && self.recur_buf.len() == required_len && params_end == params_start + required_len {
        self.scope_stack.truncate(params_end);
        for (offset, val) in self.recur_buf.drain(..).enumerate() {
          self.scope_stack[params_start + offset].value = val;
        }
      } else {
        self.scope_stack.truncate(params_start);
        let next_args = std::mem::take(&mut self.recur_buf);
        bind_fn_params_into(fn_name, func, trailing_option_count, &next_args, &mut self.scope_stack, eval_stack)?;
        params_end = self.scope_stack.len();
      }
    }
  }

  #[inline(always)]
  fn try_eval_number_expr(&self, expr: &TypedExpr, frame_base: usize, no_macro: bool) -> Option<f64> {
    match &expr.kind {
      TypedExprKind::Literal(TypedLiteral::Number(n)) => Some(*n),
      TypedExprKind::Local { idx, .. } => {
        let slice = &self.scope_stack[frame_base..];
        if let Some(top) = slice.last()
          && top.key == *idx
        {
          return match top.value {
            Calcit::Number(n) => Some(n),
            _ => None,
          };
        }
        for pair in slice.iter().rev().skip(1) {
          if pair.key == *idx {
            return match pair.value {
              Calcit::Number(n) => Some(n),
              _ => None,
            };
          }
        }
        None
      }
      TypedExprKind::CallProc { proc, args } if no_macro && args.len() == 2 => {
        use CalcitProc::*;
        match proc {
          NativeAdd => {
            Some(self.try_eval_number_expr(&args[0], frame_base, true)? + self.try_eval_number_expr(&args[1], frame_base, true)?)
          }
          NativeMinus => {
            Some(self.try_eval_number_expr(&args[0], frame_base, true)? - self.try_eval_number_expr(&args[1], frame_base, true)?)
          }
          NativeMultiply => {
            Some(self.try_eval_number_expr(&args[0], frame_base, true)? * self.try_eval_number_expr(&args[1], frame_base, true)?)
          }
          NativeDivide => {
            Some(self.try_eval_number_expr(&args[0], frame_base, true)? / self.try_eval_number_expr(&args[1], frame_base, true)?)
          }
          NativeNumberRem => {
            let x = self.try_eval_number_expr(&args[0], frame_base, true)?;
            let y = self.try_eval_number_expr(&args[1], frame_base, true)?;
            try_rem_safe_integers(x, y)
          }
          _ => None,
        }
      }
      TypedExprKind::CallDirect {
        callee_ns,
        callee_def,
        args,
      } if args.len() == 1 && callee_ns.as_ref() == CORE_NS && callee_def.as_ref() == "-" => {
        Some(-self.try_eval_number_expr(&args[0], frame_base, no_macro)?)
      }
      TypedExprKind::StructFieldGet {
        target,
        field,
        field_index,
      } => {
        let TypedExprKind::Local { idx, .. } = &target.kind else {
          return None;
        };
        let slice = &self.scope_stack[frame_base..];
        let val = slice.iter().rev().find(|pair| pair.key == *idx).map(|pair| &pair.value)?;
        let Calcit::Struct(struct_val) = val else {
          return None;
        };
        let field_val = if let Some(fi) = *field_index
          && struct_val.struct_ref.fields.get(fi) == Some(field)
        {
          struct_val.values.get(fi)
        } else {
          struct_val.get(field.ref_str())
        };
        match field_val {
          Some(Calcit::Number(n)) => Some(*n),
          _ => None,
        }
      }
      TypedExprKind::CallMethod { receiver, method, args }
        if args.len() == 2
          && method.trim_start_matches('.').trim_start_matches(':') == "get-or"
          && !(receiver.ty.contains_dynamic() && builtins::meta::trace_dyn_method_enabled()) =>
      {
        let TypedExprKind::Local { idx, .. } = &receiver.kind else {
          return None;
        };
        let slice = &self.scope_stack[frame_base..];
        let val = slice.iter().rev().find(|pair| pair.key == *idx).map(|pair| &pair.value)?;
        let index = self.try_eval_number_expr(&args[0], frame_base, no_macro)?;
        let default_val = self.try_eval_number_expr(&args[1], frame_base, no_macro)?;
        match val {
          Calcit::List(xs) => {
            if index.is_finite() && index >= 0.0 && index < xs.len() as f64 {
              if index.fract() == 0.0 {
                match xs[index as usize] {
                  Calcit::Number(v) => Some(v),
                  _ => None,
                }
              } else {
                None
              }
            } else {
              Some(default_val)
            }
          }
          Calcit::Buffer(buf) => {
            if index.is_finite() && index.fract() == 0.0 && index >= 0.0 && index < buf.len() as f64 {
              Some(f64::from(buf[index as usize]))
            } else {
              Some(default_val)
            }
          }
          _ => None,
        }
      }
      TypedExprKind::CallMethod { receiver, method, args }
        if args.len() == 1
          && method.trim_start_matches('.').trim_start_matches(':') == "unwrap-or"
          && !(receiver.ty.contains_dynamic() && builtins::meta::trace_dyn_method_enabled()) =>
      {
        self.try_eval_fused_number_lookup_unwrap_or(receiver, &args[0], frame_base, no_macro)
      }
      TypedExprKind::CallDirect {
        callee_ns,
        callee_def,
        args,
      } if args.len() == 2
        && callee_ns.as_ref() == CORE_NS
        && callee_def.as_ref() == "option:unwrap-or"
        && !(args[0].ty.contains_dynamic() && builtins::meta::trace_dyn_method_enabled()) =>
      {
        self.try_eval_fused_number_lookup_unwrap_or(&args[0], &args[1], frame_base, no_macro)
      }
      _ => None,
    }
  }

  #[inline]
  fn try_eval_fused_number_lookup_unwrap_or(
    &self,
    inner: &TypedExpr,
    fallback: &TypedExpr,
    frame_base: usize,
    no_macro: bool,
  ) -> Option<f64> {
    let lookup = extract_fused_lookup(inner)?;
    let (coll_expr, key_expr) = lookup.parts();
    let TypedExprKind::Local { idx, .. } = &coll_expr.kind else {
      return None;
    };
    let slice = &self.scope_stack[frame_base..];
    let val = slice.iter().rev().find(|pair| pair.key == *idx).map(|pair| &pair.value)?;
    let index = self.try_eval_number_expr(key_expr, frame_base, no_macro)?;
    let default_val = self.try_eval_number_expr(fallback, frame_base, no_macro)?;
    match (lookup, val) {
      (FusedLookupKind::Any { .. } | FusedLookupKind::ListNth { .. }, Calcit::List(xs)) => {
        if index.is_finite() && index >= 0.0 && index < xs.len() as f64 {
          if index.fract() == 0.0 {
            match xs[index as usize] {
              Calcit::Number(v) => Some(v),
              _ => None,
            }
          } else {
            // Fractional in-range index falls through so normal evaluation raises `&list:nth` error.
            None
          }
        } else {
          Some(default_val)
        }
      }
      (FusedLookupKind::Any { .. } | FusedLookupKind::BufferGet { .. }, Calcit::Buffer(buf)) => {
        if index.is_finite() && index.fract() == 0.0 && index >= 0.0 && index < buf.len() as f64 {
          Some(f64::from(buf[index as usize]))
        } else {
          Some(default_val)
        }
      }
      _ => None,
    }
  }

  #[inline(always)]
  fn eval_operand_in_frame(
    &mut self,
    expr: &TypedExpr,
    frame_base: usize,
    current_ns: &Arc<str>,
    call_stack: &CallStackList,
  ) -> Result<Calcit, CalcitErr> {
    match &expr.kind {
      TypedExprKind::Literal(lit) => Ok(eval_literal(lit)),
      TypedExprKind::Local { sym, idx } => {
        let slice = &self.scope_stack[frame_base..];
        if let Some(top) = slice.last()
          && top.key == *idx
        {
          return Ok(top.value.clone());
        }
        for pair in slice.iter().rev().skip(1) {
          if pair.key == *idx {
            return Ok(pair.value.clone());
          }
        }
        self.eval_local_fallback(frame_base, *idx, sym, expr, call_stack)
      }
      TypedExprKind::CallProc { proc, args } if !runner::macro_capability::has_active_macro_context() => {
        use CalcitProc::*;
        if args.len() == 2 {
          if matches!(
            proc,
            NativeAdd
              | NativeMinus
              | NativeMultiply
              | NativeDivide
              | NativeNumberRem
              | NativeLessThan
              | NativeGreaterThan
              | NativeEquals
          ) && let (Some(x), Some(y)) = (
            self.try_eval_number_expr(&args[0], frame_base, true),
            self.try_eval_number_expr(&args[1], frame_base, true),
          ) {
            match proc {
              NativeAdd => return Ok(Calcit::Number(x + y)),
              NativeMinus => return Ok(Calcit::Number(x - y)),
              NativeMultiply => return Ok(Calcit::Number(x * y)),
              NativeDivide => return Ok(Calcit::Number(x / y)),
              NativeNumberRem => {
                if let Some(r) = try_rem_safe_integers(x, y) {
                  return Ok(Calcit::Number(r));
                }
              }
              NativeLessThan => return Ok(Calcit::Bool(x < y)),
              NativeGreaterThan => return Ok(Calcit::Bool(x > y)),
              NativeEquals => return Ok(Calcit::Bool(number_value_eq(x, y))),
              _ => unreachable!(),
            }
          }
        } else if args.len() == 1 && matches!(proc, Not) {
          let inner = self.eval_operand_in_frame(&args[0], frame_base, current_ns, call_stack)?;
          if let Calcit::Bool(b) = inner {
            return Ok(Calcit::Bool(!b));
          }
          return builtins::handle_proc(*proc, &[inner], call_stack);
        }
        self.eval_expr_in_frame(expr, frame_base, current_ns, call_stack)
      }
      TypedExprKind::CallDirect {
        callee_ns,
        callee_def,
        args,
      } if callee_ns.as_ref() == CORE_NS => {
        if args.len() == 2 && matches!(callee_def.as_ref(), ">=" | "&>=" | "<=" | "&<=") {
          let no_macro = !runner::macro_capability::has_active_macro_context();
          if let (Some(x), Some(y)) = (
            self.try_eval_number_expr(&args[0], frame_base, no_macro),
            self.try_eval_number_expr(&args[1], frame_base, no_macro),
          ) {
            return Ok(Calcit::Bool(if matches!(callee_def.as_ref(), ">=" | "&>=") {
              x > y || number_value_eq(x, y)
            } else {
              x < y || number_value_eq(x, y)
            }));
          }
        } else if args.len() == 1 && callee_def.as_ref() == "-" {
          let no_macro = !runner::macro_capability::has_active_macro_context();
          if let Some(x) = self.try_eval_number_expr(&args[0], frame_base, no_macro) {
            return Ok(Calcit::Number(-x));
          }
        }
        self.eval_expr_in_frame(expr, frame_base, current_ns, call_stack)
      }
      _ => self.eval_expr_in_frame(expr, frame_base, current_ns, call_stack),
    }
  }

  #[cold]
  fn eval_local_fallback(
    &self,
    frame_base: usize,
    idx: u16,
    sym: &str,
    expr: &TypedExpr,
    call_stack: &CallStackList,
  ) -> Result<Calcit, CalcitErr> {
    let slice = &self.scope_stack[frame_base..];
    if !slice.is_empty()
      && let Some(fallback_idx) = CalcitLocal::lookup_sym(sym)
    {
      for pair in slice.iter().rev() {
        if pair.key == fallback_idx {
          return Ok(pair.value.clone());
        }
      }
    }
    Err(native_typed_ir_err_at(
      CalcitErrKind::Var,
      format!("unbound local `{sym}` (idx {idx}) in Typed Core IR evaluator"),
      call_stack,
      expr.location.as_deref().cloned(),
    ))
  }

  #[inline]
  fn lookup_local_in_frame(&self, frame_base: usize, idx: u16, sym: &str) -> Option<Calcit> {
    let slice = &self.scope_stack[frame_base..];
    for pair in slice.iter().rev() {
      if pair.key == idx {
        return Some(pair.value.clone());
      }
    }
    if !slice.is_empty()
      && let Some(fallback_idx) = CalcitLocal::lookup_sym(sym)
    {
      for pair in slice.iter().rev() {
        if pair.key == fallback_idx {
          return Some(pair.value.clone());
        }
      }
    }
    None
  }

  fn eval_expr_step_in_frame(
    &mut self,
    expr: &TypedExpr,
    frame_base: usize,
    current_ns: &Arc<str>,
    call_stack: &CallStackList,
  ) -> Result<EvalOutcome, CalcitErr> {
    let loc = || expr.location.as_deref().cloned();
    match &expr.kind {
      TypedExprKind::Literal(lit) => Ok(EvalOutcome::Value(eval_literal(lit))),

      TypedExprKind::Local { sym, idx } => match self.lookup_local_in_frame(frame_base, *idx, sym) {
        Some(v) => Ok(EvalOutcome::Value(v)),
        None => Err(native_typed_ir_err_at(
          CalcitErrKind::Var,
          format!("unbound local `{sym}` (idx {idx}) in Typed Core IR evaluator"),
          call_stack,
          loc(),
        )),
      },

      TypedExprKind::GlobalRef { ns, def, def_id } => {
        let v = self.resolve_global(ns, def, *def_id, call_stack)?;
        Ok(EvalOutcome::Value(v))
      }

      TypedExprKind::Let { binding, init, body } => {
        let init_val = self.eval_operand_in_frame(init, frame_base, current_ns, call_stack)?;
        let let_checkpoint = self.scope_stack.len();
        self.scope_stack.push(ScopePair {
          key: binding.idx,
          value: init_val,
        });
        let res = self.eval_body_sequence_in_frame(body, frame_base, current_ns, call_stack);
        self.scope_stack.truncate(let_checkpoint);
        res
      }

      TypedExprKind::Do(items) => self.eval_body_sequence_in_frame(items, frame_base, current_ns, call_stack),

      TypedExprKind::If {
        cond,
        then_branch,
        else_branch,
      } => {
        let cond_val = self.eval_operand_in_frame(cond, frame_base, current_ns, call_stack)?;
        match cond_val {
          Calcit::Bool(true) => self.eval_expr_step_in_frame(then_branch, frame_base, current_ns, call_stack),
          Calcit::Bool(false) | Calcit::Nil => self.eval_expr_step_in_frame(else_branch, frame_base, current_ns, call_stack),
          other => Err(native_typed_ir_err_at(
            CalcitErrKind::Type,
            format!("`if` condition expected Bool, got: {other}"),
            call_stack,
            cond.location.as_deref().cloned(),
          )),
        }
      }

      TypedExprKind::Recur(args) => {
        // Evaluate all arguments onto the Rust stack (or local Vec for >6 args) BEFORE touching
        // `self.recur_buf` so nested `loop`/`recur` expressions inside `args` remain 100% reentrant.
        match args.len() {
          0 => {
            self.recur_buf.clear();
          }
          1 => {
            let a0 = self.eval_operand_in_frame(&args[0], frame_base, current_ns, call_stack)?;
            self.recur_buf.clear();
            self.recur_buf.push(a0);
          }
          2 => {
            let a0 = self.eval_operand_in_frame(&args[0], frame_base, current_ns, call_stack)?;
            let a1 = self.eval_operand_in_frame(&args[1], frame_base, current_ns, call_stack)?;
            self.recur_buf.clear();
            self.recur_buf.extend([a0, a1]);
          }
          3 => {
            let a0 = self.eval_operand_in_frame(&args[0], frame_base, current_ns, call_stack)?;
            let a1 = self.eval_operand_in_frame(&args[1], frame_base, current_ns, call_stack)?;
            let a2 = self.eval_operand_in_frame(&args[2], frame_base, current_ns, call_stack)?;
            self.recur_buf.clear();
            self.recur_buf.extend([a0, a1, a2]);
          }
          4 => {
            let a0 = self.eval_operand_in_frame(&args[0], frame_base, current_ns, call_stack)?;
            let a1 = self.eval_operand_in_frame(&args[1], frame_base, current_ns, call_stack)?;
            let a2 = self.eval_operand_in_frame(&args[2], frame_base, current_ns, call_stack)?;
            let a3 = self.eval_operand_in_frame(&args[3], frame_base, current_ns, call_stack)?;
            self.recur_buf.clear();
            self.recur_buf.extend([a0, a1, a2, a3]);
          }
          n => {
            let mut evaluated = Vec::with_capacity(n);
            for arg in args {
              evaluated.push(self.eval_operand_in_frame(arg, frame_base, current_ns, call_stack)?);
            }
            self.recur_buf.clear();
            self.recur_buf.extend(evaluated);
          }
        }
        Ok(EvalOutcome::Recur)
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
            self.eval_body_sequence_in_frame(&body_fn.body, frame_base, current_ns, call_stack)
          } else if let TypedExprKind::Lambda(body_fn) = &args[0].kind {
            let captured = self.scope_stack[frame_base..].to_vec();
            self
              .eval_typed_fn_with_meta(
                current_ns,
                &Arc::from("<try>"),
                body_fn,
                count_trailing_option_params(body_fn),
                &captured,
                &[],
                call_stack,
              )
              .map(EvalOutcome::Value)
          } else {
            let thunk_val = self.eval_expr_in_frame(&args[0], frame_base, current_ns, call_stack)?;
            self.invoke_value(&thunk_val, &[], call_stack).map(EvalOutcome::Value)
          };
          return match body_res {
            Ok(outcome) => Ok(outcome),
            Err(failure) => {
              let handler_val = self.eval_expr_in_frame(&args[1], frame_base, current_ns, call_stack)?;
              let err_data = Calcit::Str(failure.msg.into());
              let val = self.invoke_value(&handler_val, &[err_data], call_stack)?;
              Ok(EvalOutcome::Value(val))
            }
          };
        }

        if callee_ns.as_ref() == CORE_NS && callee_def.as_ref() == "option:unwrap-or" && args.len() == 2 {
          let trace_dyn = args[0].ty.contains_dynamic() && builtins::meta::trace_dyn_method_enabled();
          if !trace_dyn
            && let Some(res) = self.try_eval_fused_lookup_unwrap_or(&args[0], &args[1], None, frame_base, current_ns, call_stack)
          {
            return Ok(EvalOutcome::Value(res?));
          }
        }

        if let Some(indexed) = self.lookup_direct_fn(callee_ns, callee_def) {
          if !using_stack() && indexed.is_fixed_normal && args.len() == indexed.func.params.len() {
            let val = self.eval_direct_fixed_fn_no_stack(indexed, args, frame_base, current_ns, call_stack)?;
            return Ok(EvalOutcome::Value(val));
          }
          let val = match args.len() {
            0 => self.eval_typed_fn_with_meta(
              indexed.ns,
              indexed.name,
              indexed.func,
              indexed.trailing_option_count,
              &[],
              &[],
              call_stack,
            )?,
            1 => {
              let a0 = [self.eval_operand_in_frame(&args[0], frame_base, current_ns, call_stack)?];
              self.eval_typed_fn_with_meta(
                indexed.ns,
                indexed.name,
                indexed.func,
                indexed.trailing_option_count,
                &[],
                &a0,
                call_stack,
              )?
            }
            2 => {
              let a01 = [
                self.eval_operand_in_frame(&args[0], frame_base, current_ns, call_stack)?,
                self.eval_operand_in_frame(&args[1], frame_base, current_ns, call_stack)?,
              ];
              self.eval_typed_fn_with_meta(
                indexed.ns,
                indexed.name,
                indexed.func,
                indexed.trailing_option_count,
                &[],
                &a01,
                call_stack,
              )?
            }
            3 => {
              let a012 = [
                self.eval_operand_in_frame(&args[0], frame_base, current_ns, call_stack)?,
                self.eval_operand_in_frame(&args[1], frame_base, current_ns, call_stack)?,
                self.eval_operand_in_frame(&args[2], frame_base, current_ns, call_stack)?,
              ];
              self.eval_typed_fn_with_meta(
                indexed.ns,
                indexed.name,
                indexed.func,
                indexed.trailing_option_count,
                &[],
                &a012,
                call_stack,
              )?
            }
            4 => {
              let a0123 = [
                self.eval_operand_in_frame(&args[0], frame_base, current_ns, call_stack)?,
                self.eval_operand_in_frame(&args[1], frame_base, current_ns, call_stack)?,
                self.eval_operand_in_frame(&args[2], frame_base, current_ns, call_stack)?,
                self.eval_operand_in_frame(&args[3], frame_base, current_ns, call_stack)?,
              ];
              self.eval_typed_fn_with_meta(
                indexed.ns,
                indexed.name,
                indexed.func,
                indexed.trailing_option_count,
                &[],
                &a0123,
                call_stack,
              )?
            }
            n => {
              let mut arg_vals = Vec::with_capacity(n);
              for arg in args {
                arg_vals.push(self.eval_operand_in_frame(arg, frame_base, current_ns, call_stack)?);
              }
              self.eval_typed_fn_with_meta(
                indexed.ns,
                indexed.name,
                indexed.func,
                indexed.trailing_option_count,
                &[],
                &arg_vals,
                call_stack,
              )?
            }
          };
          return Ok(EvalOutcome::Value(val));
        }

        let val = match args.len() {
          0 => self.invoke_direct_non_fn(callee_ns, callee_def, &[], call_stack)?,
          1 => {
            let a0 = [self.eval_operand_in_frame(&args[0], frame_base, current_ns, call_stack)?];
            self.invoke_direct_non_fn(callee_ns, callee_def, &a0, call_stack)?
          }
          2 => {
            let a01 = [
              self.eval_operand_in_frame(&args[0], frame_base, current_ns, call_stack)?,
              self.eval_operand_in_frame(&args[1], frame_base, current_ns, call_stack)?,
            ];
            self.invoke_direct_non_fn(callee_ns, callee_def, &a01, call_stack)?
          }
          3 => {
            let a012 = [
              self.eval_operand_in_frame(&args[0], frame_base, current_ns, call_stack)?,
              self.eval_operand_in_frame(&args[1], frame_base, current_ns, call_stack)?,
              self.eval_operand_in_frame(&args[2], frame_base, current_ns, call_stack)?,
            ];
            self.invoke_direct_non_fn(callee_ns, callee_def, &a012, call_stack)?
          }
          4 => {
            let a0123 = [
              self.eval_operand_in_frame(&args[0], frame_base, current_ns, call_stack)?,
              self.eval_operand_in_frame(&args[1], frame_base, current_ns, call_stack)?,
              self.eval_operand_in_frame(&args[2], frame_base, current_ns, call_stack)?,
              self.eval_operand_in_frame(&args[3], frame_base, current_ns, call_stack)?,
            ];
            self.invoke_direct_non_fn(callee_ns, callee_def, &a0123, call_stack)?
          }
          n => {
            let mut arg_vals = Vec::with_capacity(n);
            for arg in args {
              arg_vals.push(self.eval_operand_in_frame(arg, frame_base, current_ns, call_stack)?);
            }
            self.invoke_direct_non_fn(callee_ns, callee_def, &arg_vals, call_stack)?
          }
        };
        Ok(EvalOutcome::Value(val))
      }

      TypedExprKind::CallProc { proc, args } => {
        let val = self.eval_call_proc_in_frame(*proc, args, frame_base, current_ns, call_stack)?;
        Ok(EvalOutcome::Value(val))
      }

      TypedExprKind::CallDynamic { callee, args } => {
        // Fast path: immediately-invoked Lambda (including lowered `loop`/`recur`).
        if let TypedExprKind::Lambda(func) = &callee.kind {
          let trailing_opt = if func.rest_param.is_none() && func.params.last().is_some_and(|p| p.ty.is_option_type()) {
            count_trailing_option_params(func)
          } else {
            0
          };
          // Borrow-free frame setup: evaluate args in caller frame, then append caller's active
          // frame slice directly inside `self.scope_stack` without allocating a temporary `CalcitScope`!
          static INLINE_LAMBDA_NAME: OnceLock<Arc<str>> = OnceLock::new();
          let lambda_name = INLINE_LAMBDA_NAME.get_or_init(|| Arc::from("<lambda>"));
          let val = match args.len() {
            0 => self.eval_inline_lambda(current_ns, lambda_name, func, trailing_opt, frame_base, &[], call_stack)?,
            1 => {
              let a0 = [self.eval_expr_in_frame(&args[0], frame_base, current_ns, call_stack)?];
              self.eval_inline_lambda(current_ns, lambda_name, func, trailing_opt, frame_base, &a0, call_stack)?
            }
            2 => {
              let a01 = [
                self.eval_expr_in_frame(&args[0], frame_base, current_ns, call_stack)?,
                self.eval_expr_in_frame(&args[1], frame_base, current_ns, call_stack)?,
              ];
              self.eval_inline_lambda(current_ns, lambda_name, func, trailing_opt, frame_base, &a01, call_stack)?
            }
            3 => {
              let a012 = [
                self.eval_expr_in_frame(&args[0], frame_base, current_ns, call_stack)?,
                self.eval_expr_in_frame(&args[1], frame_base, current_ns, call_stack)?,
                self.eval_expr_in_frame(&args[2], frame_base, current_ns, call_stack)?,
              ];
              self.eval_inline_lambda(current_ns, lambda_name, func, trailing_opt, frame_base, &a012, call_stack)?
            }
            4 => {
              let a0123 = [
                self.eval_expr_in_frame(&args[0], frame_base, current_ns, call_stack)?,
                self.eval_expr_in_frame(&args[1], frame_base, current_ns, call_stack)?,
                self.eval_expr_in_frame(&args[2], frame_base, current_ns, call_stack)?,
                self.eval_expr_in_frame(&args[3], frame_base, current_ns, call_stack)?,
              ];
              self.eval_inline_lambda(current_ns, lambda_name, func, trailing_opt, frame_base, &a0123, call_stack)?
            }
            n => {
              let mut arg_vals = Vec::with_capacity(n);
              for arg in args {
                arg_vals.push(self.eval_expr_in_frame(arg, frame_base, current_ns, call_stack)?);
              }
              self.eval_inline_lambda(current_ns, lambda_name, func, trailing_opt, frame_base, &arg_vals, call_stack)?
            }
          };
          return Ok(EvalOutcome::Value(val));
        }

        let callee_val = self.eval_expr_in_frame(callee, frame_base, current_ns, call_stack)?;
        let val = match args.len() {
          0 => self.invoke_value(&callee_val, &[], call_stack)?,
          1 => {
            let a0 = [self.eval_expr_in_frame(&args[0], frame_base, current_ns, call_stack)?];
            self.invoke_value(&callee_val, &a0, call_stack)?
          }
          2 => {
            let a01 = [
              self.eval_expr_in_frame(&args[0], frame_base, current_ns, call_stack)?,
              self.eval_expr_in_frame(&args[1], frame_base, current_ns, call_stack)?,
            ];
            self.invoke_value(&callee_val, &a01, call_stack)?
          }
          3 => {
            let a012 = [
              self.eval_expr_in_frame(&args[0], frame_base, current_ns, call_stack)?,
              self.eval_expr_in_frame(&args[1], frame_base, current_ns, call_stack)?,
              self.eval_expr_in_frame(&args[2], frame_base, current_ns, call_stack)?,
            ];
            self.invoke_value(&callee_val, &a012, call_stack)?
          }
          n => {
            let mut arg_vals = Vec::with_capacity(n);
            for arg in args {
              arg_vals.push(self.eval_expr_in_frame(arg, frame_base, current_ns, call_stack)?);
            }
            self.invoke_value(&callee_val, &arg_vals, call_stack)?
          }
        };
        Ok(EvalOutcome::Value(val))
      }

      TypedExprKind::CallMethod { receiver, method, args } => {
        let warn_dynamic = receiver.ty.contains_dynamic();
        let val = self.eval_call_method_in_frame(receiver, method, args, warn_dynamic, frame_base, current_ns, call_stack)?;
        Ok(EvalOutcome::Value(val))
      }

      TypedExprKind::TraitCall {
        trait_def,
        trait_ref,
        method,
        receiver,
        args,
      } => {
        let trace_dyn = receiver.ty.contains_dynamic() && builtins::meta::trace_dyn_method_enabled();
        if !trace_dyn && args.len() <= 2 {
          let method_name = method.ref_str().trim_start_matches('.').trim_start_matches(':');
          let eval_trait_val = if trait_def.is_none() {
            Some(self.eval_expr_in_frame(trait_ref, frame_base, current_ns, call_stack)?)
          } else {
            None
          };
          let recv_val = self.eval_operand_in_frame(receiver, frame_base, current_ns, call_stack)?;
          let trait_fqn = match (trait_def, &eval_trait_val) {
            (Some(td), _) => td.definition_ref.as_deref(),
            (None, Some(Calcit::Trait(td))) => td.definition_ref.as_deref(),
            _ => None,
          };

          match args.len() {
            0 => {
              if matches!(
                (trait_fqn, method_name),
                (Some("calcit.core/Countable"), "count")
                  | (Some("calcit.core/Len"), "len")
                  | (Some("calcit.core/EmptyCheck"), "empty?")
              ) && let Some(res) = try_fast_method_0(&recv_val, method_name, call_stack)
              {
                return Ok(EvalOutcome::Value(res?));
              }
              let trait_val = match eval_trait_val {
                Some(v) => v,
                None => Calcit::Trait(trait_def.as_ref().expect("checked Some").clone()),
              };
              let call_args = [trait_val, Calcit::Tag(method.clone()), recv_val];
              let val = builtins::meta::trait_call(&call_args, call_stack)?;
              return Ok(EvalOutcome::Value(val));
            }
            1 => {
              let arg0 = self.eval_operand_in_frame(&args[0], frame_base, current_ns, call_stack)?;
              match (trait_fqn, method_name, &recv_val, &arg0) {
                (Some("calcit.core/Lookup"), "get", Calcit::Map(m), k) => {
                  return Ok(EvalOutcome::Value(builtins::option_value::from_lookup(m.get(k).cloned())?));
                }
                (Some("calcit.core/Lookup"), "get", Calcit::List(xs), Calcit::Number(n))
                | (Some("calcit.core/Sequence"), "nth", Calcit::List(xs), Calcit::Number(n)) => {
                  if n.is_finite() && *n >= 0.0 && *n < xs.len() as f64 {
                    if n.fract() == 0.0 {
                      return Ok(EvalOutcome::Value(builtins::option_value::some(xs[*n as usize].clone())?));
                    }
                    // Fractional in-range index falls through to preserve `&list:nth` error.
                  } else {
                    return Ok(EvalOutcome::Value(builtins::option_value::none()?));
                  }
                }
                (Some("calcit.core/Lookup"), "get", Calcit::Buffer(buf), Calcit::Number(n)) => {
                  let found = if n.is_finite() && n.fract() == 0.0 && *n >= 0.0 && *n < buf.len() as f64 {
                    buf.get(*n as usize).map(|b| Calcit::Number(f64::from(*b)))
                  } else {
                    None
                  };
                  return Ok(EvalOutcome::Value(builtins::option_value::from_lookup(found)?));
                }
                (Some("calcit.core/ContainsKey"), "contains?", Calcit::Map(m), k) => {
                  return Ok(EvalOutcome::Value(Calcit::Bool(m.contains_key(k))));
                }
                (Some("calcit.core/ContainsKey"), "contains?", Calcit::Set(s), v)
                | (Some("calcit.core/Searchable"), "includes?", Calcit::Set(s), v) => {
                  return Ok(EvalOutcome::Value(Calcit::Bool(s.contains(v))));
                }
                (Some("calcit.core/Searchable"), "includes?", Calcit::List(xs), v) => {
                  return Ok(EvalOutcome::Value(Calcit::Bool(xs.index_of(v).is_some())));
                }
                (Some("calcit.core/Dissociable"), "dissoc", Calcit::Map(m), k) => {
                  let mut next = m.clone();
                  next.remove_mut(k);
                  return Ok(EvalOutcome::Value(Calcit::Map(next)));
                }
                (Some("calcit.core/Dissociable"), "dissoc", Calcit::List(xs), Calcit::Number(n))
                  if n.is_finite() && n.fract() == 0.0 && *n >= 0.0 && *n < xs.len() as f64 =>
                {
                  return Ok(EvalOutcome::Value(Calcit::from(xs.dissoc(*n as usize)?)));
                }
                _ => {}
              }
              let trait_val = match eval_trait_val {
                Some(v) => v,
                None => Calcit::Trait(trait_def.as_ref().expect("checked Some").clone()),
              };
              let call_args = [trait_val, Calcit::Tag(method.clone()), recv_val, arg0];
              let val = builtins::meta::trait_call(&call_args, call_stack)?;
              return Ok(EvalOutcome::Value(val));
            }
            2 => {
              let arg0 = self.eval_operand_in_frame(&args[0], frame_base, current_ns, call_stack)?;
              let arg1 = self.eval_operand_in_frame(&args[1], frame_base, current_ns, call_stack)?;
              match (trait_fqn, method_name, &recv_val) {
                (Some("calcit.core/Associable"), "assoc", Calcit::List(xs)) => {
                  if let Calcit::Number(n) = &arg0
                    && n.is_finite()
                    && n.fract() == 0.0
                    && *n >= 0.0
                    && *n < xs.len() as f64
                  {
                    return Ok(EvalOutcome::Value(Calcit::List(Arc::new(xs.assoc(*n as usize, arg1)?))));
                  }
                  // OOB / fractional / non-number falls through to preserve exact diagnostics.
                }
                (Some("calcit.core/Associable"), "assoc", Calcit::Map(m)) => {
                  let mut next = m.clone();
                  next.insert_mut(arg0, arg1);
                  return Ok(EvalOutcome::Value(Calcit::Map(next)));
                }
                _ => {}
              }
              let trait_val = match eval_trait_val {
                Some(v) => v,
                None => Calcit::Trait(trait_def.as_ref().expect("checked Some").clone()),
              };
              let call_args = [trait_val, Calcit::Tag(method.clone()), recv_val, arg0, arg1];
              let val = builtins::meta::trait_call(&call_args, call_stack)?;
              return Ok(EvalOutcome::Value(val));
            }
            _ => unreachable!(),
          }
        }
        let trait_val = match trait_def {
          Some(td) => Calcit::Trait(td.clone()),
          None => self.eval_expr_in_frame(trait_ref, frame_base, current_ns, call_stack)?,
        };
        let mut call_args = Vec::with_capacity(args.len() + 3);
        call_args.push(trait_val);
        call_args.push(Calcit::Tag(method.clone()));
        call_args.push(self.eval_expr_in_frame(receiver, frame_base, current_ns, call_stack)?);
        for arg in args {
          call_args.push(self.eval_expr_in_frame(arg, frame_base, current_ns, call_stack)?);
        }
        let val = builtins::meta::trait_call(&call_args, call_stack)?;
        Ok(EvalOutcome::Value(val))
      }

      TypedExprKind::StructConstruct { struct_def, fields } => {
        let val = self.eval_struct_construct_in_frame(struct_def.as_ref(), fields, loc, frame_base, current_ns, call_stack)?;
        Ok(EvalOutcome::Value(val))
      }

      TypedExprKind::StructFieldGet {
        target,
        field,
        field_index,
      } => {
        let target_val = self.eval_expr_in_frame(target, frame_base, current_ns, call_stack)?;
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
        let target_val = self.eval_expr_in_frame(target, frame_base, current_ns, call_stack)?;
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
          let new_val = self.eval_expr_in_frame(&upd.value, frame_base, current_ns, call_stack)?;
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
        // Allocate a fresh `Arc<[Calcit]>` per construction (matching `builtins::meta::new_named_enum_value`)
        // so `identical?` distinguishes separate constructions of 0-payload variants such as `None`,
        // while avoiding intermediate `Vec<Calcit>` allocations for 0..=4 payloads.
        let extra: Arc<[Calcit]> = match payloads.len() {
          0 => Arc::from([]),
          1 => Arc::from([self.eval_expr_in_frame(&payloads[0], frame_base, current_ns, call_stack)?]),
          2 => Arc::from([
            self.eval_expr_in_frame(&payloads[0], frame_base, current_ns, call_stack)?,
            self.eval_expr_in_frame(&payloads[1], frame_base, current_ns, call_stack)?,
          ]),
          3 => Arc::from([
            self.eval_expr_in_frame(&payloads[0], frame_base, current_ns, call_stack)?,
            self.eval_expr_in_frame(&payloads[1], frame_base, current_ns, call_stack)?,
            self.eval_expr_in_frame(&payloads[2], frame_base, current_ns, call_stack)?,
          ]),
          4 => Arc::from([
            self.eval_expr_in_frame(&payloads[0], frame_base, current_ns, call_stack)?,
            self.eval_expr_in_frame(&payloads[1], frame_base, current_ns, call_stack)?,
            self.eval_expr_in_frame(&payloads[2], frame_base, current_ns, call_stack)?,
            self.eval_expr_in_frame(&payloads[3], frame_base, current_ns, call_stack)?,
          ]),
          n => {
            let mut evaluated_payloads = Vec::with_capacity(n);
            for payload in payloads {
              evaluated_payloads.push(self.eval_expr_in_frame(payload, frame_base, current_ns, call_stack)?);
            }
            evaluated_payloads.into()
          }
        };
        let resolved_enum = enum_def
          .as_ref()
          .filter(|e| !is_anonymous_enum_def(e))
          .map(|e| self.resolve_enum_def_cached(e, call_stack));
        let tag = self.cached_variant_tag(variant);
        Ok(EvalOutcome::Value(Calcit::Enum(CalcitEnumValue {
          tag,
          extra,
          sum_type: resolved_enum,
        })))
      }

      TypedExprKind::Match { scrutinee, arms, .. } => {
        let scrutinee_val = self.eval_expr_in_frame(scrutinee, frame_base, current_ns, call_stack)?;
        for arm in arms {
          match &arm.pattern {
            TypedMatchPattern::Wildcard => {
              return self.eval_expr_step_in_frame(&arm.body, frame_base, current_ns, call_stack);
            }
            TypedMatchPattern::Variant { tag, bindings, .. } => {
              if let Calcit::Enum(enum_val) = &scrutinee_val
                && matches!(enum_val.tag.as_ref(), Calcit::Tag(t) if t == tag)
                && enum_val.extra.len() == bindings.len()
              {
                if bindings.is_empty() {
                  return self.eval_expr_step_in_frame(&arm.body, frame_base, current_ns, call_stack);
                }
                let match_checkpoint = self.scope_stack.len();
                for (binding, payload) in bindings.iter().zip(enum_val.extra.iter()) {
                  self.scope_stack.push(ScopePair {
                    key: binding.idx,
                    value: payload.clone(),
                  });
                }
                let res = self.eval_expr_step_in_frame(&arm.body, frame_base, current_ns, call_stack);
                self.scope_stack.truncate(match_checkpoint);
                return res;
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
          vals.push(self.eval_expr_in_frame(elem, frame_base, current_ns, call_stack)?);
        }
        Ok(EvalOutcome::Value(Calcit::from(vals)))
      }

      TypedExprKind::TupleNth { tuple, index } => {
        let tuple_val = self.eval_expr_in_frame(tuple, frame_base, current_ns, call_stack)?;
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
          let k = self.eval_expr_in_frame(k_expr, frame_base, current_ns, call_stack)?;
          let v = self.eval_expr_in_frame(v_expr, frame_base, current_ns, call_stack)?;
          map.insert_mut(k, v);
        }
        Ok(EvalOutcome::Value(Calcit::Map(map)))
      }

      TypedExprKind::SetLiteral { elements, .. } => {
        let mut set = rpds::HashTrieSetSync::new_sync();
        for elem in elements {
          let v = self.eval_expr_in_frame(elem, frame_base, current_ns, call_stack)?;
          set.insert_mut(v);
        }
        Ok(EvalOutcome::Value(Calcit::Set(set)))
      }

      TypedExprKind::TypeValue(tv) => Ok(EvalOutcome::Value(match tv {
        TypedTypeValue::StructDef(s) => Calcit::StructDef(self.resolve_struct_def_cached(s, call_stack)),
        TypedTypeValue::EnumDef(e) => Calcit::EnumDef(self.resolve_enum_def_cached(e, call_stack)),
        TypedTypeValue::Trait(t) => Calcit::Trait(t.clone()),
        TypedTypeValue::Impl(i) => Calcit::Impl(i.clone()),
      })),

      TypedExprKind::DynBox { value, trait_def } => {
        let val = self.eval_expr_in_frame(value, frame_base, current_ns, call_stack)?;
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
        let val = self.eval_expr_in_frame(value, frame_base, current_ns, call_stack)?;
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
        let input = self.eval_expr_in_frame(boxed, frame_base, current_ns, call_stack)?;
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
          builtins::option_value::some(any_box.value.clone())?
        } else {
          builtins::option_value::none()?
        };
        Ok(EvalOutcome::Value(out))
      }

      TypedExprKind::Lambda(func) => {
        if let Some(proc) = unwrap_proc_eta_lambda(func) {
          return Ok(EvalOutcome::Value(Calcit::Proc(proc)));
        }
        let captured = CalcitScope::from_slice(&self.scope_stack[frame_base..]);
        let closure_val = self.make_closure(current_ns, &Arc::from("<lambda>"), func, &captured);
        Ok(EvalOutcome::Value(closure_val))
      }

      TypedExprKind::ResetRef { target, value } => {
        let target_val = self.eval_expr_in_frame(target, frame_base, current_ns, call_stack)?;
        let new_val = self.eval_expr_in_frame(value, frame_base, current_ns, call_stack)?;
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

  /// Evaluate an immediately-invoked `Lambda` (such as lowered `loop`/`recur`) by sharing the
  /// caller's active `scope_stack[caller_frame_base..]` without cloning into a `CalcitScope`.
  #[allow(clippy::too_many_arguments)]
  fn eval_inline_lambda(
    &mut self,
    fn_ns: &Arc<str>,
    fn_name: &Arc<str>,
    func: &TypedFn,
    trailing_option_count: usize,
    caller_frame_base: usize,
    initial_args: &[Calcit],
    call_stack: &CallStackList,
  ) -> Result<Calcit, CalcitErr> {
    // Notice: an inline `Lambda` inherits the caller's lexical bindings `scope_stack[caller_frame_base..saved_len]`,
    // so setting `frame_base = caller_frame_base` and `params_start = self.scope_stack.len()` avoids copying
    // the caller's scope at all while keeping shadowing & `recur` truncation at `params_start` exact!
    with_frame(
      call_stack,
      FrameStr::Arc(fn_ns),
      FrameStr::Arc(fn_name),
      StackKind::Fn,
      FrameCode::Nil,
      FrameArgs::Slice(initial_args),
      |eval_stack| {
        runner::check_recursion_step(eval_stack)?;
        let saved_len = self.scope_stack.len();
        let params_start = saved_len;
        if let Err(err) = bind_fn_params_into(
          fn_name,
          func,
          trailing_option_count,
          initial_args,
          &mut self.scope_stack,
          eval_stack,
        ) {
          self.scope_stack.truncate(saved_len);
          return Err(err);
        }
        let params_end = self.scope_stack.len();
        let res = self.run_typed_fn_loop(
          fn_ns,
          fn_name,
          func,
          trailing_option_count,
          caller_frame_base,
          params_start,
          params_end,
          eval_stack,
        );
        self.scope_stack.truncate(saved_len);
        res
      },
    )
  }

  fn eval_call_proc_in_frame(
    &mut self,
    proc: CalcitProc,
    args: &[TypedExpr],
    frame_base: usize,
    current_ns: &Arc<str>,
    call_stack: &CallStackList,
  ) -> Result<Calcit, CalcitErr> {
    use CalcitProc::*;
    let no_macro = !runner::macro_capability::has_active_macro_context();

    if no_macro {
      match (proc, args.len()) {
        (Not, 1) => {
          let a0 = self.eval_operand_in_frame(&args[0], frame_base, current_ns, call_stack)?;
          if let Calcit::Bool(b) = a0 {
            return Ok(Calcit::Bool(!b));
          }
          return builtins::handle_proc(proc, &[a0], call_stack);
        }
        (NilQuestion, 1) => {
          let a0 = self.eval_operand_in_frame(&args[0], frame_base, current_ns, call_stack)?;
          return Ok(Calcit::Bool(matches!(a0, Calcit::Nil)));
        }
        (NumberQuestion, 1) => {
          let a0 = self.eval_operand_in_frame(&args[0], frame_base, current_ns, call_stack)?;
          return Ok(Calcit::Bool(matches!(a0, Calcit::Number(_))));
        }
        (
          NativeAdd | NativeMinus | NativeMultiply | NativeDivide | NativeNumberRem | NativeLessThan | NativeGreaterThan | NativeEquals,
          2,
        ) => {
          let a0 = self.eval_operand_in_frame(&args[0], frame_base, current_ns, call_stack)?;
          let a1 = self.eval_operand_in_frame(&args[1], frame_base, current_ns, call_stack)?;
          if matches!(proc, NativeEquals) {
            return Ok(Calcit::Bool(a0 == a1));
          }
          if let (Calcit::Number(x), Calcit::Number(y)) = (&a0, &a1) {
            return match proc {
              NativeAdd => Ok(Calcit::Number(x + y)),
              NativeMinus => Ok(Calcit::Number(x - y)),
              NativeMultiply => Ok(Calcit::Number(x * y)),
              NativeDivide => Ok(Calcit::Number(x / y)),
              NativeNumberRem => attach_stack_if_empty(builtins::rem_numbers(*x, *y), call_stack),
              NativeLessThan => Ok(Calcit::Bool(x < y)),
              NativeGreaterThan => Ok(Calcit::Bool(x > y)),
              _ => unreachable!(),
            };
          }
          return builtins::handle_proc(proc, &[a0, a1], call_stack);
        }
        (Foldl | NativeListFoldl, 3) => {
          let coll = self.eval_expr_in_frame(&args[0], frame_base, current_ns, call_stack)?;
          let init = self.eval_expr_in_frame(&args[1], frame_base, current_ns, call_stack)?;
          let f = self.eval_expr_in_frame(&args[2], frame_base, current_ns, call_stack)?;
          if matches!(f, Calcit::Fn { .. } | Calcit::Proc(_)) {
            match &coll {
              Calcit::List(xs) => {
                let mut acc = init;
                for x in xs.iter() {
                  let step = [acc, x.clone()];
                  acc = self.invoke_value(&f, &step, call_stack)?;
                }
                return Ok(acc);
              }
              Calcit::Set(xs) => {
                let mut acc = init;
                for x in xs {
                  let step = [acc, x.clone()];
                  acc = self.invoke_value(&f, &step, call_stack)?;
                }
                return Ok(acc);
              }
              Calcit::Map(xs) => {
                let mut acc = init;
                for (k, v) in xs {
                  let step = [acc, Calcit::from(vec![k.clone(), v.clone()])];
                  acc = self.invoke_value(&f, &step, call_stack)?;
                }
                return Ok(acc);
              }
              _ => {}
            }
          }
          return builtins::handle_proc(proc, &[coll, init, f], call_stack);
        }
        (NativeMapFoldKv, 3) => {
          let coll = self.eval_expr_in_frame(&args[0], frame_base, current_ns, call_stack)?;
          let init = self.eval_expr_in_frame(&args[1], frame_base, current_ns, call_stack)?;
          let f = self.eval_expr_in_frame(&args[2], frame_base, current_ns, call_stack)?;
          if let Calcit::Map(entries) = &coll
            && matches!(f, Calcit::Fn { .. } | Calcit::Proc(_))
          {
            let mut acc = init;
            for (k, v) in entries {
              let step = [acc, k.clone(), v.clone()];
              acc = self.invoke_value(&f, &step, call_stack)?;
            }
            return Ok(acc);
          }
          return builtins::handle_proc(proc, &[coll, init, f], call_stack);
        }
        _ => {}
      }
    }

    match args.len() {
      0 => builtins::handle_proc(proc, &[], call_stack),
      1 => {
        let a0 = [self.eval_expr_in_frame(&args[0], frame_base, current_ns, call_stack)?];
        builtins::handle_proc(proc, &a0, call_stack)
      }
      2 => {
        let a01 = [
          self.eval_expr_in_frame(&args[0], frame_base, current_ns, call_stack)?,
          self.eval_expr_in_frame(&args[1], frame_base, current_ns, call_stack)?,
        ];
        builtins::handle_proc(proc, &a01, call_stack)
      }
      3 => {
        let a012 = [
          self.eval_expr_in_frame(&args[0], frame_base, current_ns, call_stack)?,
          self.eval_expr_in_frame(&args[1], frame_base, current_ns, call_stack)?,
          self.eval_expr_in_frame(&args[2], frame_base, current_ns, call_stack)?,
        ];
        builtins::handle_proc(proc, &a012, call_stack)
      }
      4 => {
        let a0123 = [
          self.eval_expr_in_frame(&args[0], frame_base, current_ns, call_stack)?,
          self.eval_expr_in_frame(&args[1], frame_base, current_ns, call_stack)?,
          self.eval_expr_in_frame(&args[2], frame_base, current_ns, call_stack)?,
          self.eval_expr_in_frame(&args[3], frame_base, current_ns, call_stack)?,
        ];
        builtins::handle_proc(proc, &a0123, call_stack)
      }
      n => {
        let mut arg_vals = Vec::with_capacity(n);
        for arg in args {
          arg_vals.push(self.eval_expr_in_frame(arg, frame_base, current_ns, call_stack)?);
        }
        builtins::handle_proc(proc, &arg_vals, call_stack)
      }
    }
  }

  #[allow(clippy::too_many_arguments)]
  fn eval_call_method_in_frame(
    &mut self,
    receiver: &TypedExpr,
    method: &Arc<str>,
    args: &[TypedExpr],
    warn_dynamic: bool,
    frame_base: usize,
    current_ns: &Arc<str>,
    call_stack: &CallStackList,
  ) -> Result<Calcit, CalcitErr> {
    let trace_dyn = warn_dynamic && builtins::meta::trace_dyn_method_enabled();
    let method_name = method.as_ref();

    if !trace_dyn
      && args.len() == 1
      && method_name == "unwrap-or"
      && let Some(res) =
        self.try_eval_fused_lookup_unwrap_or(receiver, &args[0], Some((method, warn_dynamic)), frame_base, current_ns, call_stack)
    {
      return res;
    }

    let recv_val = self.eval_operand_in_frame(receiver, frame_base, current_ns, call_stack)?;

    match args.len() {
      0 => {
        if !trace_dyn && let Some(res) = try_fast_method_0(&recv_val, method_name, call_stack) {
          return res;
        }
        let method_args = [recv_val];
        self.dispatch_fallback_method(current_ns, method, &method_args, warn_dynamic, true, call_stack)
      }
      1 => {
        let arg0 = self.eval_operand_in_frame(&args[0], frame_base, current_ns, call_stack)?;
        if !trace_dyn {
          match (&recv_val, method_name, &arg0) {
            (Calcit::Number(a), "rem", Calcit::Number(b)) => {
              return attach_stack_if_empty(builtins::rem_numbers(*a, *b), call_stack);
            }
            (Calcit::Map(m), "get", k) => {
              return builtins::option_value::from_lookup(m.get(k).cloned());
            }
            (Calcit::Map(m), "contains?" | "contains-key?", k) => {
              return Ok(Calcit::Bool(m.contains_key(k)));
            }
            (Calcit::Map(m), "dissoc", k) => {
              let mut next = m.clone();
              next.remove_mut(k);
              return Ok(Calcit::Map(next));
            }
            (Calcit::Set(s), "includes?", v) => {
              return Ok(Calcit::Bool(s.contains(v)));
            }
            (Calcit::Set(s), "include", v) => {
              let mut next = s.clone();
              next.insert_mut(v.clone());
              return Ok(Calcit::Set(next));
            }
            (Calcit::Set(s), "exclude", v) => {
              let mut next = s.clone();
              next.remove_mut(v);
              return Ok(Calcit::Set(next));
            }
            (Calcit::List(xs), "append", v) => {
              return Ok(Calcit::List(Arc::new(xs.push_right(v.clone()))));
            }
            (Calcit::List(xs), "prepend", v) => {
              return Ok(Calcit::List(Arc::new(xs.push_left(v.clone()))));
            }
            (Calcit::List(xs), "get" | "nth", Calcit::Number(n)) if !n.is_finite() || n.fract() == 0.0 => {
              if n.is_finite() && *n >= 0.0 && (*n as usize) < xs.len() {
                return builtins::option_value::some(xs[*n as usize].clone());
              } else {
                return builtins::option_value::none();
              }
            }
            (Calcit::List(xs), "each", f) if matches!(f, Calcit::Fn { .. } | Calcit::Proc(_)) => {
              let xs_cloned = Arc::clone(xs);
              let f_cloned = f.clone();
              let frame_args = [recv_val, arg0];
              return with_frame(
                call_stack,
                FrameStr::Arc(current_ns),
                FrameStr::Arc(method),
                StackKind::Method,
                FrameCode::Nil,
                FrameArgs::Slice(&frame_args),
                |next_stack| {
                  for item in xs_cloned.iter() {
                    self.invoke_value(&f_cloned, std::slice::from_ref(item), next_stack)?;
                  }
                  Ok(Calcit::Unit)
                },
              );
            }
            (Calcit::Set(xs), "each", f) if matches!(f, Calcit::Fn { .. } | Calcit::Proc(_)) => {
              let xs_cloned = xs.clone();
              let f_cloned = f.clone();
              let frame_args = [recv_val, arg0];
              return with_frame(
                call_stack,
                FrameStr::Arc(current_ns),
                FrameStr::Arc(method),
                StackKind::Method,
                FrameCode::Nil,
                FrameArgs::Slice(&frame_args),
                |next_stack| {
                  for item in xs_cloned.iter() {
                    self.invoke_value(&f_cloned, std::slice::from_ref(item), next_stack)?;
                  }
                  Ok(Calcit::Unit)
                },
              );
            }
            (Calcit::List(xs), "map", f) if matches!(f, Calcit::Fn { .. } | Calcit::Proc(_)) => {
              let xs_cloned = Arc::clone(xs);
              let f_cloned = f.clone();
              let frame_args = [recv_val, arg0];
              return with_frame(
                call_stack,
                FrameStr::Arc(current_ns),
                FrameStr::Arc(method),
                StackKind::Method,
                FrameCode::Nil,
                FrameArgs::Slice(&frame_args),
                |next_stack| {
                  let mut out = Vec::with_capacity(xs_cloned.len());
                  for item in xs_cloned.iter() {
                    out.push(self.invoke_value(&f_cloned, std::slice::from_ref(item), next_stack)?);
                  }
                  Ok(Calcit::from(out))
                },
              );
            }
            (Calcit::List(xs), "filter", f) if matches!(f, Calcit::Fn { .. } | Calcit::Proc(_)) => {
              let xs_cloned = Arc::clone(xs);
              let f_cloned = f.clone();
              let frame_args = [recv_val, arg0];
              return with_frame(
                call_stack,
                FrameStr::Arc(current_ns),
                FrameStr::Arc(method),
                StackKind::Method,
                FrameCode::Nil,
                FrameArgs::Slice(&frame_args),
                |next_stack| {
                  let mut out = Vec::new();
                  for item in xs_cloned.iter() {
                    match self.invoke_value(&f_cloned, std::slice::from_ref(item), next_stack)? {
                      Calcit::Bool(true) => out.push(item.clone()),
                      Calcit::Bool(false) => {}
                      other => {
                        return Err(CalcitErr::use_msg_stack_location_with_code(
                          CalcitErrKind::Type,
                          format!(
                            "if condition expects a Bool, got {} ({}); use `non-nil?`, `empty?`, `blank?`, or explicit comparison",
                            builtins::meta::type_of(std::slice::from_ref(&other))?.lisp_str(),
                            other
                          ),
                          "E_NON_BOOL_CONDITION",
                          next_stack,
                          None,
                        ));
                      }
                    }
                  }
                  Ok(Calcit::from(out))
                },
              );
            }
            (Calcit::Enum(enum_val), "unwrap-or", _) if is_standard_core_option(enum_val, "unwrap-or") => match enum_val.tag.as_ref() {
              Calcit::Tag(t) if t.ref_str() == "some" && enum_val.extra.len() == 1 => {
                return Ok(enum_val.extra[0].clone());
              }
              Calcit::Tag(t) if t.ref_str() == "none" && enum_val.extra.is_empty() => {
                return Ok(arg0);
              }
              _ => {}
            },
            _ => {}
          }
        }
        let method_args = [recv_val, arg0];
        self.dispatch_fallback_method(current_ns, method, &method_args, warn_dynamic, false, call_stack)
      }
      2 => {
        let arg0 = self.eval_operand_in_frame(&args[0], frame_base, current_ns, call_stack)?;
        let arg1 = self.eval_operand_in_frame(&args[1], frame_base, current_ns, call_stack)?;
        if !trace_dyn {
          match (&recv_val, method_name) {
            (Calcit::Map(m), "assoc") => {
              let mut next = m.clone();
              next.insert_mut(arg0, arg1);
              return Ok(Calcit::Map(next));
            }
            (Calcit::List(xs), "assoc") => {
              if let Calcit::Number(n) = &arg0
                && n.is_finite()
                && n.fract() == 0.0
                && *n >= 0.0
                && *n < xs.len() as f64
              {
                return Ok(Calcit::List(Arc::new(xs.assoc(*n as usize, arg1)?)));
              }
            }
            (Calcit::Map(m), "get-or") => {
              return Ok(m.get(&arg0).cloned().unwrap_or(arg1));
            }
            (Calcit::List(xs), "get-or") => {
              if let Calcit::Number(n) = &arg0 {
                if n.is_finite() && *n >= 0.0 && *n < xs.len() as f64 {
                  if n.fract() == 0.0 {
                    return Ok(xs[*n as usize].clone());
                  }
                  // Fractional in-range index falls through to match `list:get-or` -> `&list:nth` error.
                } else {
                  return Ok(arg1);
                }
              }
            }
            (Calcit::Buffer(buf), "get-or") => {
              if let Calcit::Number(n) = &arg0 {
                if n.is_finite() && n.fract() == 0.0 && *n >= 0.0 && *n < buf.len() as f64 {
                  return Ok(Calcit::Number(f64::from(buf[*n as usize])));
                } else {
                  return Ok(arg1);
                }
              }
            }
            (Calcit::List(xs), "fold" | "foldl") if matches!(arg1, Calcit::Fn { .. } | Calcit::Proc(_)) => {
              let xs_cloned = Arc::clone(xs);
              let f_cloned = arg1.clone();
              let init_cloned = arg0.clone();
              let frame_args = [recv_val, arg0, arg1];
              return with_frame(
                call_stack,
                FrameStr::Arc(current_ns),
                FrameStr::Arc(method),
                StackKind::Method,
                FrameCode::Nil,
                FrameArgs::Slice(&frame_args),
                |next_stack| {
                  let mut acc = init_cloned;
                  for item in xs_cloned.iter() {
                    let step = [acc, item.clone()];
                    acc = self.invoke_value(&f_cloned, &step, next_stack)?;
                  }
                  Ok(acc)
                },
              );
            }
            (Calcit::Set(xs), "foldl") if matches!(arg1, Calcit::Fn { .. } | Calcit::Proc(_)) => {
              let xs_cloned = xs.clone();
              let f_cloned = arg1.clone();
              let init_cloned = arg0.clone();
              let frame_args = [recv_val, arg0, arg1];
              return with_frame(
                call_stack,
                FrameStr::Arc(current_ns),
                FrameStr::Arc(method),
                StackKind::Method,
                FrameCode::Nil,
                FrameArgs::Slice(&frame_args),
                |next_stack| {
                  let mut acc = init_cloned;
                  for item in xs_cloned.iter() {
                    let step = [acc, item.clone()];
                    acc = self.invoke_value(&f_cloned, &step, next_stack)?;
                  }
                  Ok(acc)
                },
              );
            }
            (Calcit::Map(m), "foldl") if matches!(arg1, Calcit::Fn { .. } | Calcit::Proc(_)) => {
              let m_cloned = m.clone();
              let f_cloned = arg1.clone();
              let init_cloned = arg0.clone();
              let frame_args = [recv_val, arg0, arg1];
              return with_frame(
                call_stack,
                FrameStr::Arc(current_ns),
                FrameStr::Arc(method),
                StackKind::Method,
                FrameCode::Nil,
                FrameArgs::Slice(&frame_args),
                |next_stack| {
                  let mut acc = init_cloned;
                  for (k, v) in m_cloned.iter() {
                    let entry = Calcit::from(vec![k.clone(), v.clone()]);
                    let step = [acc, entry];
                    acc = self.invoke_value(&f_cloned, &step, next_stack)?;
                  }
                  Ok(acc)
                },
              );
            }
            (Calcit::Enum(enum_val), "foldl")
              if is_standard_core_option(enum_val, "foldl") && matches!(arg1, Calcit::Fn { .. } | Calcit::Proc(_)) =>
            {
              match enum_val.tag.as_ref() {
                Calcit::Tag(t) if t.ref_str() == "some" && enum_val.extra.len() == 1 => {
                  let payload = enum_val.extra[0].clone();
                  let f_cloned = arg1.clone();
                  let init_cloned = arg0.clone();
                  let frame_args = [recv_val, arg0, arg1];
                  return with_frame(
                    call_stack,
                    FrameStr::Arc(current_ns),
                    FrameStr::Arc(method),
                    StackKind::Method,
                    FrameCode::Nil,
                    FrameArgs::Slice(&frame_args),
                    |next_stack| self.invoke_value(&f_cloned, &[init_cloned, payload], next_stack),
                  );
                }
                Calcit::Tag(t) if t.ref_str() == "none" && enum_val.extra.is_empty() => {
                  return Ok(arg0);
                }
                _ => {}
              }
            }
            _ => {}
          }
        }
        let method_args = [recv_val, arg0, arg1];
        self.dispatch_fallback_method(current_ns, method, &method_args, warn_dynamic, false, call_stack)
      }
      n => {
        let mut method_args = Vec::with_capacity(n + 1);
        method_args.push(recv_val);
        for arg in args {
          method_args.push(self.eval_expr_in_frame(arg, frame_base, current_ns, call_stack)?);
        }
        self.dispatch_fallback_method(current_ns, method, &method_args, warn_dynamic, false, call_stack)
      }
    }
  }

  #[allow(clippy::too_many_arguments)]
  fn try_eval_fused_lookup_unwrap_or(
    &mut self,
    inner: &TypedExpr,
    fallback_expr: &TypedExpr,
    outer_method: Option<(&Arc<str>, bool)>,
    frame_base: usize,
    current_ns: &Arc<str>,
    call_stack: &CallStackList,
  ) -> Option<Result<Calcit, CalcitErr>> {
    let lookup = extract_fused_lookup(inner)?;
    let (coll_expr, key_expr) = lookup.parts();
    let coll_val = match self.eval_operand_in_frame(coll_expr, frame_base, current_ns, call_stack) {
      Ok(v) => v,
      Err(err) => return Some(Err(err)),
    };
    let key_val = match self.eval_operand_in_frame(key_expr, frame_base, current_ns, call_stack) {
      Ok(v) => v,
      Err(err) => return Some(Err(err)),
    };

    match (lookup, &coll_val, &key_val) {
      (FusedLookupKind::Any { .. } | FusedLookupKind::MapGet { .. }, Calcit::Map(m), k) => {
        if let Some(found) = m.get(k).cloned() {
          // Strict call-by-value: evaluate non-literal fallback eagerly for side effects / errors.
          if !matches!(fallback_expr.kind, TypedExprKind::Literal(_))
            && let Err(err) = self.eval_operand_in_frame(fallback_expr, frame_base, current_ns, call_stack)
          {
            return Some(Err(err));
          }
          return Some(Ok(found));
        }
        return Some(self.eval_operand_in_frame(fallback_expr, frame_base, current_ns, call_stack));
      }
      (FusedLookupKind::Any { .. } | FusedLookupKind::ListNth { .. }, Calcit::List(xs), Calcit::Number(n)) => {
        if n.is_finite() && *n >= 0.0 && *n < xs.len() as f64 {
          if n.fract() == 0.0 {
            let found = xs[*n as usize].clone();
            if !matches!(fallback_expr.kind, TypedExprKind::Literal(_))
              && let Err(err) = self.eval_operand_in_frame(fallback_expr, frame_base, current_ns, call_stack)
            {
              return Some(Err(err));
            }
            return Some(Ok(found));
          }
          // Fractional in-range index falls through below using already-evaluated `coll_val` and `key_val`.
        } else {
          return Some(self.eval_operand_in_frame(fallback_expr, frame_base, current_ns, call_stack));
        }
      }
      (FusedLookupKind::Any { .. } | FusedLookupKind::BufferGet { .. }, Calcit::Buffer(buf), Calcit::Number(n)) => {
        if n.is_finite() && n.fract() == 0.0 && *n >= 0.0 && *n < buf.len() as f64 {
          let found = Calcit::Number(f64::from(buf[*n as usize]));
          if !matches!(fallback_expr.kind, TypedExprKind::Literal(_))
            && let Err(err) = self.eval_operand_in_frame(fallback_expr, frame_base, current_ns, call_stack)
          {
            return Some(Err(err));
          }
          return Some(Ok(found));
        }
        return Some(self.eval_operand_in_frame(fallback_expr, frame_base, current_ns, call_stack));
      }
      _ => {}
    }

    // Complete the inner lookup without re-evaluating `coll_expr` or `key_expr`.
    let inner_res = match &inner.kind {
      TypedExprKind::TraitCall {
        trait_def: Some(td),
        method,
        ..
      } => {
        let call_args = [Calcit::Trait(td.clone()), Calcit::Tag(method.clone()), coll_val, key_val];
        builtins::meta::trait_call(&call_args, call_stack)
      }
      TypedExprKind::CallMethod { receiver, method, .. } => {
        let method_args = [coll_val, key_val];
        self.dispatch_fallback_method(current_ns, method, &method_args, receiver.ty.contains_dynamic(), false, call_stack)
      }
      TypedExprKind::CallProc { proc, .. } => builtins::handle_proc(*proc, &[coll_val, key_val], call_stack),
      TypedExprKind::CallDirect { callee_ns, callee_def, .. } => {
        self.invoke_direct_non_fn(callee_ns, callee_def, &[coll_val, key_val], call_stack)
      }
      _ => unreachable!("extract_fused_lookup only matches TraitCall/CallMethod/CallProc/CallDirect"),
    };
    let opt_val = match inner_res {
      Ok(v) => v,
      Err(err) => return Some(Err(err)),
    };
    let fallback_val = match self.eval_operand_in_frame(fallback_expr, frame_base, current_ns, call_stack) {
      Ok(v) => v,
      Err(err) => return Some(Err(err)),
    };
    if let Calcit::Enum(enum_val) = &opt_val
      && is_standard_core_option(enum_val, "unwrap-or")
    {
      match enum_val.tag.as_ref() {
        Calcit::Tag(t) if t.ref_str() == "some" && enum_val.extra.len() == 1 => {
          return Some(Ok(enum_val.extra[0].clone()));
        }
        Calcit::Tag(t) if t.ref_str() == "none" && enum_val.extra.is_empty() => {
          return Some(Ok(fallback_val));
        }
        _ => {}
      }
    }
    let final_res = match outer_method {
      Some((method, warn_dynamic)) => {
        let method_args = [opt_val, fallback_val];
        self.dispatch_fallback_method(current_ns, method, &method_args, warn_dynamic, false, call_stack)
      }
      None => self.invoke_direct_non_fn(
        &Arc::from(CORE_NS),
        &Arc::from("option:unwrap-or"),
        &[opt_val, fallback_val],
        call_stack,
      ),
    };
    Some(final_res)
  }

  fn dispatch_fallback_method(
    &self,
    current_ns: &Arc<str>,
    method: &Arc<str>,
    method_args: &[Calcit],
    warn_dynamic: bool,
    allow_tag_accessor: bool,
    call_stack: &CallStackList,
  ) -> Result<Calcit, CalcitErr> {
    let invoke_res = with_frame(
      call_stack,
      FrameStr::Arc(current_ns),
      FrameStr::Arc(method),
      StackKind::Method,
      FrameCode::Nil,
      FrameArgs::Slice(method_args),
      |next_stack| builtins::meta::invoke_method_with_warning(method.as_ref(), method_args, next_stack, warn_dynamic),
    );
    match invoke_res {
      Ok(v) => Ok(v),
      Err(err)
        if allow_tag_accessor
          && matches!(method_args[0], Calcit::Map(_) | Calcit::Struct(_))
          && err.kind == CalcitErrKind::Type
          && err.msg.starts_with("unknown method ") =>
      {
        eval_tag_accessor(&EdnTag::new(method.as_ref()), method_args, call_stack)
      }
      Err(err) => Err(err),
    }
  }

  fn eval_struct_construct_in_frame<F>(
    &mut self,
    struct_def: Option<&Arc<CalcitStructDef>>,
    fields: &[(EdnTag, TypedExpr)],
    loc: F,
    frame_base: usize,
    current_ns: &Arc<str>,
    call_stack: &CallStackList,
  ) -> Result<Calcit, CalcitErr>
  where
    F: Fn() -> Option<crate::calcit::NodeLocation>,
  {
    if let Some(def) = struct_def {
      let resolved_def = self.resolve_struct_def_cached(def, call_stack);
      let field_count = resolved_def.fields.len();

      // Stack-allocated fast paths for structs with <= 16 fields (0 intermediate Vecs, 0 EdnTag clones),
      // using an O(1) positional field hint before falling back to `resolved_def.index_of`.
      if field_count <= 8 && fields.len() == field_count {
        let mut slots: [Calcit; 8] = std::array::from_fn(|_| Calcit::Nil);
        let mut seen_mask: u8 = 0;
        for (i, (tag, field_expr)) in fields.iter().enumerate() {
          let val = self.eval_operand_in_frame(field_expr, frame_base, current_ns, call_stack)?;
          let pos = if resolved_def.fields.get(i) == Some(tag) {
            Some(i)
          } else {
            resolved_def.index_of(tag.ref_str())
          };
          if let Some(pos) = pos {
            slots[pos] = val;
            seen_mask |= 1u8 << pos;
          }
        }
        let expected_mask = if field_count == 8 { u8::MAX } else { (1u8 << field_count) - 1 };
        if seen_mask == expected_mask {
          let mut take = |i: usize| std::mem::replace(&mut slots[i], Calcit::Nil);
          let values: Arc<[Calcit]> = match field_count {
            0 => empty_struct_values(),
            1 => Arc::from([take(0)]),
            2 => Arc::from([take(0), take(1)]),
            3 => Arc::from([take(0), take(1), take(2)]),
            4 => Arc::from([take(0), take(1), take(2), take(3)]),
            5 => Arc::from([take(0), take(1), take(2), take(3), take(4)]),
            6 => Arc::from([take(0), take(1), take(2), take(3), take(4), take(5)]),
            7 => Arc::from([take(0), take(1), take(2), take(3), take(4), take(5), take(6)]),
            8 => Arc::from([take(0), take(1), take(2), take(3), take(4), take(5), take(6), take(7)]),
            _ => unreachable!(),
          };
          return Ok(Calcit::Struct(CalcitStructValue {
            struct_ref: resolved_def,
            values,
          }));
        }
        for (idx, declared_field) in resolved_def.fields.iter().enumerate() {
          if (seen_mask & (1u8 << idx)) == 0 {
            return Err(native_typed_ir_err_at(
              CalcitErrKind::Type,
              format!("struct `{}` construction missing field `:{declared_field}`", resolved_def.name),
              call_stack,
              loc(),
            ));
          }
        }
      } else if field_count <= 16 && fields.len() == field_count {
        let mut slots: [Calcit; 16] = std::array::from_fn(|_| Calcit::Nil);
        let mut seen_mask: u16 = 0;
        for (i, (tag, field_expr)) in fields.iter().enumerate() {
          let val = self.eval_operand_in_frame(field_expr, frame_base, current_ns, call_stack)?;
          let pos = if resolved_def.fields.get(i) == Some(tag) {
            Some(i)
          } else {
            resolved_def.index_of(tag.ref_str())
          };
          if let Some(pos) = pos {
            slots[pos] = val;
            seen_mask |= 1u16 << pos;
          }
        }
        let expected_mask = if field_count == 16 { u16::MAX } else { (1u16 << field_count) - 1 };
        if seen_mask == expected_mask {
          let mut take = |i: usize| std::mem::replace(&mut slots[i], Calcit::Nil);
          let values: Arc<[Calcit]> = match field_count {
            9 => Arc::from([take(0), take(1), take(2), take(3), take(4), take(5), take(6), take(7), take(8)]),
            10 => Arc::from([
              take(0),
              take(1),
              take(2),
              take(3),
              take(4),
              take(5),
              take(6),
              take(7),
              take(8),
              take(9),
            ]),
            11 => Arc::from([
              take(0),
              take(1),
              take(2),
              take(3),
              take(4),
              take(5),
              take(6),
              take(7),
              take(8),
              take(9),
              take(10),
            ]),
            12 => Arc::from([
              take(0),
              take(1),
              take(2),
              take(3),
              take(4),
              take(5),
              take(6),
              take(7),
              take(8),
              take(9),
              take(10),
              take(11),
            ]),
            13 => Arc::from([
              take(0),
              take(1),
              take(2),
              take(3),
              take(4),
              take(5),
              take(6),
              take(7),
              take(8),
              take(9),
              take(10),
              take(11),
              take(12),
            ]),
            14 => Arc::from([
              take(0),
              take(1),
              take(2),
              take(3),
              take(4),
              take(5),
              take(6),
              take(7),
              take(8),
              take(9),
              take(10),
              take(11),
              take(12),
              take(13),
            ]),
            15 => Arc::from([
              take(0),
              take(1),
              take(2),
              take(3),
              take(4),
              take(5),
              take(6),
              take(7),
              take(8),
              take(9),
              take(10),
              take(11),
              take(12),
              take(13),
              take(14),
            ]),
            16 => Arc::from([
              take(0),
              take(1),
              take(2),
              take(3),
              take(4),
              take(5),
              take(6),
              take(7),
              take(8),
              take(9),
              take(10),
              take(11),
              take(12),
              take(13),
              take(14),
              take(15),
            ]),
            _ => unreachable!(),
          };
          return Ok(Calcit::Struct(CalcitStructValue {
            struct_ref: resolved_def,
            values,
          }));
        }
        for (idx, declared_field) in resolved_def.fields.iter().enumerate() {
          if (seen_mask & (1u16 << idx)) == 0 {
            return Err(native_typed_ir_err_at(
              CalcitErrKind::Type,
              format!("struct `{}` construction missing field `:{declared_field}`", resolved_def.name),
              call_stack,
              loc(),
            ));
          }
        }
      }

      let mut evaluated_fields: Vec<(&EdnTag, Calcit)> = Vec::with_capacity(fields.len());
      for (tag, field_expr) in fields {
        let val = self.eval_expr_in_frame(field_expr, frame_base, current_ns, call_stack)?;
        evaluated_fields.push((tag, val));
      }
      let mut ordered = Vec::with_capacity(field_count);
      for declared_field in resolved_def.fields.iter() {
        if let Some((_, val)) = evaluated_fields.iter().find(|(tag, _)| *tag == declared_field) {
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
      Ok(Calcit::Struct(CalcitStructValue::from_values(resolved_def, ordered)))
    } else {
      let mut evaluated_fields: Vec<(EdnTag, Calcit)> = Vec::with_capacity(fields.len());
      for (tag, field_expr) in fields {
        let val = self.eval_expr_in_frame(field_expr, frame_base, current_ns, call_stack)?;
        evaluated_fields.push((tag.clone(), val));
      }
      // Sort anonymous struct fields alphabetically to match `builtins::structs::call_loose_struct`.
      evaluated_fields.sort_by(|a, b| a.0.ref_str().cmp(b.0.ref_str()));
      let (tags, vals): (Vec<EdnTag>, Vec<Calcit>) = evaluated_fields.into_iter().unzip();
      Ok(Calcit::Struct(CalcitStructValue::from_anonymous_pairs(tags, vals)))
    }
  }

  #[inline]
  fn resolve_struct_def_cached(&mut self, def: &Arc<CalcitStructDef>, call_stack: &CallStackList) -> Arc<CalcitStructDef> {
    let key = Arc::as_ptr(def) as usize;
    if let Some(cached) = self.resolved_struct_defs.get(&key) {
      return Arc::clone(cached);
    }
    let resolved = resolve_runtime_struct_def(def, call_stack);
    self.resolved_struct_defs.insert(key, Arc::clone(&resolved));
    resolved
  }

  #[inline]
  fn resolve_enum_def_cached(&mut self, def: &Arc<CalcitEnumDef>, call_stack: &CallStackList) -> Arc<CalcitEnumDef> {
    let key = Arc::as_ptr(def) as usize;
    if let Some(cached) = self.resolved_enum_defs.get(&key) {
      return Arc::clone(cached);
    }
    let resolved = resolve_runtime_enum_def(def, call_stack);
    self.resolved_enum_defs.insert(key, Arc::clone(&resolved));
    resolved
  }

  #[inline]
  fn cached_variant_tag(&mut self, variant: &EdnTag) -> Arc<Calcit> {
    if let Some(tag) = self.variant_tags.get(variant) {
      return Arc::clone(tag);
    }
    let arc = Arc::new(Calcit::Tag(variant.clone()));
    self.variant_tags.insert(variant.clone(), Arc::clone(&arc));
    arc
  }

  fn eval_body_sequence_in_frame(
    &mut self,
    body: &[TypedExpr],
    frame_base: usize,
    current_ns: &Arc<str>,
    call_stack: &CallStackList,
  ) -> Result<EvalOutcome, CalcitErr> {
    let mut last = Calcit::Unit;
    let len = body.len();
    for (idx, item) in body.iter().enumerate() {
      let is_last = idx + 1 == len;
      match self.eval_expr_step_in_frame(item, frame_base, current_ns, call_stack)? {
        EvalOutcome::Value(v) => last = v,
        EvalOutcome::Recur => {
          if !is_last {
            self.recur_buf.clear();
            return Err(native_typed_ir_err_at(
              CalcitErrKind::Unexpected,
              "non-tail `recur` inside block in Typed Core IR evaluator",
              call_stack,
              item.location.as_deref().cloned(),
            ));
          }
          return Ok(EvalOutcome::Recur);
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
        TypedDefKind::Const(expr) => self.eval_expr_in_frame(expr, self.scope_stack.len(), ns, call_stack)?,
        TypedDefKind::GlobalRef { init, .. } => {
          // Prefer the live runtime Ref when already registered so `defref` identity matches
          // any `calcit.core` helpers that inspect the same global ref. If evaluating the
          // runtime cell fails with a non-Var error, propagate it without re-running `init`.
          match runner::evaluate_symbol_from_program(def_name.as_ref(), ns.as_ref(), def_id, call_stack) {
            Ok(existing @ Calcit::Ref(..)) => existing,
            Ok(other) => other,
            Err(err) if err.kind == CalcitErrKind::Var => {
              let init_val = self.eval_expr_in_frame(init, self.scope_stack.len(), ns, call_stack)?;
              builtins::quick_build_atom(init_val)
            }
            Err(err) => return Err(err),
          }
        }
        TypedDefKind::StructDef(s) => Calcit::StructDef(self.resolve_struct_def_cached(s, call_stack)),
        TypedDefKind::EnumDef(e) => Calcit::EnumDef(self.resolve_enum_def_cached(e, call_stack)),
        TypedDefKind::TraitDef(t) => Calcit::Trait(t.clone()),
        TypedDefKind::ImplDef(impl_def) => {
          match runner::evaluate_symbol_from_program(def_name.as_ref(), ns.as_ref(), def_id, call_stack) {
            Ok(existing) => existing,
            Err(err) if err.kind == CalcitErrKind::Var => {
              let mut pairs: Vec<(EdnTag, Calcit)> = Vec::with_capacity(impl_def.methods.len());
              let empty_base = self.scope_stack.len();
              for (method_tag, method_expr) in &impl_def.methods {
                let method_val = self.eval_expr_in_frame(method_expr, empty_base, ns, call_stack)?;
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
      let reg = Calcit::Registered(def_name.clone());
      self.globals.insert(key, reg.clone());
      return Ok(reg);
    }
    let ext = runner::evaluate_symbol_from_program(def_name.as_ref(), ns.as_ref(), def_id, call_stack)?;
    if !matches!(ext, Calcit::Ref(..)) {
      self.globals.insert(key, ext.clone());
    }
    Ok(ext)
  }

  #[inline]
  fn lookup_direct_fn(&mut self, callee_ns: &Arc<str>, callee_def: &Arc<str>) -> Option<IndexedTypedFn<'a>> {
    let ptr_key = (callee_ns.as_ptr() as usize, callee_def.as_ptr() as usize);
    if let Some((cached_key, indexed)) = self.last_direct_fn
      && cached_key == ptr_key
    {
      return Some(indexed);
    }
    if let Some(&indexed) = self.fn_table.get(callee_ns.as_ref()).and_then(|m| m.get(callee_def.as_ref())) {
      self.last_direct_fn = Some((ptr_key, indexed));
      return Some(indexed);
    }
    None
  }

  /// Low-overhead direct fixed-arity call path used when stack trace capture is disabled (`!using_stack()`).
  /// Evaluates 0..=4 arguments on the Rust stack and moves them directly into `scope_stack` without
  /// `with_frame` or `Calcit::clone()`, while preserving `check_recursion_step` and frame truncation.
  #[inline]
  fn eval_direct_fixed_fn_no_stack(
    &mut self,
    indexed: IndexedTypedFn<'a>,
    args: &[TypedExpr],
    frame_base: usize,
    current_ns: &Arc<str>,
    call_stack: &CallStackList,
  ) -> Result<Calcit, CalcitErr> {
    let func = indexed.func;
    let arity = args.len();
    debug_assert_eq!(arity, func.params.len());
    debug_assert!(indexed.is_fixed_normal);

    match arity {
      0 => {
        runner::check_recursion_step(call_stack)?;
        let saved_len = self.scope_stack.len();
        let res = self.run_typed_fn_loop(indexed.ns, indexed.name, func, 0, saved_len, saved_len, saved_len, call_stack);
        self.scope_stack.truncate(saved_len);
        res
      }
      1 => {
        let a0 = self.eval_operand_in_frame(&args[0], frame_base, current_ns, call_stack)?;
        runner::check_recursion_step(call_stack)?;
        let saved_len = self.scope_stack.len();
        self.scope_stack.push(ScopePair {
          key: func.params[0].idx,
          value: a0,
        });
        let res = self.run_typed_fn_loop(indexed.ns, indexed.name, func, 0, saved_len, saved_len, saved_len + 1, call_stack);
        self.scope_stack.truncate(saved_len);
        res
      }
      2 => {
        let a0 = self.eval_operand_in_frame(&args[0], frame_base, current_ns, call_stack)?;
        let a1 = self.eval_operand_in_frame(&args[1], frame_base, current_ns, call_stack)?;
        runner::check_recursion_step(call_stack)?;
        let saved_len = self.scope_stack.len();
        self.scope_stack.reserve(2);
        self.scope_stack.push(ScopePair {
          key: func.params[0].idx,
          value: a0,
        });
        self.scope_stack.push(ScopePair {
          key: func.params[1].idx,
          value: a1,
        });
        let res = self.run_typed_fn_loop(indexed.ns, indexed.name, func, 0, saved_len, saved_len, saved_len + 2, call_stack);
        self.scope_stack.truncate(saved_len);
        res
      }
      3 => {
        let a0 = self.eval_operand_in_frame(&args[0], frame_base, current_ns, call_stack)?;
        let a1 = self.eval_operand_in_frame(&args[1], frame_base, current_ns, call_stack)?;
        let a2 = self.eval_operand_in_frame(&args[2], frame_base, current_ns, call_stack)?;
        runner::check_recursion_step(call_stack)?;
        let saved_len = self.scope_stack.len();
        self.scope_stack.reserve(3);
        self.scope_stack.push(ScopePair {
          key: func.params[0].idx,
          value: a0,
        });
        self.scope_stack.push(ScopePair {
          key: func.params[1].idx,
          value: a1,
        });
        self.scope_stack.push(ScopePair {
          key: func.params[2].idx,
          value: a2,
        });
        let res = self.run_typed_fn_loop(indexed.ns, indexed.name, func, 0, saved_len, saved_len, saved_len + 3, call_stack);
        self.scope_stack.truncate(saved_len);
        res
      }
      4 => {
        let a0 = self.eval_operand_in_frame(&args[0], frame_base, current_ns, call_stack)?;
        let a1 = self.eval_operand_in_frame(&args[1], frame_base, current_ns, call_stack)?;
        let a2 = self.eval_operand_in_frame(&args[2], frame_base, current_ns, call_stack)?;
        let a3 = self.eval_operand_in_frame(&args[3], frame_base, current_ns, call_stack)?;
        runner::check_recursion_step(call_stack)?;
        let saved_len = self.scope_stack.len();
        self.scope_stack.reserve(4);
        self.scope_stack.push(ScopePair {
          key: func.params[0].idx,
          value: a0,
        });
        self.scope_stack.push(ScopePair {
          key: func.params[1].idx,
          value: a1,
        });
        self.scope_stack.push(ScopePair {
          key: func.params[2].idx,
          value: a2,
        });
        self.scope_stack.push(ScopePair {
          key: func.params[3].idx,
          value: a3,
        });
        let res = self.run_typed_fn_loop(indexed.ns, indexed.name, func, 0, saved_len, saved_len, saved_len + 4, call_stack);
        self.scope_stack.truncate(saved_len);
        res
      }
      n => {
        let mut arg_vals = Vec::with_capacity(n);
        for arg in args {
          arg_vals.push(self.eval_operand_in_frame(arg, frame_base, current_ns, call_stack)?);
        }
        runner::check_recursion_step(call_stack)?;
        let saved_len = self.scope_stack.len();
        self.scope_stack.reserve(n);
        for (param, val) in func.params.iter().zip(arg_vals) {
          self.scope_stack.push(ScopePair {
            key: param.idx,
            value: val,
          });
        }
        let res = self.run_typed_fn_loop(indexed.ns, indexed.name, func, 0, saved_len, saved_len, saved_len + n, call_stack);
        self.scope_stack.truncate(saved_len);
        res
      }
    }
  }

  fn invoke_direct_non_fn(
    &mut self,
    callee_ns: &Arc<str>,
    callee_def: &Arc<str>,
    args: &[Calcit],
    call_stack: &CallStackList,
  ) -> Result<Calcit, CalcitErr> {
    if self
      .program
      .modules
      .get(callee_ns.as_ref())
      .is_some_and(|m| m.defs.contains_key(callee_def.as_ref()))
    {
      let target = self.resolve_global(callee_ns, callee_def, None, call_stack)?;
      return self.invoke_value(&target, args, call_stack);
    }

    if callee_ns.as_ref() == CORE_NS {
      match callee_def.as_ref() {
        ">=" | "&>=" => {
          if let [Calcit::Number(a), Calcit::Number(b)] = args {
            return Ok(Calcit::Bool(*a > *b || number_value_eq(*a, *b)));
          }
        }
        "<=" | "&<=" => {
          if let [Calcit::Number(a), Calcit::Number(b)] = args {
            return Ok(Calcit::Bool(*a < *b || number_value_eq(*a, *b)));
          }
        }
        "-" => {
          if let [Calcit::Number(a)] = args {
            return Ok(Calcit::Number(-*a));
          }
        }
        "ensure" => {
          if let [Calcit::Bool(ok), err] = args {
            return if *ok {
              builtins::core_enum_value("Result", "ok", vec![Calcit::Unit])
            } else {
              builtins::core_enum_value("Result", "err", vec![err.clone()])
            };
          }
        }
        "list:get-or" => {
          if let [Calcit::List(xs), Calcit::Number(n), fallback] = args {
            if n.is_finite() && *n >= 0.0 && *n < xs.len() as f64 {
              if n.fract() == 0.0 {
                return Ok(xs[*n as usize].clone());
              }
              // Fractional in-range index falls through to preserve `&list:nth` error.
            } else {
              return Ok(fallback.clone());
            }
          }
        }
        "buffer:get-or" => {
          if let [Calcit::Buffer(buf), Calcit::Number(n), fallback] = args {
            return if n.is_finite() && n.fract() == 0.0 && *n >= 0.0 && *n < buf.len() as f64 {
              Ok(Calcit::Number(f64::from(buf[*n as usize])))
            } else {
              Ok(fallback.clone())
            };
          }
        }
        "map:get-or" => {
          if let [Calcit::Map(m), k, fallback] = args {
            return Ok(m.get(k).cloned().unwrap_or_else(|| fallback.clone()));
          }
        }
        "option:foldl" => {
          if let [Calcit::Enum(enum_val), init, f] = args {
            match enum_val.tag.as_ref() {
              Calcit::Tag(t) if t.ref_str() == "some" && enum_val.extra.len() == 1 => {
                return self.invoke_value(f, &[init.clone(), enum_val.extra[0].clone()], call_stack);
              }
              Calcit::Tag(t) if t.ref_str() == "none" && enum_val.extra.is_empty() => {
                return Ok(init.clone());
              }
              _ => {}
            }
          }
        }
        "option:some?" => {
          if let [Calcit::Enum(enum_val)] = args {
            match enum_val.tag.as_ref() {
              Calcit::Tag(t) if t.ref_str() == "some" && enum_val.extra.len() == 1 => {
                return Ok(Calcit::Bool(true));
              }
              Calcit::Tag(t) if t.ref_str() == "none" && enum_val.extra.is_empty() => {
                return Ok(Calcit::Bool(false));
              }
              _ => {}
            }
          }
        }
        "option:none?" => {
          if let [Calcit::Enum(enum_val)] = args {
            match enum_val.tag.as_ref() {
              Calcit::Tag(t) if t.ref_str() == "some" && enum_val.extra.len() == 1 => {
                return Ok(Calcit::Bool(false));
              }
              Calcit::Tag(t) if t.ref_str() == "none" && enum_val.extra.is_empty() => {
                return Ok(Calcit::Bool(true));
              }
              _ => {}
            }
          }
        }
        "option:unwrap-or" => {
          if let [Calcit::Enum(enum_val), fallback] = args {
            match enum_val.tag.as_ref() {
              Calcit::Tag(t) if t.ref_str() == "some" && enum_val.extra.len() == 1 => {
                return Ok(enum_val.extra[0].clone());
              }
              Calcit::Tag(t) if t.ref_str() == "none" && enum_val.extra.is_empty() => {
                return Ok(fallback.clone());
              }
              _ => {}
            }
          }
        }
        "result:ok?" => {
          if let [Calcit::Enum(enum_val)] = args {
            match enum_val.tag.as_ref() {
              Calcit::Tag(t) if t.ref_str() == "ok" && enum_val.extra.len() == 1 => {
                return Ok(Calcit::Bool(true));
              }
              Calcit::Tag(t) if t.ref_str() == "err" && enum_val.extra.len() == 1 => {
                return Ok(Calcit::Bool(false));
              }
              _ => {}
            }
          }
        }
        "result:err?" => {
          if let [Calcit::Enum(enum_val)] = args {
            match enum_val.tag.as_ref() {
              Calcit::Tag(t) if t.ref_str() == "ok" && enum_val.extra.len() == 1 => {
                return Ok(Calcit::Bool(false));
              }
              Calcit::Tag(t) if t.ref_str() == "err" && enum_val.extra.len() == 1 => {
                return Ok(Calcit::Bool(true));
              }
              _ => {}
            }
          }
        }
        "result:unwrap-or" => {
          if let [Calcit::Enum(enum_val), fallback] = args {
            match enum_val.tag.as_ref() {
              Calcit::Tag(t) if t.ref_str() == "ok" && enum_val.extra.len() == 1 => {
                return Ok(enum_val.extra[0].clone());
              }
              Calcit::Tag(t) if t.ref_str() == "err" && enum_val.extra.len() == 1 => {
                return Ok(fallback.clone());
              }
              _ => {}
            }
          }
        }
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
    }

    let callee = self.resolve_global(callee_ns, callee_def, None, call_stack)?;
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
    with_frame(
      call_stack,
      FrameStr::Str(CORE_NS),
      FrameStr::Arc(method_name),
      StackKind::Method,
      FrameCode::Nil,
      FrameArgs::Slice(&method_args),
      |next_stack| builtins::meta::invoke_method(method_name.as_ref(), &method_args, next_stack),
    )
  }

  fn invoke_value(&mut self, callee: &Calcit, args: &[Calcit], call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
    match callee {
      Calcit::Fn { id, info } => {
        if let Some(closure) = self.closures.get(id).cloned() {
          self.eval_typed_fn_with_meta(
            &closure.ns,
            &closure.name,
            &closure.func,
            closure.trailing_option_count,
            closure.captured_scope.as_slice(),
            args,
            call_stack,
          )
        } else {
          runner::run_fn(args, info, call_stack)
        }
      }
      Calcit::Proc(proc) => builtins::handle_proc(*proc, args, call_stack),
      Calcit::Registered(alias) => builtins::call_registered_proc(alias, args.to_vec(), call_stack),
      Calcit::Tag(tag) => eval_tag_accessor(tag, args, call_stack),
      Calcit::StructDef(struct_def) => {
        let resolved = self.resolve_struct_def_cached(struct_def, call_stack);
        let mut call_args = Vec::with_capacity(args.len() + 1);
        call_args.push(Calcit::StructDef(resolved));
        call_args.extend_from_slice(args);
        builtins::structs::call_struct(&call_args)
      }
      Calcit::EnumDef(enum_def) => {
        let resolved = self.resolve_enum_def_cached(enum_def, call_stack);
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
    // `calcit.core` higher-order function, `runner::run_fn` can invoke it accurately.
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

    let trailing_option_count = count_trailing_option_params(func);
    self.closures.insert(
      id.clone(),
      Arc::new(TypedClosure {
        ns: ns.clone(),
        name: name.clone(),
        func: func.clone(),
        trailing_option_count,
        captured_scope: captured_scope.clone(),
        owner: Arc::downgrade(&info),
      }),
    );

    Calcit::Fn { id, info }
  }
}

#[inline(always)]
fn try_rem_safe_integers(base: f64, step: f64) -> Option<f64> {
  const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;
  if base.fract() == 0.0 && base.abs() <= MAX_SAFE_INTEGER && step.fract() == 0.0 && step.abs() <= MAX_SAFE_INTEGER {
    let b = step as i64;
    if b != 0 {
      return Some(((base as i64) % b) as f64);
    }
  }
  None
}

#[inline]
fn is_standard_core_option(enum_val: &CalcitEnumValue, method_name: &str) -> bool {
  let Some(sum_type) = enum_val.sum_type.as_deref() else {
    return false;
  };
  if sum_type.definition_ref().map(AsRef::as_ref) != Some("calcit.core/Option") {
    return false;
  }
  enum_val.impls().iter().filter(|imp| imp.get(method_name).is_some()).count() <= 1
}

#[derive(Clone, Copy)]
enum FusedLookupKind<'e> {
  Any { coll: &'e TypedExpr, key: &'e TypedExpr },
  ListNth { coll: &'e TypedExpr, key: &'e TypedExpr },
  MapGet { coll: &'e TypedExpr, key: &'e TypedExpr },
  BufferGet { coll: &'e TypedExpr, key: &'e TypedExpr },
}

impl<'e> FusedLookupKind<'e> {
  #[inline(always)]
  fn parts(self) -> (&'e TypedExpr, &'e TypedExpr) {
    match self {
      Self::Any { coll, key } | Self::ListNth { coll, key } | Self::MapGet { coll, key } | Self::BufferGet { coll, key } => (coll, key),
    }
  }
}

#[inline]
fn extract_fused_lookup(expr: &TypedExpr) -> Option<FusedLookupKind<'_>> {
  match &expr.kind {
    TypedExprKind::TraitCall {
      trait_def: Some(td),
      method,
      receiver,
      args,
      ..
    } if args.len() == 1 && !(receiver.ty.contains_dynamic() && builtins::meta::trace_dyn_method_enabled()) => {
      let method_name = method.ref_str().trim_start_matches('.').trim_start_matches(':');
      match (td.definition_ref.as_deref(), method_name) {
        (Some("calcit.core/Lookup"), "get") => Some(FusedLookupKind::Any {
          coll: receiver,
          key: &args[0],
        }),
        (Some("calcit.core/Sequence"), "nth") => Some(FusedLookupKind::ListNth {
          coll: receiver,
          key: &args[0],
        }),
        _ => None,
      }
    }
    TypedExprKind::CallMethod { receiver, method, args }
      if args.len() == 1 && !(receiver.ty.contains_dynamic() && builtins::meta::trace_dyn_method_enabled()) =>
    {
      match method.trim_start_matches('.').trim_start_matches(':') {
        "get" => Some(FusedLookupKind::Any {
          coll: receiver,
          key: &args[0],
        }),
        "nth" => Some(FusedLookupKind::ListNth {
          coll: receiver,
          key: &args[0],
        }),
        _ => None,
      }
    }
    TypedExprKind::CallProc { proc, args } if args.len() == 2 => match proc {
      CalcitProc::NativeMapGet => Some(FusedLookupKind::MapGet {
        coll: &args[0],
        key: &args[1],
      }),
      CalcitProc::NativeBufferGet => Some(FusedLookupKind::BufferGet {
        coll: &args[0],
        key: &args[1],
      }),
      _ => None,
    },
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if args.len() == 2 && callee_ns.as_ref() == CORE_NS => match callee_def.as_ref() {
      "get" => Some(FusedLookupKind::Any {
        coll: &args[0],
        key: &args[1],
      }),
      "nth" => Some(FusedLookupKind::ListNth {
        coll: &args[0],
        key: &args[1],
      }),
      "buffer:get" => Some(FusedLookupKind::BufferGet {
        coll: &args[0],
        key: &args[1],
      }),
      _ => None,
    },
    _ => None,
  }
}

#[inline]
fn try_fast_method_0(recv: &Calcit, method_name: &str, _call_stack: &CallStackList) -> Option<Result<Calcit, CalcitErr>> {
  match (recv, method_name) {
    (Calcit::List(xs), "count" | "len") => Some(Ok(Calcit::Number(xs.len() as f64))),
    (Calcit::List(xs), "empty?") => Some(Ok(Calcit::Bool(xs.is_empty()))),
    (Calcit::Map(m), "count" | "len") => Some(Ok(Calcit::Number(m.size() as f64))),
    (Calcit::Map(m), "empty?") => Some(Ok(Calcit::Bool(m.is_empty()))),
    (Calcit::Set(s), "count" | "len") => Some(Ok(Calcit::Number(s.size() as f64))),
    (Calcit::Set(s), "empty?") => Some(Ok(Calcit::Bool(s.is_empty()))),
    (Calcit::Str(s), "count" | "len") => Some(Ok(Calcit::Number(s.chars().count() as f64))),
    (Calcit::Str(s), "empty?") => Some(Ok(Calcit::Bool(s.is_empty()))),
    (Calcit::Buffer(b), "count" | "len") => Some(Ok(Calcit::Number(b.len() as f64))),
    (Calcit::Buffer(b), "empty?") => Some(Ok(Calcit::Bool(b.is_empty()))),
    (Calcit::Number(a), "inc") => Some(Ok(Calcit::Number(a + 1.0))),
    (Calcit::Number(a), "floor") => Some(Ok(Calcit::Number(a.floor()))),
    (Calcit::Number(a), "ceil") => Some(Ok(Calcit::Number(a.ceil()))),
    (Calcit::Number(a), "round") => Some(Ok(Calcit::Number(a.round()))),
    (Calcit::Number(a), "sqrt") => Some(Ok(Calcit::Number(a.sqrt()))),
    (Calcit::Number(a), "negate") => Some(Ok(Calcit::Number(-a))),
    (Calcit::Enum(enum_val), "some?") if is_standard_core_option(enum_val, "some?") => Some(Ok(Calcit::Bool(matches!(
      enum_val.tag.as_ref(),
      Calcit::Tag(t) if t.ref_str() == "some"
    )))),
    (Calcit::Enum(enum_val), "none?") if is_standard_core_option(enum_val, "none?") => Some(Ok(Calcit::Bool(matches!(
      enum_val.tag.as_ref(),
      Calcit::Tag(t) if t.ref_str() == "none"
    )))),
    _ => None,
  }
}

#[inline]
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

#[inline]
fn bind_fn_params_into(
  fn_name: &str,
  func: &TypedFn,
  trailing_option_count: usize,
  args: &[Calcit],
  scope_stack: &mut Vec<ScopePair>,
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
      scope_stack.push(ScopePair {
        key: param.idx,
        value: val.clone(),
      });
    }
    let rest_list = Calcit::from(args[required..].to_vec());
    scope_stack.push(ScopePair {
      key: rest.idx,
      value: rest_list,
    });
  } else if trailing_option_count == 0 {
    if args.len() != required {
      return Err(native_typed_ir_err(
        CalcitErrKind::Arity,
        format!(
          "function `{fn_name}` expected {required}..={required} argument(s), got {}",
          args.len()
        ),
        call_stack,
      ));
    }
    for (param, val) in func.params.iter().zip(args.iter()) {
      scope_stack.push(ScopePair {
        key: param.idx,
        value: val.clone(),
      });
    }
  } else {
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
        None => builtins::option_value::none()?,
      };
      scope_stack.push(ScopePair {
        key: param.idx,
        value: val,
      });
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
