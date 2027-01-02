pub mod macro_cache;
pub mod macro_capability;
pub mod macro_metrics;
pub mod preprocess;
pub mod track;

use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::vec;

use crate::builtins;
use crate::calcit::data_shape::program_registry_generation;
use crate::calcit::{
  CORE_NS, Calcit, CalcitArgLabel, CalcitCallKind, CalcitEnumValue, CalcitErr, CalcitErrKind, CalcitFn, CalcitFnArgs, CalcitImport,
  CalcitList, CalcitListView, CalcitLocal, CalcitNumberBinaryOp, CalcitProc, CalcitScope, CalcitSyntax, MethodKind, NodeLocation,
  PooledScope,
};
use crate::call_stack::{CallStackList, FrameArgs, FrameCode, FrameStr, StackKind, using_stack, with_frame};
use crate::data::cirru;
use crate::program;
use crate::util::string::has_ns_part;
use cirru_edn::EdnTag;

/// Countdown masks: check native stack pointer every 16 recursive steps (<8 KiB vs 4 MiB margin)
/// and host shutdown every 256 steps using a single thread-local counter.
const SHUTDOWN_CHECK_RESET: u16 = 255;
const STACK_CHECK_MASK: u16 = 15;

/// Native stack kept free below the guarded budget, so unwinding the error and printing the
/// Calcit call stack still has room to run after the guard trips.
const STACK_GUARD_MARGIN: usize = 4 * 1024 * 1024;

#[derive(Clone, Copy)]
struct StackGuard {
  /// address near the top of the stack when the guard was armed
  base: usize,
  /// bytes of native stack evaluation may use before a Calcit error is raised
  budget: usize,
}

thread_local! {
  static SHUTDOWN_CHECK_COUNTDOWN: Cell<u16> = const { Cell::new(0) };
  static SHUTDOWN_CHECK_SUSPENDED: Cell<u16> = const { Cell::new(0) };
  static STACK_GUARD: Cell<Option<StackGuard>> = const { Cell::new(None) };
  static STACK_GUARD_SUSPENDED: Cell<u16> = const { Cell::new(0) };
}

struct StackGuardSuspension;

impl Drop for StackGuardSuspension {
  fn drop(&mut self) {
    STACK_GUARD_SUSPENDED.with(|depth| depth.set(depth.get().saturating_sub(1)));
  }
}

/// Run `f` with the stack guard paused. Preprocessing (including macro expansion) recurses with the
/// shape of the source and legitimately uses most of the thread stack on large inputs, so the guard
/// only watches user program recursion and the next check after preprocessing sees the real depth.
pub fn with_stack_guard_suspended<T>(f: impl FnOnce() -> T) -> T {
  STACK_GUARD_SUSPENDED.with(|depth| depth.set(depth.get().saturating_add(1)));
  let _suspension = StackGuardSuspension;
  f()
}

fn current_stack_address() -> usize {
  let marker = 0u8;
  std::hint::black_box(&marker) as *const u8 as usize
}

/// Arm the native stack guard on the current thread. `stack_size` is the total stack size of this
/// thread; call it near the start of the thread that evaluates Calcit code.
///
/// Without it (library users, unit tests) nothing is checked. Once armed, evaluation that would
/// run deeper than `stack_size` minus a safety margin fails with a Calcit error carrying the call
/// stack, instead of aborting the whole process with a native stack overflow.
pub fn arm_stack_guard(stack_size: usize) {
  let guard = StackGuard {
    base: current_stack_address(),
    budget: stack_size.saturating_sub(STACK_GUARD_MARGIN),
  };
  STACK_GUARD.with(|cell| cell.set(Some(guard)));
}

pub(crate) fn check_stack_budget(call_stack: &CallStackList) -> Result<(), CalcitErr> {
  let Some(guard) = STACK_GUARD.with(Cell::get) else {
    return Ok(());
  };
  // stacks grow downward on every supported target, so used bytes = base - current
  if guard.base.saturating_sub(current_stack_address()) > guard.budget && STACK_GUARD_SUSPENDED.with(Cell::get) == 0 {
    Err(CalcitErr::use_msg_stack_location_with_hint(
      CalcitErrKind::Unexpected,
      format!(
        "call depth exceeded the native stack budget ({} MiB); the recursion is too deep",
        guard.budget / (1024 * 1024)
      ),
      call_stack,
      None,
      "non-tail recursion uses native stack per call; rewrite it with `loop`/`recur` (or a tail call), or process the data iteratively",
    ))
  } else {
    Ok(())
  }
}

struct ShutdownCheckGuard;

impl Drop for ShutdownCheckGuard {
  fn drop(&mut self) {
    SHUTDOWN_CHECK_SUSPENDED.with(|depth| depth.set(depth.get().saturating_sub(1)));
  }
}

fn with_shutdown_check_suspended<T>(f: impl FnOnce() -> T) -> T {
  SHUTDOWN_CHECK_SUSPENDED.with(|depth| depth.set(depth.get().saturating_add(1)));
  let _guard = ShutdownCheckGuard;
  f()
}

#[cold]
fn check_shutdown_slow(call_stack: &CallStackList) -> Result<(), CalcitErr> {
  if SHUTDOWN_CHECK_SUSPENDED.with(Cell::get) == 0 && track::shutdown_requested() {
    Err(CalcitErr::use_msg_stack(
      CalcitErrKind::Unexpected,
      "execution interrupted by host shutdown",
      call_stack,
    ))
  } else {
    Ok(())
  }
}

#[cold]
fn check_recursion_periodic_slow(check_host_shutdown: bool, call_stack: &CallStackList) -> Result<(), CalcitErr> {
  if check_host_shutdown {
    check_shutdown_slow(call_stack)?;
  }
  check_stack_budget(call_stack)
}

/// Combined fast-path periodic check for recursive call entries:
/// 15 out of 16 steps do only a single thread-local `u16` decrement.
#[inline(always)]
pub(crate) fn check_recursion_step(call_stack: &CallStackList) -> Result<(), CalcitErr> {
  let hit = SHUTDOWN_CHECK_COUNTDOWN.with(|countdown| {
    let remaining = countdown.get();
    let next = if remaining == 0 { SHUTDOWN_CHECK_RESET } else { remaining - 1 };
    countdown.set(next);
    if (remaining & STACK_CHECK_MASK) == 0 {
      Some(remaining == 0)
    } else {
      None
    }
  });
  match hit {
    Some(is_zero) => check_recursion_periodic_slow(is_zero, call_stack),
    None => Ok(()),
  }
}

#[inline(always)]
pub(crate) fn check_shutdown(call_stack: &CallStackList) -> Result<(), CalcitErr> {
  let should_check = SHUTDOWN_CHECK_COUNTDOWN.with(|countdown| {
    let remaining = countdown.get();
    if remaining == 0 {
      countdown.set(SHUTDOWN_CHECK_RESET);
      true
    } else {
      countdown.set(remaining - 1);
      false
    }
  });
  if should_check { check_shutdown_slow(call_stack) } else { Ok(()) }
}

fn build_runtime_cell_error(ns: &str, def: &str, call_stack: &CallStackList, cell: program::RuntimeCell) -> CalcitErr {
  match cell {
    program::RuntimeCell::Resolving => CalcitErr::use_msg_stack(
      CalcitErrKind::Unexpected,
      format!("definition is still resolving: {ns}/{def}"),
      call_stack,
    ),
    program::RuntimeCell::Errored(message) => CalcitErr::use_msg_stack(
      CalcitErrKind::Unexpected,
      format!("definition is in errored state: {ns}/{def}\n{message}"),
      call_stack,
    ),
    program::RuntimeCell::Cold | program::RuntimeCell::Lazy { .. } | program::RuntimeCell::Ready(_) => CalcitErr::use_msg_stack(
      CalcitErrKind::Unexpected,
      format!("unexpected runtime state for {ns}/{def}"),
      call_stack,
    ),
  }
}

fn require_symbol_from_program(sym: &str, ns: &str, call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
  eval_symbol_from_program(sym, ns, call_stack)?
    .ok_or_else(|| CalcitErr::use_msg_stack(CalcitErrKind::Var, format!("unknown symbol `{ns}/{sym}`"), call_stack))
}

fn lookup_symbol_in_program_namespaces(sym: &str, file_ns: &str, call_stack: &CallStackList) -> Result<Option<Calcit>, CalcitErr> {
  if let Some(value) = eval_symbol_from_program(sym, CORE_NS, call_stack)? {
    Ok(Some(value))
  } else if let Some(value) = eval_symbol_from_program(sym, file_ns, call_stack)? {
    Ok(Some(value))
  } else {
    Ok(None)
  }
}

fn resolve_runtime_or_compiled_def(
  ns: &str,
  def: &str,
  def_id: Option<program::DefId>,
  call_stack: &CallStackList,
) -> Result<Option<Calcit>, CalcitErr> {
  program::resolve_runtime_or_compiled_def(ns, def, def_id, program::RuntimeResolveMode::Strict, call_stack).map_err(|err| match err {
    program::RuntimeResolveError::RuntimeCell(cell) => build_runtime_cell_error(ns, def, call_stack, cell),
    program::RuntimeResolveError::Eval(failure) => failure,
    program::RuntimeResolveError::RuntimeSeed(message) => CalcitErr::use_msg_stack(
      CalcitErrKind::Unexpected,
      format!("failed to seed runtime for {ns}/{def}: {message}"),
      call_stack,
    ),
  })
}

fn format_fn_arg_labels(args: &CalcitFnArgs) -> String {
  match args {
    CalcitFnArgs::Args(xs) => xs.iter().map(|idx| CalcitLocal::read_name(*idx)).collect::<Vec<_>>().join(" "),
    CalcitFnArgs::MarkedArgs(xs) => xs.iter().map(ToString::to_string).collect::<Vec<_>>().join(" "),
  }
}

fn format_runtime_values(values: &[Calcit]) -> String {
  if values.is_empty() {
    "[]".to_owned()
  } else {
    format!("{}", CalcitList::from(values))
  }
}

fn build_fn_arity_mismatch_error(info: &CalcitFn, values: &[Calcit], call_stack: &CallStackList, phase: &str) -> CalcitErr {
  let expected = info.args.param_len();
  let actual = values.len();
  let def_ref = info
    .def_ref
    .as_ref()
    .map(|r| format!("{}/{}", r.def_ns, r.def_name))
    .unwrap_or_else(|| format!("{}/{}", info.def_ns, info.name));
  let msg = format!(
    "function arity mismatch during {phase}: `{}` expected {expected} argument(s), got {actual}\n  params: ({})\n  values: {}\n  fn-namespace: {}\n  fn-name: {}\n  def-ref: {}",
    info.name,
    format_fn_arg_labels(info.args.as_ref()),
    format_runtime_values(values),
    info.def_ns,
    info.name,
    def_ref,
  );
  CalcitErr::use_msg_stack(CalcitErrKind::Unexpected, msg, call_stack)
}

fn number_binary_proc(operation: CalcitNumberBinaryOp) -> CalcitProc {
  match operation {
    CalcitNumberBinaryOp::Add => CalcitProc::NativeAdd,
    CalcitNumberBinaryOp::Subtract => CalcitProc::NativeMinus,
    CalcitNumberBinaryOp::Multiply => CalcitProc::NativeMultiply,
    CalcitNumberBinaryOp::Divide => CalcitProc::NativeDivide,
    CalcitNumberBinaryOp::Remainder => CalcitProc::NativeNumberRem,
    CalcitNumberBinaryOp::LessThan => CalcitProc::NativeLessThan,
    CalcitNumberBinaryOp::GreaterThan => CalcitProc::NativeGreaterThan,
  }
}

#[inline(always)]
fn eval_arg_mut(arg: &Calcit, scope: &mut CalcitScope, file_ns: &str, call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
  let v = if arg.is_expr_evaluated() {
    arg.to_owned()
  } else {
    evaluate_expr_mut(arg, scope, file_ns, call_stack)?
  };
  reject_escaping_recur(&v, call_stack)?;
  Ok(v)
}

#[inline]
fn attach_stack_on_err(result: Result<Calcit, CalcitErr>, call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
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

fn evaluate_number_binary_call_mut(
  operation: CalcitNumberBinaryOp,
  xs: &CalcitList,
  scope: &mut CalcitScope,
  file_ns: &str,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  debug_assert_eq!(xs.len(), 3, "specialized binary calls must contain a head and two arguments");

  // Preserve normal call semantics: each argument is evaluated exactly once,
  // from left to right, before the operator sees either value.
  let v0 = eval_arg_mut(&xs[1], scope, file_ns, call_stack)?;
  let v1 = eval_arg_mut(&xs[2], scope, file_ns, call_stack)?;

  let result = match (&v0, &v1) {
    (Calcit::Number(a), Calcit::Number(b)) => match operation {
      CalcitNumberBinaryOp::Add => return Ok(Calcit::Number(a + b)),
      CalcitNumberBinaryOp::Subtract => return Ok(Calcit::Number(a - b)),
      CalcitNumberBinaryOp::Multiply => return Ok(Calcit::Number(a * b)),
      CalcitNumberBinaryOp::Divide => return Ok(Calcit::Number(a / b)),
      CalcitNumberBinaryOp::Remainder => builtins::rem_numbers(*a, *b),
      CalcitNumberBinaryOp::LessThan => return Ok(Calcit::Bool(a < b)),
      CalcitNumberBinaryOp::GreaterThan => return Ok(Calcit::Bool(a > b)),
    },
    // Static evidence may become stale after hot reload or host interop. Keep
    // the established dynamic error and stack behavior without re-evaluating.
    _ => builtins::handle_proc(number_binary_proc(operation), &[v0, v1], call_stack),
  };

  attach_stack_on_err(result, call_stack)
}

#[inline]
fn try_fast_binary_proc_mut(
  proc: CalcitProc,
  xs: &CalcitListView<'_>,
  scope: &mut CalcitScope,
  file_ns: &str,
  call_stack: &CallStackList,
) -> Option<Result<Calcit, CalcitErr>> {
  if xs.len() != 3 || macro_capability::has_active_macro_context() {
    return None;
  }
  use CalcitProc::*;
  match proc {
    NativeAdd | NativeMinus | NativeMultiply | NativeDivide | NativeNumberRem | NativeLessThan | NativeGreaterThan | NativeEquals => {
      let a0 = match eval_arg_mut(&xs[1], scope, file_ns, call_stack) {
        Ok(v) => v,
        Err(e) => return Some(Err(e)),
      };
      let a1 = match eval_arg_mut(&xs[2], scope, file_ns, call_stack) {
        Ok(v) => v,
        Err(e) => return Some(Err(e)),
      };
      if matches!(proc, NativeEquals) {
        return Some(Ok(Calcit::Bool(a0 == a1)));
      }
      if let (Calcit::Number(a), Calcit::Number(b)) = (&a0, &a1) {
        let fast = match proc {
          NativeAdd => Ok(Calcit::Number(a + b)),
          NativeMinus => Ok(Calcit::Number(a - b)),
          NativeMultiply => Ok(Calcit::Number(a * b)),
          NativeDivide => Ok(Calcit::Number(a / b)),
          NativeNumberRem => attach_stack_on_err(builtins::rem_numbers(*a, *b), call_stack),
          NativeLessThan => Ok(Calcit::Bool(a < b)),
          NativeGreaterThan => Ok(Calcit::Bool(a > b)),
          _ => unreachable!(),
        };
        Some(fast)
      } else {
        Some(builtins::handle_proc(proc, &[a0, a1], call_stack))
      }
    }
    _ => None,
  }
}

pub fn evaluate_expr(expr: &Calcit, scope: &CalcitScope, file_ns: &str, call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
  // Fast leaf dispatch avoids checking out a pooled scope buffer when no child scope mutation can occur.
  use Calcit::*;
  match expr {
    Nil
    | Unit
    | Bool(_)
    | Number(_)
    | Registered(_)
    | Tag(_)
    | Str(_)
    | Ref(..)
    | Enum { .. }
    | Buffer(..)
    | BufList(..)
    | CirruQuote(..)
    | Proc(_)
    | Macro { .. }
    | Fn { .. }
    | StructDef { .. }
    | EnumDef { .. }
    | UnionDef { .. }
    | Trait { .. }
    | DynTrait { .. }
    | Impl { .. }
    | Syntax(_, _)
    | Method(..)
    | AnyBox(..)
    | AnyRef(..) => Ok(expr.to_owned()),
    Local(CalcitLocal { idx, sym, .. }) => evaluate_symbol_from_scope(*idx, sym, scope),
    Import(CalcitImport { ns, def, def_id, .. }) => evaluate_symbol_from_program(def, ns, *def_id, call_stack),
    _ => {
      let mut pooled = PooledScope::checkout_from_parent(scope, 4);
      evaluate_expr_mut(expr, &mut pooled, file_ns, call_stack)
    }
  }
}

pub(crate) fn evaluate_expr_mut(
  expr: &Calcit,
  scope: &mut CalcitScope,
  file_ns: &str,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  use Calcit::*;

  match expr {
    Nil
    | Unit
    | Bool(_)
    | Number(_)
    | Registered(_)
    | Tag(_)
    | Str(_)
    | Ref(..)
    | Enum { .. }
    | Buffer(..)
    | BufList(..)
    | CirruQuote(..)
    | Proc(_)
    | Macro { .. }
    | Fn { .. }
    | StructDef { .. }
    | EnumDef { .. }
    | UnionDef { .. }
    | Trait { .. }
    | DynTrait { .. }
    | Impl { .. }
    | Syntax(_, _)
    | Method(..)
    | AnyBox(..)
    | AnyRef(..) => Ok(expr.to_owned()),

    Local(CalcitLocal { idx, sym, .. }) => evaluate_symbol_from_scope(*idx, sym, scope),
    Import(CalcitImport { ns, def, def_id, .. }) => evaluate_symbol_from_program(def, ns, *def_id, call_stack),

    Thunk(thunk) => {
      check_recursion_step(call_stack)?;
      thunk.evaluated(scope, call_stack)
    }
    Symbol { sym, info, location, .. } => {
      check_recursion_step(call_stack)?;
      evaluate_symbol(sym, scope, &info.at_ns, &info.at_def, location, call_stack)
    }
    List(xs) => {
      check_recursion_step(call_stack)?;
      match xs.first() {
        None => Err(CalcitErr::use_msg_stack_location(
          CalcitErrKind::Arity,
          format!("cannot evaluate empty expr: {expr}"),
          call_stack,
          expr.get_location(),
        )),
        Some(x) => {
          if let &CalcitCallKind::NumberBinary(operation) = xs.call_kind()
            && xs.len() == 3
            && matches!(x, Calcit::Proc(proc) if *proc == number_binary_proc(operation))
          {
            return evaluate_number_binary_call_mut(operation, xs, scope, file_ns, call_stack);
          }

          let call = xs.view();
          if x.is_expr_evaluated() {
            call_expr_mut(x, Some(expr), &call, scope, file_ns, call_stack, false)
          } else {
            let v = evaluate_expr_mut(x, scope, file_ns, call_stack)?;
            call_expr_mut(&v, Some(expr), &call, scope, file_ns, call_stack, false)
          }
        }
      }
    }
    // a Recur value embedded in code (e.g. interpolated by a macro) is data that escaped its function
    Recur(_) => reject_escaping_recur(expr, call_stack).map(|()| expr.to_owned()),
    RawCode(_, code) => {
      macro_capability::check_host_ffi(code, call_stack)?;
      Err(CalcitErr::use_msg_stack_location(
        CalcitErrKind::Unexpected,
        format!("raw host code `{code}` cannot be evaluated by the native runtime"),
        call_stack,
        expr.get_location(),
      ))
    }
    Set(_) => Err(CalcitErr::use_msg_stack_location(
      CalcitErrKind::Unexpected,
      "unexpected set for expr",
      call_stack,
      expr.get_location(),
    )),
    Map(_) => Err(CalcitErr::use_msg_stack_location(
      CalcitErrKind::Unexpected,
      "unexpected map for expr",
      call_stack,
      expr.get_location(),
    )),
    Struct { .. } => Err(CalcitErr::use_msg_stack_location(
      CalcitErrKind::Unexpected,
      "unexpected struct value for expr",
      call_stack,
      expr.get_location(),
    )),
  }
}

pub fn call_expr(
  v: &Calcit,
  xs: &CalcitListView<'_>,
  scope: &CalcitScope,
  file_ns: &str,
  call_stack: &CallStackList,
  spreading: bool,
) -> Result<Calcit, CalcitErr> {
  let mut pooled = PooledScope::checkout_from_parent(scope, 4);
  call_expr_mut(v, None, xs, &mut pooled, file_ns, call_stack, spreading)
}

pub(crate) fn call_expr_mut(
  v: &Calcit,
  code_expr: Option<&Calcit>,
  xs: &CalcitListView<'_>,
  scope: &mut CalcitScope,
  file_ns: &str,
  call_stack: &CallStackList,
  spreading: bool,
) -> Result<Calcit, CalcitErr> {
  match v {
    Calcit::Proc(p) => {
      if !spreading {
        if let Some(res) = try_fast_binary_proc_mut(*p, xs, scope, file_ns, call_stack) {
          return res;
        }
        match xs.len() {
          1 => return builtins::handle_proc(*p, &[], call_stack),
          2 => {
            let a0 = eval_arg_mut(&xs[1], scope, file_ns, call_stack)?;
            return builtins::handle_proc(*p, &[a0], call_stack);
          }
          3 => {
            let a0 = eval_arg_mut(&xs[1], scope, file_ns, call_stack)?;
            let a1 = eval_arg_mut(&xs[2], scope, file_ns, call_stack)?;
            return builtins::handle_proc(*p, &[a0, a1], call_stack);
          }
          4 => {
            let a0 = eval_arg_mut(&xs[1], scope, file_ns, call_stack)?;
            let a1 = eval_arg_mut(&xs[2], scope, file_ns, call_stack)?;
            let a2 = eval_arg_mut(&xs[3], scope, file_ns, call_stack)?;
            return builtins::handle_proc(*p, &[a0, a1, a2], call_stack);
          }
          5 => {
            let a0 = eval_arg_mut(&xs[1], scope, file_ns, call_stack)?;
            let a1 = eval_arg_mut(&xs[2], scope, file_ns, call_stack)?;
            let a2 = eval_arg_mut(&xs[3], scope, file_ns, call_stack)?;
            let a3 = eval_arg_mut(&xs[4], scope, file_ns, call_stack)?;
            return builtins::handle_proc(*p, &[a0, a1, a2, a3], call_stack);
          }
          _ => {}
        }
      }
      let values = if spreading {
        evaluate_spreaded_args_from_mut(xs, 1, scope, file_ns, call_stack)?
      } else {
        evaluate_args_from_mut(xs, 1, scope, file_ns, call_stack)?
      };
      builtins::handle_proc(*p, &values, call_stack)
    }
    Calcit::Syntax(s, def_ns) => {
      macro_capability::check_syntax(s, call_stack)?;
      let rest_nodes = xs.skip(1).expect("expected syntax rest nodes");
      let frame_code = match code_expr {
        Some(c) => FrameCode::Expr(c),
        None => FrameCode::View(xs),
      };
      with_frame(
        call_stack,
        FrameStr::Arc(def_ns),
        FrameStr::Str(s.as_ref()),
        StackKind::Syntax,
        frame_code,
        FrameArgs::View(&rest_nodes),
        |next_stack| {
          let res = builtins::handle_syntax_mut(s, &rest_nodes, scope, file_ns, next_stack);
          if using_stack() {
            res.map_err(|e| {
              if e.stack.is_empty() {
                let mut e2 = e;
                call_stack.clone_into(&mut e2.stack);
                e2
              } else {
                e
              }
            })
          } else {
            res
          }
        },
      )
    }
    Calcit::Method(name, kind) => {
      macro_capability::check_method(name, kind, call_stack)?;
      if matches!(kind, MethodKind::Invoke(_)) {
        if !spreading {
          match xs.len() {
            2 => {
              let a0 = [eval_arg_mut(&xs[1], scope, file_ns, call_stack)?];
              return with_frame(
                call_stack,
                FrameStr::Str(file_ns),
                FrameStr::Arc(name),
                StackKind::Method,
                FrameCode::Nil,
                FrameArgs::Slice(&a0),
                |next_stack| builtins::meta::invoke_method(name, &a0, next_stack),
              );
            }
            3 => {
              let a0 = eval_arg_mut(&xs[1], scope, file_ns, call_stack)?;
              let a1 = eval_arg_mut(&xs[2], scope, file_ns, call_stack)?;
              if !builtins::meta::trace_dyn_method_enabled() {
                match (&a0, name.as_ref(), &a1) {
                  (Calcit::Number(x), "rem", Calcit::Number(y)) => {
                    return attach_stack_on_err(builtins::rem_numbers(*x, *y), call_stack);
                  }
                  (Calcit::Map(m), "get", k) => {
                    return builtins::option_value::from_lookup(m.get(k).cloned());
                  }
                  (Calcit::List(list), "append", v) => {
                    return Ok(Calcit::List(Arc::new(list.push_right(v.clone()))));
                  }
                  _ => {}
                }
              }
              let a01 = [a0, a1];
              return with_frame(
                call_stack,
                FrameStr::Str(file_ns),
                FrameStr::Arc(name),
                StackKind::Method,
                FrameCode::Nil,
                FrameArgs::Slice(&a01),
                |next_stack| builtins::meta::invoke_method(name, &a01, next_stack),
              );
            }
            4 => {
              let a012 = [
                eval_arg_mut(&xs[1], scope, file_ns, call_stack)?,
                eval_arg_mut(&xs[2], scope, file_ns, call_stack)?,
                eval_arg_mut(&xs[3], scope, file_ns, call_stack)?,
              ];
              return with_frame(
                call_stack,
                FrameStr::Str(file_ns),
                FrameStr::Arc(name),
                StackKind::Method,
                FrameCode::Nil,
                FrameArgs::Slice(&a012),
                |next_stack| builtins::meta::invoke_method(name, &a012, next_stack),
              );
            }
            _ => {}
          }
        }
        let values = if spreading {
          evaluate_spreaded_args_from_mut(xs, 1, scope, file_ns, call_stack)?
        } else {
          evaluate_args_from_mut(xs, 1, scope, file_ns, call_stack)?
        };
        with_frame(
          call_stack,
          FrameStr::Str(file_ns),
          FrameStr::Arc(name),
          StackKind::Method,
          FrameCode::Nil,
          FrameArgs::Slice(&values),
          |next_stack| builtins::meta::invoke_method(name, &values, next_stack),
        )
      } else if matches!(kind, MethodKind::TagAccess) {
        if xs.len() == 2 {
          let obj = evaluate_expr_mut(&xs[1], scope, file_ns, call_stack)?;
          if let Calcit::Struct(struct_value) = &obj {
            struct_value.get(name).cloned().ok_or_else(|| {
              CalcitErr::use_msg_stack_location(
                CalcitErrKind::Type,
                format!("struct `{}` does not define field `:{name}`", struct_value.struct_ref.name),
                call_stack,
                obj.get_location(),
              )
            })
          } else if let Calcit::Map(m) = obj {
            let tag = Calcit::tag(name);
            Ok(m.get(&tag).cloned().unwrap_or(Calcit::Nil))
          } else {
            Err(CalcitErr::use_msg_stack_location(
              CalcitErrKind::Type,
              format!("expected a hashmap or struct, got: {obj}"),
              call_stack,
              obj.get_location(),
            ))
          }
        } else {
          Err(CalcitErr::use_msg_stack_location(
            CalcitErrKind::Arity,
            format!("tag-accessor takes only 1 argument, {xs}"),
            call_stack,
            xs.first().and_then(|node| node.get_location()),
          ))
        }
      } else {
        Err(CalcitErr::use_msg_stack_location(
          CalcitErrKind::Unexpected,
          format!(
            "method kind `{kind}` (`.{prefix}{name}`) is only available in JS codegen, not supported in Rust runtime. \
             Use `calcit js` to compile to JS, or avoid `.!` / `.-` syntax in server-side code. \
             Expression: `{xs}`",
            prefix = match kind {
              MethodKind::InvokeNative => "!",
              MethodKind::InvokeNativeOptional => "?!",
              MethodKind::Access => "-",
              MethodKind::AccessOptional => "?-",
              _ => "?",
            },
          ),
          call_stack,
          xs.first().and_then(|node| node.get_location()),
        ))
      }
    }
    Calcit::Fn { info, .. } => {
      let frame_code = match code_expr {
        Some(c) => FrameCode::Expr(c),
        None => FrameCode::View(xs),
      };
      if !spreading {
        match xs.len() {
          1 => {
            return with_frame(
              call_stack,
              FrameStr::Arc(&info.def_ns),
              FrameStr::Arc(&info.name),
              StackKind::Fn,
              frame_code,
              FrameArgs::Empty,
              |next_stack| run_fn(&[], info, next_stack),
            );
          }
          2 => {
            let a0 = [eval_arg_mut(&xs[1], scope, file_ns, call_stack)?];
            return with_frame(
              call_stack,
              FrameStr::Arc(&info.def_ns),
              FrameStr::Arc(&info.name),
              StackKind::Fn,
              frame_code,
              FrameArgs::Slice(&a0),
              |next_stack| run_fn(&a0, info, next_stack),
            );
          }
          3 => {
            let a01 = [
              eval_arg_mut(&xs[1], scope, file_ns, call_stack)?,
              eval_arg_mut(&xs[2], scope, file_ns, call_stack)?,
            ];
            return with_frame(
              call_stack,
              FrameStr::Arc(&info.def_ns),
              FrameStr::Arc(&info.name),
              StackKind::Fn,
              frame_code,
              FrameArgs::Slice(&a01),
              |next_stack| run_fn(&a01, info, next_stack),
            );
          }
          4 => {
            let a012 = [
              eval_arg_mut(&xs[1], scope, file_ns, call_stack)?,
              eval_arg_mut(&xs[2], scope, file_ns, call_stack)?,
              eval_arg_mut(&xs[3], scope, file_ns, call_stack)?,
            ];
            return with_frame(
              call_stack,
              FrameStr::Arc(&info.def_ns),
              FrameStr::Arc(&info.name),
              StackKind::Fn,
              frame_code,
              FrameArgs::Slice(&a012),
              |next_stack| run_fn(&a012, info, next_stack),
            );
          }
          5 => {
            let a0123 = [
              eval_arg_mut(&xs[1], scope, file_ns, call_stack)?,
              eval_arg_mut(&xs[2], scope, file_ns, call_stack)?,
              eval_arg_mut(&xs[3], scope, file_ns, call_stack)?,
              eval_arg_mut(&xs[4], scope, file_ns, call_stack)?,
            ];
            return with_frame(
              call_stack,
              FrameStr::Arc(&info.def_ns),
              FrameStr::Arc(&info.name),
              StackKind::Fn,
              frame_code,
              FrameArgs::Slice(&a0123),
              |next_stack| run_fn(&a0123, info, next_stack),
            );
          }
          _ => {}
        }
      }
      let values = if spreading {
        evaluate_spreaded_args_from_mut(xs, 1, scope, file_ns, call_stack)?
      } else {
        evaluate_args_from_mut(xs, 1, scope, file_ns, call_stack)?
      };
      with_frame(
        call_stack,
        FrameStr::Arc(&info.def_ns),
        FrameStr::Arc(&info.name),
        StackKind::Fn,
        frame_code,
        FrameArgs::Slice(&values),
        |next_stack| run_fn(&values, info, next_stack),
      )
    }
    Calcit::Macro { info, .. } => Err(CalcitErr::use_msg_stack_location(
      CalcitErrKind::Unexpected,
      format!(
        "macro `{}/{}` cannot be evaluated at runtime; macros must be expanded during preprocessing",
        info.def_ns, info.name
      ),
      call_stack,
      xs.first().and_then(Calcit::get_location),
    )),
    Calcit::Tag(k) => {
      if xs.len() == 2 {
        let v = evaluate_expr_mut(&xs[1], scope, file_ns, call_stack)?;

        match &v {
          Calcit::Map(m) => match m.get(&Calcit::Tag(k.to_owned())) {
            Some(value) => Ok(value.to_owned()),
            None => Ok(Calcit::Nil),
          },
          Calcit::Struct(struct_value) => struct_value.get(k.ref_str()).cloned().ok_or_else(|| {
            CalcitErr::use_msg_stack_location(
              CalcitErrKind::Type,
              format!("struct `{}` does not define field `:{k}`", struct_value.struct_ref.name),
              call_stack,
              v.get_location(),
            )
          }),
          _ => Err(CalcitErr::use_msg_stack_location(
            CalcitErrKind::Type,
            format!("expected a hashmap or struct, got: {v}"),
            call_stack,
            v.get_location(),
          )),
        }
      } else {
        Err(CalcitErr::use_msg_stack_location(
          CalcitErrKind::Arity,
          format!("tag only takes 1 argument, got: {}", xs.len().saturating_sub(1)),
          call_stack,
          xs.first().and_then(|node| node.get_location()),
        ))
      }
    }
    Calcit::Registered(alias) => {
      macro_capability::check_registered(alias, call_stack)?;
      let values = if spreading {
        evaluate_spreaded_args_from_mut(xs, 1, scope, file_ns, call_stack)?
      } else {
        evaluate_args_from_mut(xs, 1, scope, file_ns, call_stack)?
      };
      builtins::call_registered_proc(alias, values, call_stack).map_err(|e| {
        if e.kind == CalcitErrKind::Var {
          CalcitErr::use_msg_stack_location(
            CalcitErrKind::Var,
            format!("cannot evaluate symbol directly: {file_ns}/{alias}"),
            call_stack,
            xs.first().and_then(|node| node.get_location()),
          )
        } else {
          e
        }
      })
    }
    a => {
      let location = xs
        .first()
        .and_then(|node| node.get_location())
        .or_else(|| a.get_location())
        .or_else(|| xs.get(1).and_then(|node| node.get_location()));
      let expr_one_liner = {
        let expr = Calcit::from(xs.to_vec());
        match cirru::calcit_to_cirru(&expr) {
          Ok(v) => match cirru_parser::format_expr_one_liner(&v) {
            Ok(s) => s,
            Err(_) => expr.lisp_str(),
          },
          Err(_) => expr.lisp_str(),
        }
      };
      let operator_desc = match cirru::calcit_to_cirru(a) {
        Ok(v) => match cirru_parser::format_expr_one_liner(&v) {
          Ok(s) => s,
          Err(_) => a.lisp_str(),
        },
        Err(_) => a.lisp_str(),
      };
      Err(CalcitErr::use_msg_stack_location_with_hint(
        CalcitErrKind::Type,
        format!("cannot be used as operator: {operator_desc} in {expr_one_liner}"),
        call_stack,
        location,
        "Possible: check if a leading `,` is needed to prevent a single-line call of Cirru syntax.",
      ))
    }
  }
}

pub fn evaluate_symbol(
  sym: &str,
  scope: &CalcitScope,
  file_ns: &str,
  at_def: &str,
  location: &Option<Arc<Vec<u16>>>,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  let v = match parse_ns_def(sym) {
    Some((ns_part, def_part)) => match program::lookup_ns_target_in_import(file_ns, &ns_part) {
      Some(target_ns) => require_symbol_from_program(&def_part, &target_ns, call_stack),
      None => Err(CalcitErr::use_msg_stack_location(
        CalcitErrKind::Var,
        format!("unknown ns target: {ns_part}/{def_part}"),
        call_stack,
        Some(NodeLocation::new(
          Arc::from(file_ns),
          Arc::from(at_def),
          location.to_owned().unwrap_or_default(),
        )),
      )),
    },
    None => {
      if let Ok(v) = sym.parse::<CalcitSyntax>() {
        Ok(Calcit::Syntax(v, file_ns.into()))
      } else if let Some(v) = scope.get_by_name(sym) {
        // although scope is detected first, it would trigger warning during preprocess
        Ok(v.to_owned())
      } else if let Some(p) = CalcitProc::parse_source_proc(sym) {
        Ok(Calcit::Proc(p))
      } else if builtins::is_registered_proc(sym) {
        Ok(Calcit::Registered(sym.into()))
      } else if let Some(v) = lookup_symbol_in_program_namespaces(sym, file_ns, call_stack)? {
        Ok(v)
      } else if let Some(target_ns) = program::lookup_def_target_in_import(file_ns, sym) {
        require_symbol_from_program(sym, &target_ns, call_stack)
      } else {
        let vars = scope.get_names();
        Err(CalcitErr::use_msg_stack_location(
          CalcitErrKind::Var,
          format!("unknown symbol `{sym}` in {vars}"),
          call_stack,
          Some(NodeLocation::new(
            Arc::from(file_ns),
            Arc::from(at_def),
            location.to_owned().unwrap_or_default(),
          )),
        ))
      }
    }
  }?;
  match v {
    Calcit::Thunk(thunk) => thunk.evaluated(scope, call_stack),
    _ => Ok(v),
  }
}

pub fn evaluate_symbol_from_scope(idx: u16, sym: &str, scope: &CalcitScope) -> Result<Calcit, CalcitErr> {
  // Fast path: resolve by compiled local slot index.
  if let Some(v) = scope.get(idx) {
    return Ok(v.to_owned());
  }

  // Defensive fallback: resolve by symbol name so runtime does not panic when
  // local slot numbering drifts in edge macro/preprocess paths.
  if let Some(v) = scope.get_by_name(sym) {
    return Ok(v.to_owned());
  }

  let vars = scope.get_names();
  CalcitErr::err_str(CalcitErrKind::Var, format!("unknown local `{sym}`(#{idx}) in scope {vars}"))
}

/// a quick path of evaluating symbols, without checking scope and import
pub fn evaluate_symbol_from_program(
  sym: &str,
  file_ns: &str,
  def_id: Option<u32>,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  let v0 = resolve_runtime_or_compiled_def(file_ns, sym, def_id.map(program::DefId), call_stack)?;
  let v = if let Some(v) = v0 {
    v
  } else if let Some(v) = lookup_symbol_in_program_namespaces(sym, file_ns, call_stack)? {
    v
  } else {
    return Err(CalcitErr::use_msg_stack(
      CalcitErrKind::Var,
      format!("expected symbol `{sym}` from path `{file_ns}`, this is a quick path, should succeed"),
      call_stack,
    ));
  };
  Ok(v)
}

pub fn parse_ns_def(s: &str) -> Option<(Arc<str>, Arc<str>)> {
  if !has_ns_part(s) {
    return None;
  }
  if let Some((ns, def)) = s.split_once('/')
    && !ns.is_empty()
    && !def.is_empty()
    && !def.contains('/')
  {
    Some((ns.into(), def.into()))
  } else {
    None
  }
}

/// resolve a program symbol to an available value for namespace lookup paths
pub fn eval_symbol_from_program(sym: &str, ns: &str, call_stack: &CallStackList) -> Result<Option<Calcit>, CalcitErr> {
  if let Some(v) = resolve_runtime_or_compiled_def(ns, sym, None, call_stack)? {
    return Ok(Some(v));
  }
  if program::has_def_code(ns, sym) {
    let warnings: RefCell<Vec<_>> = RefCell::new(vec![]);
    preprocess::ensure_ns_def_compiled(ns, sym, &warnings, call_stack)?;
    return resolve_runtime_or_compiled_def(ns, sym, None, call_stack);
  }
  Ok(None)
}

fn option_none_value(expected_type: &crate::calcit::CalcitTypeAnnotation) -> Option<Calcit> {
  if !expected_type.is_option_type() {
    return None;
  }
  let enum_def = expected_type.resolve_to_enum()?;
  let none_variant = enum_def.find_variant_by_name("none")?;
  if enum_def.name().ref_str() != "Option" || none_variant.arity() != 0 {
    return None;
  }
  Some(Calcit::Enum(CalcitEnumValue {
    tag: Arc::new(Calcit::Tag(EdnTag::new("none"))),
    extra: vec![].into(),
    sum_type: Some(Arc::new(enum_def)),
  }))
}

/// Fill only a continuous trailing run of omitted `Option<T>` parameters.
/// A rest parameter keeps the function variadic and therefore disables this sugar.
fn complete_trailing_option_args(values: &[Calcit], info: &CalcitFn) -> Option<Vec<Calcit>> {
  if info.call_shape.has_rest() {
    return None;
  }

  let param_len = info.call_shape.param_len();
  let optional_count = info.call_shape.trailing_optionals();
  let required_len = param_len.saturating_sub(optional_count);
  if optional_count == 0 || values.len() < required_len || values.len() >= param_len {
    return None;
  }

  let missing = info.arg_types[values.len()..]
    .iter()
    .map(|expected| option_none_value(expected.as_ref()))
    .collect::<Option<Vec<_>>>()?;
  let mut completed = Vec::with_capacity(param_len);
  completed.extend_from_slice(values);
  completed.extend(missing);
  Some(completed)
}

#[inline]
fn reject_native_js_implementation(info: &CalcitFn, call_stack: &CallStackList) -> Result<(), CalcitErr> {
  let generation = program_registry_generation();
  let has_js_ffi = match info.usage.js_ffi_check.get(generation) {
    Some(cached) => cached,
    None => compute_and_cache_js_ffi(info, generation),
  };
  if has_js_ffi {
    Err(build_js_ffi_unavailable_error(info, call_stack))
  } else {
    Ok(())
  }
}

#[cold]
fn compute_and_cache_js_ffi(info: &CalcitFn, generation: usize) -> bool {
  let (owner_ns, owner_def) = info
    .def_ref
    .as_ref()
    .map(|def_ref| (def_ref.def_ns.as_ref(), def_ref.def_name.as_ref()))
    .unwrap_or_else(|| (info.def_ns.as_ref(), info.name.as_ref()));
  let has_js = program::lookup_def_ffi(owner_ns, owner_def)
    .and_then(|ffi| crate::js_ffi_source::parse_js_source(&ffi).ok().flatten())
    .is_some();
  info.usage.js_ffi_check.set(generation, has_js);
  has_js
}

#[cold]
fn build_js_ffi_unavailable_error(info: &CalcitFn, call_stack: &CallStackList) -> CalcitErr {
  let (owner_ns, owner_def) = info
    .def_ref
    .as_ref()
    .map(|def_ref| (def_ref.def_ns.as_ref(), def_ref.def_name.as_ref()))
    .unwrap_or_else(|| (info.def_ns.as_ref(), info.name.as_ref()));
  CalcitErr::use_msg_stack(
    CalcitErrKind::Type,
    format!("JavaScript implementation `{owner_ns}/{owner_def}` is unavailable in the native runtime; compile this entry to JS"),
    call_stack,
  )
}

pub fn run_fn(values: &[Calcit], info: &CalcitFn, call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
  reject_native_js_implementation(info, call_stack)?;
  let completed_values = complete_trailing_option_args(values, info);
  let values = completed_values.as_deref().unwrap_or(values);
  if let Some((interface, symbol)) = &info.usage.wasm_import {
    if let CalcitFnArgs::Args(args) = &*info.args
      && args.len() != values.len()
    {
      return Err(build_fn_arity_mismatch_error(info, values, call_stack, "call"));
    }
    return crate::wasm::host_bridge::invoke_wasm_import_host_bridge(
      interface,
      symbol,
      values,
      &info.return_type,
      &info.def_ns,
      call_stack,
    );
  }
  let mut body_scope = PooledScope::checkout_from_parent(&info.scope, values.len() + 4);
  let frame_checkpoint = body_scope.frame_checkpoint();
  match &*info.args {
    CalcitFnArgs::Args(args) => {
      if args.len() != values.len() {
        return Err(build_fn_arity_mismatch_error(info, values, call_stack, "call"));
      }
      for (&arg, value) in args.iter().zip(values) {
        body_scope.insert_mut(arg, value.to_owned());
      }
    }
    CalcitFnArgs::MarkedArgs(args) => bind_marked_args(&mut body_scope, args, values, call_stack)?,
  }

  let body = info.runtime_body();
  let v = evaluate_lines_mut(body, &mut body_scope, &info.def_ns, call_stack)?;

  if let Calcit::Recur(mut current_values) = v {
    loop {
      check_shutdown(call_stack)?;
      match &*info.args {
        CalcitFnArgs::Args(args) => {
          if args.len() != current_values.len() {
            return Err(build_fn_arity_mismatch_error(info, &current_values, call_stack, "recur"));
          }
          body_scope.restore_frame(frame_checkpoint + args.len());
          for (offset, value) in current_values.into_iter().enumerate() {
            body_scope.overwrite_value_at(frame_checkpoint + offset, value);
          }
        }
        CalcitFnArgs::MarkedArgs(args) => {
          body_scope.restore_frame(frame_checkpoint);
          bind_marked_args(&mut body_scope, args, &current_values, call_stack)?;
        }
      }
      let v = evaluate_lines_mut(body, &mut body_scope, &info.def_ns, call_stack)?;
      match v {
        Calcit::Recur(xs) => current_values = xs,
        result => return Ok(result),
      }
    }
  }
  Ok(v)
}

/// Runs an application shutdown callback after the host has recorded its
/// shutdown request, without interrupting the callback itself.
pub fn run_fn_during_shutdown(values: &[Calcit], info: &CalcitFn, call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
  with_shutdown_check_suspended(|| run_fn(values, info, call_stack))
}

/// quick path for `run_fn` which takes ownership of values
pub fn run_fn_owned(values: Vec<Calcit>, info: &CalcitFn, call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
  reject_native_js_implementation(info, call_stack)?;
  let values = complete_trailing_option_args(&values, info).unwrap_or(values);
  if let Some((interface, symbol)) = &info.usage.wasm_import {
    if let CalcitFnArgs::Args(args) = &*info.args
      && args.len() != values.len()
    {
      return Err(build_fn_arity_mismatch_error(info, &values, call_stack, "call"));
    }
    return crate::wasm::host_bridge::invoke_wasm_import_host_bridge(
      interface,
      symbol,
      &values,
      &info.return_type,
      &info.def_ns,
      call_stack,
    );
  }
  let mut body_scope = PooledScope::checkout_from_parent(&info.scope, values.len() + 4);
  let frame_checkpoint = body_scope.frame_checkpoint();
  match &*info.args {
    CalcitFnArgs::Args(args) => {
      if args.len() != values.len() {
        return Err(build_fn_arity_mismatch_error(info, &values, call_stack, "call"));
      }
      for (&arg, value) in args.iter().zip(values) {
        body_scope.insert_mut(arg, value);
      }
    }
    CalcitFnArgs::MarkedArgs(args) => bind_marked_args(&mut body_scope, args, &values, call_stack)?,
  }

  let body = info.runtime_body();
  let v = evaluate_lines_mut(body, &mut body_scope, &info.def_ns, call_stack)?;

  if let Calcit::Recur(mut current_values) = v {
    loop {
      check_shutdown(call_stack)?;
      match &*info.args {
        CalcitFnArgs::Args(args) => {
          if args.len() != current_values.len() {
            return Err(build_fn_arity_mismatch_error(info, &current_values, call_stack, "recur"));
          }
          body_scope.restore_frame(frame_checkpoint + args.len());
          for (offset, value) in current_values.into_iter().enumerate() {
            body_scope.overwrite_value_at(frame_checkpoint + offset, value);
          }
        }
        CalcitFnArgs::MarkedArgs(args) => {
          body_scope.restore_frame(frame_checkpoint);
          bind_marked_args(&mut body_scope, args, &current_values, call_stack)?;
        }
      }
      let v = evaluate_lines_mut(body, &mut body_scope, &info.def_ns, call_stack)?;
      match v {
        Calcit::Recur(xs) => current_values = xs,
        result => return Ok(result),
      }
    }
  }
  Ok(v)
}

/// syntax sugar for index value
#[derive(Debug, Default, PartialEq, PartialOrd)]
struct MutIndex(usize);

impl MutIndex {
  /// get value first, ant then increase value
  fn get_and_inc(&mut self) -> usize {
    let ret = self.0;
    self.0 += 1;
    ret
  }
}

/// create new scope by writing new args
/// notice that `&` is a mark for spreading, `?` for optional arguments
pub fn bind_marked_args(
  scope: &mut CalcitScope,
  args: &[CalcitArgLabel],
  values: &[Calcit],
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  // println!("bind args: {:?} {}", args, values);

  let mut spreading = false;

  let mut pop_args_idx = MutIndex::default();
  let mut pop_values_idx = MutIndex::default();

  while let Some(arg) = args.get(pop_args_idx.get_and_inc()) {
    if spreading {
      match arg {
        CalcitArgLabel::Idx(idx) => {
          let chunk = values[pop_values_idx.0..].to_vec();
          pop_values_idx.0 = values.len();
          scope.insert_mut(*idx, Calcit::from(CalcitList::Vector(chunk)));
          if pop_args_idx.0 < args.len() {
            return Err(CalcitErr::use_msg_stack(
              CalcitErrKind::Arity,
              format!("invalid argument declaration after `&` in signature `{}`", render_marked_args(args)),
              call_stack,
            ));
          }
        }
        _ => {
          return Err(CalcitErr::use_msg_stack(
            CalcitErrKind::Arity,
            format!("invalid argument declaration after `&` in signature `{}`", render_marked_args(args)),
            call_stack,
          ));
        }
      }
    } else {
      match arg {
        CalcitArgLabel::RestMark => spreading = true,
        CalcitArgLabel::Idx(idx) => match values.get(pop_values_idx.0) {
          Some(v) => {
            pop_values_idx.0 += 1;
            scope.insert_mut(*idx, v.to_owned());
          }
          None => {
            return Err(CalcitErr::use_msg_stack(
              CalcitErrKind::Arity,
              format!(
                "too few values `{values:?}` for arguments `{}`; missing required argument `{}`",
                render_marked_args(args),
                CalcitLocal::read_name(*idx)
              ),
              call_stack,
            ));
          }
        },
      }
    }
  }

  if pop_values_idx.0 >= values.len() {
    Ok(())
  } else {
    let extra_count = values.len() - pop_values_idx.0;
    Err(CalcitErr::use_msg_stack(
      CalcitErrKind::Arity,
      format!(
        "too many values `{values:?}` for arguments `{}`; {} extra value(s) are not handled",
        render_marked_args(args),
        extra_count
      ),
      call_stack,
    ))
  }
}

fn render_marked_args(args: &[CalcitArgLabel]) -> String {
  let mut parts: Vec<String> = vec![];
  for arg in args {
    match arg {
      CalcitArgLabel::RestMark => parts.push("&".to_owned()),
      CalcitArgLabel::Idx(idx) => parts.push(CalcitLocal::read_name(*idx)),
    }
  }
  format!("({})", parts.join(" "))
}

/// Runtime fallback for `recur` outside tail position (static check: `non_tail_recur_forms`).
///
/// A `Recur` value is only meaningful as the return value of a function or macro body,
/// which restarts on it. Anywhere else (an argument, a binding, a condition, a discarded
/// body form) it would silently turn into data or be dropped, so it is reported instead.
#[inline]
pub fn reject_escaping_recur(value: &Calcit, call_stack: &CallStackList) -> Result<(), CalcitErr> {
  if let Calcit::Recur(args) = value {
    Err(CalcitErr::use_msg_stack_location(
      CalcitErrKind::Unexpected,
      format!(
        "recur must be called directly in tail position of the function body, its value `{value}` escaped as data or would be dropped"
      ),
      call_stack,
      args.iter().find_map(Calcit::get_location),
    ))
  } else {
    Ok(())
  }
}

pub fn evaluate_lines(lines: &[Calcit], scope: &CalcitScope, file_ns: &str, call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
  let mut pooled = PooledScope::checkout_from_parent(scope, 4);
  evaluate_lines_mut(lines, &mut pooled, file_ns, call_stack)
}

pub(crate) fn evaluate_lines_mut(
  lines: &[Calcit],
  scope: &mut CalcitScope,
  file_ns: &str,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  let mut ret: Calcit = Calcit::Nil;
  for (idx, line) in lines.iter().enumerate() {
    let v = evaluate_expr_mut(line, scope, file_ns, call_stack)?;
    if idx + 1 < lines.len() {
      // only the last form is returned, earlier results are discarded
      reject_escaping_recur(&v, call_stack)?;
    }
    ret = v
  }
  Ok(ret)
}

pub fn evaluate_view_lines(
  lines: &CalcitListView<'_>,
  scope: &CalcitScope,
  file_ns: &str,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  let mut pooled = PooledScope::checkout_from_parent(scope, 4);
  evaluate_view_lines_mut(lines, &mut pooled, file_ns, call_stack)
}

pub(crate) fn evaluate_view_lines_mut(
  lines: &CalcitListView<'_>,
  scope: &mut CalcitScope,
  file_ns: &str,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  if let Some(slice) = lines.as_slice() {
    return evaluate_lines_mut(slice, scope, file_ns, call_stack);
  }
  let len = lines.len();
  let mut ret: Calcit = Calcit::Nil;
  for (idx, line) in lines.iter().enumerate() {
    let v = evaluate_expr_mut(line, scope, file_ns, call_stack)?;
    if idx + 1 < len {
      reject_escaping_recur(&v, call_stack)?;
    }
    ret = v
  }
  Ok(ret)
}

pub fn evaluate_args_from(
  items: &CalcitListView<'_>,
  start: usize,
  scope: &CalcitScope,
  file_ns: &str,
  call_stack: &CallStackList,
) -> Result<Vec<Calcit>, CalcitErr> {
  let mut pooled = PooledScope::checkout_from_parent(scope, 2);
  evaluate_args_from_mut(items, start, &mut pooled, file_ns, call_stack)
}

pub(crate) fn evaluate_args_from_mut(
  items: &CalcitListView<'_>,
  start: usize,
  scope: &mut CalcitScope,
  file_ns: &str,
  call_stack: &CallStackList,
) -> Result<Vec<Calcit>, CalcitErr> {
  let Ok(tail) = items.skip(start) else {
    return Ok(vec![]);
  };
  let mut ret: Vec<Calcit> = Vec::with_capacity(tail.len());
  tail.traverse_result::<CalcitErr>(&mut |item| {
    let value = eval_arg_mut(item, scope, file_ns, call_stack)?;
    ret.push(value);
    Ok(())
  })?;
  Ok(ret)
}

// evaluate symbols before calling a function
/// notice that `&` is used to spread a list
pub fn evaluate_spreaded_args_from(
  items: &CalcitListView<'_>,
  start: usize,
  scope: &CalcitScope,
  file_ns: &str,
  call_stack: &CallStackList,
) -> Result<Vec<Calcit>, CalcitErr> {
  let mut pooled = PooledScope::checkout_from_parent(scope, 2);
  evaluate_spreaded_args_from_mut(items, start, &mut pooled, file_ns, call_stack)
}

pub(crate) fn evaluate_spreaded_args_from_mut(
  items: &CalcitListView<'_>,
  start: usize,
  scope: &mut CalcitScope,
  file_ns: &str,
  call_stack: &CallStackList,
) -> Result<Vec<Calcit>, CalcitErr> {
  let Ok(tail) = items.skip(start) else {
    return Ok(vec![]);
  };
  let mut ret: Vec<Calcit> = Vec::with_capacity(tail.len());
  let mut spreading = false;

  tail.traverse_result::<CalcitErr>(&mut |item| {
    match item {
      Calcit::Syntax(CalcitSyntax::ArgSpread, _) => {
        spreading = true;
      }
      _ => {
        if item.is_expr_evaluated() {
          if spreading {
            match item {
              Calcit::List(xs) => {
                xs.traverse(&mut |x| {
                  ret.push(x.to_owned());
                });
                spreading = false;
              }
              a => {
                return Err(CalcitErr::use_msg_stack_location(
                  CalcitErrKind::Arity,
                  format!("expected list for spreading, got: {a}"),
                  call_stack,
                  a.get_location(),
                ));
              }
            }
          } else {
            reject_escaping_recur(item, call_stack)?;
            ret.push(item.to_owned());
          }
        } else {
          let v = evaluate_expr_mut(item, scope, file_ns, call_stack)?;

          if spreading {
            match v {
              Calcit::List(xs) => {
                xs.traverse(&mut |x| {
                  ret.push(x.to_owned());
                });
                spreading = false;
              }
              a => {
                return Err(CalcitErr::use_msg_stack_location(
                  CalcitErrKind::Arity,
                  format!("expected list for spreading, got: {a}"),
                  call_stack,
                  a.get_location(),
                ));
              }
            }
          } else {
            reject_escaping_recur(&v, call_stack)?;
            ret.push(v);
          }
        }
      }
    }
    Ok(())
  })?;
  Ok(ret)
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::calcit::{
    CalcitFnUsageMeta, CalcitMacro, CalcitStructDef, CalcitStructValue, CalcitSymbolInfo, CalcitTypeAnnotation, MacroCapability,
    MacroExpansionType, MacroSignature,
  };
  use std::collections::HashSet;

  fn strict_test_macro(name: &str, body: Vec<Calcit>, capabilities: HashSet<MacroCapability>) -> Calcit {
    Calcit::Macro {
      id: Arc::from(format!("tests.runner/{name}")),
      info: Arc::new(CalcitMacro::new(
        Arc::from(name),
        Arc::from("tests.runner"),
        Arc::new(vec![]),
        Arc::new(body),
        Arc::new(MacroSignature {
          generics: Arc::new(vec![]),
          where_bounds: Arc::new(vec![]),
          required_inputs: Arc::new(vec![]),
          optional_inputs: Arc::new(vec![]),
          rest_input: None,
          expansion: MacroExpansionType::Expr(Arc::new(CalcitTypeAnnotation::String)),
          capabilities: Arc::new(capabilities),
          features: Arc::new(HashSet::new()),
        }),
      )),
    }
  }

  fn call_zero_arg_macro(value: &Calcit) -> Result<Calcit, CalcitErr> {
    let call = CalcitList::from(std::slice::from_ref(value));
    call_expr(
      value,
      &call.view(),
      &CalcitScope::default(),
      "tests.runner",
      &CallStackList::default(),
      false,
    )
  }

  /// Load the bundled core so `&get-env` can build its `Option` result.
  fn load_core_for_env_tests() -> crate::program::ProgramTestStateGuard {
    let guard = crate::program::lock_program_test_state();
    let core = crate::load_core_snapshot().expect("embedded core");
    crate::program::PROGRAM_CODE_DATA
      .write()
      .unwrap()
      .extend(crate::program::extract_program_data(&core).expect("core source"));
    guard
  }

  /// Compiling core `Option` evaluates deep macro expansions; run on a larger stack than the test default.
  fn on_large_stack(body: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
      .stack_size(64 * 1024 * 1024)
      .spawn(body)
      .expect("spawn test thread")
      .join()
      .expect("test thread panicked");
  }

  fn assert_option_none(value: &Calcit) {
    match value {
      Calcit::Enum(e) => {
        assert_eq!(e.tag.as_ref(), &Calcit::tag("none"));
        assert!(e.extra.is_empty());
        let definition = e.sum_type.as_ref().expect("runtime Option retains its nominal definition");
        assert_eq!(definition.definition_ref().map(|name| name.as_ref()), Some("calcit.core/Option"));
        assert!(
          definition
            .impls()
            .iter()
            .any(|implementation| matches!(implementation.get("unwrap"), Some(Calcit::Fn { .. }))),
          "deferred metadata probes must not erase the completed Option method table"
        );
      }
      other => panic!("expected Option :none, got {other}"),
    }
  }

  #[test]
  fn unexpanded_macro_call_is_rejected_at_runtime() {
    let m = strict_test_macro("unexpanded", vec![Calcit::new_str("x")], HashSet::new());
    let err = call_zero_arg_macro(&m).expect_err("unexpanded macro must not execute at runtime");
    assert!(err.msg.contains("cannot be evaluated at runtime"), "{}", err.msg);
  }

  #[test]
  fn runtime_env_read_retains_nominal_option_impls_after_prewarm() {
    on_large_stack(|| {
      for prewarm in [None, Some("OptionOpsImpl")] {
        let _guard = load_core_for_env_tests();
        if let Some(definition) = prewarm {
          preprocess::ensure_ns_def_compiled(CORE_NS, definition, &RefCell::new(vec![]), &CallStackList::default())
            .expect("preprocess a nominal implementation before its enum is initialized");
        }
        let runtime_call = Calcit::from(vec![
          Calcit::Proc(CalcitProc::GetEnv),
          Calcit::new_str("CALCIT_TEST_CAPABILITY_MISSING_ENV"),
        ]);
        let result =
          evaluate_expr(&runtime_call, &CalcitScope::default(), "tests.runner", &CallStackList::default()).expect("runtime env read");
        assert_option_none(&result);
      }
    });
  }

  fn local_value(name: &str, idx: u16) -> Calcit {
    Calcit::Local(CalcitLocal {
      idx,
      sym: Arc::from(name),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("tests.runner"),
        at_def: Arc::from("tail-loop"),
      }),
      location: None,
      type_info: crate::calcit::DYNAMIC_TYPE.clone(),
    })
  }

  fn user_option_type() -> Arc<CalcitTypeAnnotation> {
    let option_def = crate::calcit::CalcitEnumDef::from_struct(CalcitStructValue::from_values(
      Arc::new(CalcitStructDef::from_fields(
        EdnTag::new("Option"),
        vec![EdnTag::new("some"), EdnTag::new("none")],
      )),
      vec![Calcit::from(vec![Calcit::tag("dynamic")]), Calcit::Nil],
    ))
    .expect("valid Option enum");
    Arc::new(CalcitTypeAnnotation::Enum(
      Arc::new(option_def),
      Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]),
    ))
  }

  fn fn_info(arg_types: Vec<Arc<CalcitTypeAnnotation>>) -> CalcitFn {
    let args = CalcitFnArgs::Args((0..arg_types.len()).map(|idx| idx as u16).collect());
    let call_shape = crate::calcit::CalcitFnCallShape::from_parts(&args, &arg_types, false);
    CalcitFn {
      name: Arc::from("with-options"),
      def_ns: Arc::from("tests.runner"),
      def_ref: None,
      usage: CalcitFnUsageMeta::default(),
      scope: Arc::new(CalcitScope::default()),
      args: Arc::new(args),
      call_shape,
      body: vec![],
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      return_type: crate::calcit::DYNAMIC_TYPE.clone(),
      arg_types,
      rest_type: None,
    }
  }

  #[test]
  fn does_not_fill_user_defined_option_enums() {
    let option = user_option_type();
    let info = fn_info(vec![Arc::new(CalcitTypeAnnotation::Number), option.clone(), option]);
    assert!(complete_trailing_option_args(&[Calcit::Number(1.0)], &info).is_none());
  }

  #[test]
  fn runtime_fn_arity_preserves_rest_and_trailing_optionals() {
    use crate::calcit::{CalcitArgLabel, CalcitFnCallShape, ProcArity};

    let number = Arc::new(CalcitTypeAnnotation::Number);
    let option = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("Option"), Arc::new(vec![number.clone()])));
    let mut info = fn_info(vec![
      number.clone(),
      option.clone(),
      Arc::new(CalcitTypeAnnotation::List(number.clone())),
    ]);
    info.rest_type = Some(number);
    let args = CalcitFnArgs::MarkedArgs(vec![
      CalcitArgLabel::Idx(0),
      CalcitArgLabel::Idx(1),
      CalcitArgLabel::RestMark,
      CalcitArgLabel::Idx(2),
    ]);
    info.call_shape = CalcitFnCallShape::from_parts(&args, &info.arg_types, true);
    info.args = Arc::new(args);
    let CalcitTypeAnnotation::Fn(signature) = CalcitTypeAnnotation::from_calcit_fn(&info) else {
      panic!("runtime callable must retain its function annotation")
    };
    assert_eq!(signature.call_arity(), ProcArity { min: 2, max: None });
    assert_eq!(signature.rest_type, info.rest_type);

    // Typed Option completion is retained only when there is no rest binding.
    let fixed = fn_info(vec![Arc::new(CalcitTypeAnnotation::Number), option]);
    let CalcitTypeAnnotation::Fn(signature) = CalcitTypeAnnotation::from_calcit_fn(&fixed) else {
      panic!("fixed callable must retain its function annotation")
    };
    assert_eq!(signature.call_arity(), ProcArity { min: 1, max: Some(2) });
  }

  #[test]
  fn evaluates_specialized_number_binary_calls() {
    let cases = [
      (CalcitNumberBinaryOp::Add, 8.0, 2.0, Calcit::Number(10.0)),
      (CalcitNumberBinaryOp::Subtract, 8.0, 2.0, Calcit::Number(6.0)),
      (CalcitNumberBinaryOp::Multiply, 8.0, 2.0, Calcit::Number(16.0)),
      (CalcitNumberBinaryOp::Divide, 8.0, 2.0, Calcit::Number(4.0)),
      (CalcitNumberBinaryOp::Remainder, 8.0, 3.0, Calcit::Number(2.0)),
      (CalcitNumberBinaryOp::LessThan, 2.0, 8.0, Calcit::Bool(true)),
      (CalcitNumberBinaryOp::GreaterThan, 8.0, 2.0, Calcit::Bool(true)),
    ];

    for (operation, left, right, expected) in cases {
      let expr = Calcit::from(CalcitList::executable(
        vec![
          Calcit::Proc(number_binary_proc(operation)),
          Calcit::Number(left),
          Calcit::Number(right),
        ],
        CalcitCallKind::NumberBinary(operation),
      ));
      assert_eq!(
        evaluate_expr(&expr, &CalcitScope::default(), "tests.runner", &CallStackList::default()).expect("specialized call"),
        expected
      );
    }
  }

  #[test]
  fn specialized_number_call_preserves_dynamic_error_fallback() {
    let operation = CalcitNumberBinaryOp::Add;
    let expr = Calcit::from(CalcitList::executable(
      vec![
        Calcit::Proc(CalcitProc::NativeAdd),
        Calcit::Str(Arc::from("oops")),
        Calcit::Number(1.0),
      ],
      CalcitCallKind::NumberBinary(operation),
    ));
    let err = evaluate_expr(&expr, &CalcitScope::default(), "tests.runner", &CallStackList::default())
      .expect_err("stale static evidence must use the normal type error");

    assert!(format!("{err}").contains("&+ requires 2 numbers"));
  }

  #[test]
  fn specialized_remainder_matches_normal_number_conversion() {
    for (left, right) in [(8.0, 3.0), (8.5, 3.0), (f64::from(i32::MAX) + 1.0, 3.0), (8.0, 2.5)] {
      let expr = Calcit::from(CalcitList::executable(
        vec![
          Calcit::Proc(CalcitProc::NativeNumberRem),
          Calcit::Number(left),
          Calcit::Number(right),
        ],
        CalcitCallKind::NumberBinary(CalcitNumberBinaryOp::Remainder),
      ));
      let specialized = evaluate_expr(&expr, &CalcitScope::default(), "tests.runner", &CallStackList::default());
      let dispatched = builtins::handle_proc(
        CalcitProc::NativeNumberRem,
        &[Calcit::Number(left), Calcit::Number(right)],
        &CallStackList::default(),
      );

      assert_eq!(specialized, dispatched);
    }
  }

  #[test]
  fn specialized_remainder_preserves_normal_error_stack() {
    let expr = Calcit::from(CalcitList::executable(
      vec![Calcit::Proc(CalcitProc::NativeNumberRem), Calcit::Number(8.5), Calcit::Number(3.0)],
      CalcitCallKind::NumberBinary(CalcitNumberBinaryOp::Remainder),
    ));
    let call_stack = CallStackList::default().extend("tests.runner", "typed-rem-error", StackKind::Fn, &Calcit::Nil, &[]);
    let specialized =
      evaluate_expr(&expr, &CalcitScope::default(), "tests.runner", &call_stack).expect_err("fractional remainder input must fail");
    let dispatched = builtins::handle_proc(
      CalcitProc::NativeNumberRem,
      &[Calcit::Number(8.5), Calcit::Number(3.0)],
      &call_stack,
    )
    .expect_err("normal remainder dispatch must fail");

    assert_eq!(specialized.stack, dispatched.stack);
    assert_eq!(specialized.stack, call_stack);
  }

  #[test]
  fn mismatched_number_binary_metadata_uses_normal_dispatch() {
    let expr = Calcit::from(CalcitList::executable(
      vec![Calcit::Proc(CalcitProc::NativeMultiply), Calcit::Number(2.0), Calcit::Number(3.0)],
      CalcitCallKind::NumberBinary(CalcitNumberBinaryOp::Add),
    ));

    assert_eq!(
      evaluate_expr(&expr, &CalcitScope::default(), "tests.runner", &CallStackList::default())
        .expect("mismatched call metadata must use the stored procedure"),
      Calcit::Number(6.0)
    );
  }

  #[test]
  fn specialized_number_call_evaluates_arguments_left_to_right() {
    let failing_left = Calcit::from(vec![
      Calcit::Proc(CalcitProc::NativeAdd),
      Calcit::Str(Arc::from("left")),
      Calcit::Number(1.0),
    ]);
    let failing_right = Calcit::from(vec![
      Calcit::Proc(CalcitProc::NativeMinus),
      Calcit::Str(Arc::from("right")),
      Calcit::Number(1.0),
    ]);
    let expr = Calcit::from(CalcitList::executable(
      vec![Calcit::Proc(CalcitProc::NativeAdd), failing_left, failing_right],
      CalcitCallKind::NumberBinary(CalcitNumberBinaryOp::Add),
    ));
    let err = evaluate_expr(&expr, &CalcitScope::default(), "tests.runner", &CallStackList::default())
      .expect_err("left argument should fail first");

    assert!(format!("{err}").contains("&+ requires 2 numbers"));
  }

  #[test]
  fn long_recur_preserves_captured_scope() {
    let x = CalcitLocal::track_sym(&Arc::from("tail-loop-x"));
    let acc = CalcitLocal::track_sym(&Arc::from("tail-loop-acc"));
    let captured = CalcitLocal::track_sym(&Arc::from("tail-loop-captured"));
    let x_value = || local_value("tail-loop-x", x);
    let acc_value = || local_value("tail-loop-acc", acc);
    let captured_value = || local_value("tail-loop-captured", captured);

    let condition = Calcit::from(vec![Calcit::Proc(CalcitProc::NativeLessThan), x_value(), Calcit::Number(1.0)]);
    let completed = Calcit::from(vec![Calcit::Proc(CalcitProc::NativeAdd), acc_value(), captured_value()]);
    let next_x = Calcit::from(vec![Calcit::Proc(CalcitProc::NativeMinus), x_value(), Calcit::Number(1.0)]);
    let next_acc = Calcit::from(vec![Calcit::Proc(CalcitProc::NativeAdd), acc_value(), Calcit::Number(1.0)]);
    let recur = Calcit::from(vec![Calcit::Proc(CalcitProc::Recur), next_x, next_acc]);
    let body = Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::If, Arc::from("tests.runner")),
      condition,
      completed,
      recur,
    ]);

    let mut closure_scope = CalcitScope::default();
    closure_scope.insert_mut(captured, Calcit::Number(42.0));
    let args = CalcitFnArgs::Args(vec![x, acc]);
    let arg_types = vec![Arc::new(CalcitTypeAnnotation::Number), Arc::new(CalcitTypeAnnotation::Number)];
    let call_shape = crate::calcit::CalcitFnCallShape::from_parts(&args, &arg_types, false);
    let info = CalcitFn {
      name: Arc::from("tail-loop"),
      def_ns: Arc::from("tests.runner"),
      def_ref: None,
      usage: CalcitFnUsageMeta::default(),
      scope: Arc::new(closure_scope),
      args: Arc::new(args),
      call_shape,
      body: vec![body],
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      return_type: Arc::new(CalcitTypeAnnotation::Number),
      arg_types,
      rest_type: None,
    };

    let result = run_fn_owned(
      vec![Calcit::Number(100_000.0), Calcit::Number(0.0)],
      &info,
      &CallStackList::default(),
    )
    .expect("long recur should complete");

    assert_eq!(result, Calcit::Number(100_042.0));
  }

  /// The static check rejects these shapes in source, so the runtime fallback is exercised
  /// on hand-built code that bypasses it (as `eval` of generated code or hot reload could).
  #[test]
  fn escaping_recur_values_are_rejected_at_runtime() {
    let recur = || Calcit::from(vec![Calcit::Proc(CalcitProc::Recur), Calcit::Number(1.0)]);
    let syntax = |s: CalcitSyntax| Calcit::Syntax(s, Arc::from("tests.runner"));
    let cases = [
      // collected into data
      Calcit::from(vec![Calcit::Proc(CalcitProc::List), recur()]),
      // discarded as a non-final body form
      Calcit::from(vec![
        syntax(CalcitSyntax::CoreLet),
        Calcit::from(vec![]),
        recur(),
        Calcit::Number(100.0),
      ]),
      // used as a condition
      Calcit::from(vec![syntax(CalcitSyntax::If), recur(), Calcit::Number(1.0), Calcit::Number(2.0)]),
      // a Recur value interpolated into code
      Calcit::Recur(vec![Calcit::Number(1.0)]),
    ];
    for expr in cases {
      let error = evaluate_expr(&expr, &CalcitScope::default(), "tests.runner", &CallStackList::default())
        .expect_err("an escaping recur value must fail");
      assert!(error.msg.contains("tail position"), "{}", error.msg);
    }

    // a recur in tail position still reaches the enclosing function as a Recur value
    let tail = Calcit::from(vec![
      syntax(CalcitSyntax::CoreLet),
      Calcit::from(vec![]),
      Calcit::Number(100.0),
      recur(),
    ]);
    let value = evaluate_expr(&tail, &CalcitScope::default(), "tests.runner", &CallStackList::default()).expect("tail recur");
    assert!(matches!(value, Calcit::Recur(_)), "{value}");
  }

  #[test]
  fn lazy_call_stack_and_in_place_let_scope_preserve_traces_and_shadowing() {
    let x = CalcitLocal::track_sym(&Arc::from("shadow-x"));
    let x_local = || local_value("shadow-x", x);
    let syntax = |s: CalcitSyntax| Calcit::Syntax(s, Arc::from("tests.runner"));

    // Inner `let` shadows `shadow-x = 99`, raises inside `try`, and the outer binding `shadow-x = 7`
    // must remain intact after `ScopeCheckpointGuard` unwinds the failed `let` body.
    let failing_inner_let = Calcit::from(vec![
      syntax(CalcitSyntax::CoreLet),
      Calcit::from(vec![x_local(), Calcit::Number(99.0)]),
      Calcit::from(vec![Calcit::Proc(CalcitProc::Raise), Calcit::new_str("boom")]),
    ]);
    let handler_args = CalcitFnArgs::Args(vec![CalcitLocal::track_sym(&Arc::from("err"))]);
    let handler_arg_types = vec![Arc::new(CalcitTypeAnnotation::String)];
    let handler_shape = crate::calcit::CalcitFnCallShape::from_parts(&handler_args, &handler_arg_types, false);
    let handler = Calcit::Fn {
      id: Arc::from("tests.runner/handler"),
      info: Arc::new(CalcitFn {
        name: Arc::from("handler"),
        def_ns: Arc::from("tests.runner"),
        def_ref: None,
        usage: CalcitFnUsageMeta::default(),
        scope: Arc::new(CalcitScope::default()),
        args: Arc::new(handler_args),
        call_shape: handler_shape,
        body: vec![Calcit::Number(35.0)],
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        return_type: Arc::new(CalcitTypeAnnotation::Number),
        arg_types: handler_arg_types,
        rest_type: None,
      }),
    };
    let caught = Calcit::from(vec![syntax(CalcitSyntax::Try), failing_inner_let, handler]);
    let outer_let = Calcit::from(vec![
      syntax(CalcitSyntax::CoreLet),
      Calcit::from(vec![x_local(), Calcit::Number(7.0)]),
      Calcit::from(vec![Calcit::Proc(CalcitProc::NativeAdd), caught, x_local()]),
    ]);
    let val = evaluate_expr(&outer_let, &CalcitScope::default(), "tests.runner", &CallStackList::default())
      .expect("outer let binding must survive inner let failure");
    assert_eq!(val, Calcit::Number(42.0));

    // Uncaught failure inside a nested `Fn -> CoreLet -> NativeNumberRem` must materialize
    // the exact lazy call stack frames in inner-to-outer order.
    let bad_rem = Calcit::from(vec![
      Calcit::Proc(CalcitProc::NativeNumberRem),
      Calcit::Number(10.0),
      Calcit::Number(0.0),
    ]);
    let inner_body = Calcit::from(vec![
      syntax(CalcitSyntax::CoreLet),
      Calcit::from(vec![x_local(), Calcit::Number(1.0)]),
      bad_rem,
    ]);
    let fn_args = CalcitFnArgs::Args(vec![]);
    let callee = Calcit::Fn {
      id: Arc::from("tests.runner/fail-fn"),
      info: Arc::new(CalcitFn {
        name: Arc::from("fail-fn"),
        def_ns: Arc::from("tests.runner"),
        def_ref: None,
        usage: CalcitFnUsageMeta::default(),
        scope: Arc::new(CalcitScope::default()),
        args: Arc::new(fn_args.clone()),
        call_shape: crate::calcit::CalcitFnCallShape::from_parts(&fn_args, &[], false),
        body: vec![inner_body],
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        return_type: Arc::new(CalcitTypeAnnotation::Number),
        arg_types: vec![],
        rest_type: None,
      }),
    };
    let call_form = Calcit::from(vec![callee]);
    let err = evaluate_expr(&call_form, &CalcitScope::default(), "tests.runner", &CallStackList::default())
      .expect_err("division by zero in rem must fail with stack");
    let frames: Vec<(String, StackKind)> = err
      .stack
      .as_list()
      .iter()
      .map(|f| (format!("{}/{}", f.ns, f.def), f.kind))
      .collect();
    assert_eq!(
      frames,
      vec![
        ("tests.runner/&let".to_owned(), StackKind::Syntax),
        ("tests.runner/fail-fn".to_owned(), StackKind::Fn),
      ]
    );
  }
}
