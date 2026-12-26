use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::calcit::{CalcitErr, CalcitErrKind, CalcitProc, CalcitSyntax, MacroCapability, MethodKind, NodeLocation};
use crate::call_stack::{CallStackList, StackKind};

/// Global count of active compile-time macro expansions across all threads.
/// When zero (all normal runtime evaluation), capability checks return in one relaxed load
/// without touching TLS or matching `CalcitProc`/`CalcitSyntax`.
static ACTIVE_MACRO_CONTEXTS: AtomicUsize = AtomicUsize::new(0);

#[derive(Debug, Clone)]
struct MacroExecutionContext {
  macro_name: Arc<str>,
  declared: Arc<HashSet<MacroCapability>>,
  call_location: Option<NodeLocation>,
}

#[derive(Debug, Clone)]
pub struct ActiveMacroContext {
  pub macro_name: Arc<str>,
  pub call_location: Option<NodeLocation>,
}

thread_local! {
  static MACRO_EXECUTION_STACK: RefCell<Vec<MacroExecutionContext>> = const { RefCell::new(vec![]) };
}

struct ContextGuard;

impl Drop for ContextGuard {
  fn drop(&mut self) {
    MACRO_EXECUTION_STACK.with(|stack| {
      stack.borrow_mut().pop();
    });
    ACTIVE_MACRO_CONTEXTS.fetch_sub(1, Ordering::Release);
  }
}

/// Execute a strict compile-time macro body under its declared capability
/// policy. A thread-local stack makes calls through arbitrary helper functions
/// auditable without adding policy parameters to every evaluator function.
pub fn with_compile_time_macro_context<T>(
  macro_name: Arc<str>,
  declared: Arc<HashSet<MacroCapability>>,
  call_location: Option<NodeLocation>,
  f: impl FnOnce() -> Result<T, CalcitErr>,
) -> Result<T, CalcitErr> {
  ACTIVE_MACRO_CONTEXTS.fetch_add(1, Ordering::Acquire);
  MACRO_EXECUTION_STACK.with(|stack| {
    stack.borrow_mut().push(MacroExecutionContext {
      macro_name,
      declared,
      call_location,
    });
  });
  let _guard = ContextGuard;
  f()
}

/// Return the innermost active macro execution frame on this thread, if any.
pub fn current_macro_context() -> Option<ActiveMacroContext> {
  MACRO_EXECUTION_STACK.with(|stack| {
    stack.borrow().last().map(|context| ActiveMacroContext {
      macro_name: Arc::clone(&context.macro_name),
      call_location: context.call_location.clone(),
    })
  })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CapabilityPolicy {
  Requires(MacroCapability),
  Forbidden(MacroCapability),
}

impl CapabilityPolicy {
  pub(crate) fn capability(self) -> MacroCapability {
    match self {
      Self::Requires(capability) | Self::Forbidden(capability) => capability,
    }
  }
}

pub(crate) fn proc_policy(proc: CalcitProc) -> Option<CapabilityPolicy> {
  use CalcitProc::*;
  match proc {
    NativeGetOs | NativeGetCalcitBackend | NativeGetCalcitRunningMode => {
      Some(CapabilityPolicy::Requires(MacroCapability::PlatformRead))
    }
    GetEnv | GetArgs | NativeCwd | NativeEnvMap | NativeStdinTty | NativeStdoutTty => {
      Some(CapabilityPolicy::Forbidden(MacroCapability::EnvRead))
    }
    ReadFile | ReadDir | NativeFsReadText | NativeFsReadBytes | NativeFsExists => {
      Some(CapabilityPolicy::Forbidden(MacroCapability::FsRead))
    }
    UnixTimeMs | MonotonicTimeMs => Some(CapabilityPolicy::Forbidden(MacroCapability::ClockRead)),
    GenerateId
    | NativeResetGenSymIndex
    | RegisterCalcitBuiltinImpls
    | NativeBufListNew
    | NativeBufListPush
    | NativeBufListConcat
    | Ref
    | AtomDeref => Some(CapabilityPolicy::Forbidden(MacroCapability::MutableState)),
    WriteFile | NativeFsWriteText | NativeFsWriteBytes | NativeFsCreateDirAll | NativeFsRemoveFile | NativeFsRename => {
      Some(CapabilityPolicy::Forbidden(MacroCapability::FsWrite))
    }
    NativeWaitMs
    | NativeReadStdinText
    | NativeReadStdinLine
    | NativeSecureRandomBytes
    | NativeHttpStreamResponse
    | NativeHttpStreamWrite
    | NativeHttpStreamWriteBytes
    | Quit => Some(CapabilityPolicy::Forbidden(MacroCapability::Process)),
    _ => None,
  }
}

pub(crate) fn syntax_policy(syntax: &CalcitSyntax) -> Option<CapabilityPolicy> {
  match syntax {
    CalcitSyntax::Defref | CalcitSyntax::Reset => Some(CapabilityPolicy::Forbidden(MacroCapability::MutableState)),
    _ => None,
  }
}

fn helper_chain(call_stack: &CallStackList) -> String {
  let frames = call_stack.as_list();
  let chain = frames
    .iter()
    .filter(|frame| matches!(frame.kind, StackKind::Fn | StackKind::Macro | StackKind::Syntax | StackKind::Method))
    .map(|frame| format!("{}/{}", frame.ns, frame.def))
    .collect::<Vec<_>>();
  if chain.is_empty() {
    "(direct call)".to_owned()
  } else {
    chain.join(" -> ")
  }
}

fn check_policy(policy: CapabilityPolicy, operation: &str, call_stack: &CallStackList) -> Result<(), CalcitErr> {
  let context = MACRO_EXECUTION_STACK.with(|stack| stack.borrow().last().cloned());
  let Some(context) = context else {
    return Ok(());
  };
  let capability = policy.capability();
  let reason = match policy {
    CapabilityPolicy::Forbidden(_) => format!("compile-time capability :{} is disallowed by policy", capability.as_str()),
    CapabilityPolicy::Requires(_) if !context.declared.contains(&capability) => {
      format!("compile-time capability :{} was not declared", capability.as_str())
    }
    CapabilityPolicy::Requires(_) => return Ok(()),
  };
  let message = format!(
    "macro `{}` cannot execute `{operation}`: {reason}\n  helper-chain: {}",
    context.macro_name,
    helper_chain(call_stack)
  );
  let mut error = CalcitErr::use_msg_stack_location_with_code(
    CalcitErrKind::Effect,
    message,
    "E_MACRO_CAPABILITY",
    call_stack,
    context.call_location,
  );
  error.hint = Some(
    if capability.is_allowed() {
      format!(
        "Declare `:capabilities :{} ` on the strict Macro signature, or move the effect into generated runtime code.",
        capability.as_str()
      )
    } else if capability == MacroCapability::FsRead {
      "Compile-time :fs-read cannot be enabled. Migrate compile-time file reads to `include-text` or `include-bytes`, or move host file reads into generated runtime code."
        .to_owned()
    } else {
      format!(
        "Compile-time :{} cannot be enabled; macros must remain deterministic AST rewriters (only `:platform-read` and `:log` are allowed). Move the operation into generated runtime code.",
        capability.as_str()
      )
    }
    .into_boxed_str(),
  );
  Err(error)
}

#[inline(always)]
pub fn has_active_macro_context() -> bool {
  ACTIVE_MACRO_CONTEXTS.load(Ordering::Relaxed) != 0
}

#[inline(always)]
pub fn check_proc(proc: CalcitProc, call_stack: &CallStackList) -> Result<(), CalcitErr> {
  if !has_active_macro_context() {
    return Ok(());
  }
  match proc_policy(proc) {
    Some(policy) => check_policy(policy, proc.as_ref(), call_stack),
    None => Ok(()),
  }
}

#[inline(always)]
pub fn check_syntax(syntax: &CalcitSyntax, call_stack: &CallStackList) -> Result<(), CalcitErr> {
  if !has_active_macro_context() {
    return Ok(());
  }
  match syntax_policy(syntax) {
    Some(policy) => check_policy(policy, syntax.as_ref(), call_stack),
    None => Ok(()),
  }
}

#[inline(always)]
pub fn check_registered(alias: &str, call_stack: &CallStackList) -> Result<(), CalcitErr> {
  if !has_active_macro_context() {
    return Ok(());
  }
  let policy = match alias {
    "echo" | "println" | "eprintln" => CapabilityPolicy::Requires(MacroCapability::Log),
    _ => CapabilityPolicy::Forbidden(MacroCapability::HostFfi),
  };
  check_policy(policy, alias, call_stack)
}

#[inline(always)]
pub fn check_host_ffi(operation: &str, call_stack: &CallStackList) -> Result<(), CalcitErr> {
  if !has_active_macro_context() {
    return Ok(());
  }
  check_policy(CapabilityPolicy::Forbidden(MacroCapability::HostFfi), operation, call_stack)
}

#[inline(always)]
pub fn check_method(name: &str, kind: &MethodKind, call_stack: &CallStackList) -> Result<(), CalcitErr> {
  if !has_active_macro_context() || !kind.is_host_ffi() {
    Ok(())
  } else {
    check_policy(
      CapabilityPolicy::Forbidden(MacroCapability::HostFfi),
      &format!(".{name}"),
      call_stack,
    )
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn platform_read_requires_declaration_and_allows_when_declared() {
    let error = with_compile_time_macro_context(Arc::from("app/platform"), Arc::new(HashSet::new()), None, || {
      check_proc(CalcitProc::NativeGetOs, &CallStackList::default())
    })
    .expect_err("platform read must need a declaration");
    assert_eq!(error.code(), Some("E_MACRO_CAPABILITY"));
    assert!(error.msg.contains(":platform-read"));

    let declared = Arc::new(HashSet::from([MacroCapability::PlatformRead]));
    with_compile_time_macro_context(Arc::from("app/platform"), declared, None, || {
      check_proc(CalcitProc::NativeGetOs, &CallStackList::default())
    })
    .expect("declared platform read should pass");
  }

  #[test]
  fn registered_console_output_requires_log_capability() {
    for alias in ["echo", "println", "eprintln"] {
      let error = with_compile_time_macro_context(Arc::from("app/log"), Arc::new(HashSet::new()), None, || {
        check_registered(alias, &CallStackList::default())
      })
      .expect_err("compile-time console output must need a declaration");
      assert_eq!(error.code(), Some("E_MACRO_CAPABILITY"));
      assert!(error.msg.contains(":log"));

      let declared = Arc::new(HashSet::from([MacroCapability::Log]));
      with_compile_time_macro_context(Arc::from("app/log"), declared, None, || {
        check_registered(alias, &CallStackList::default())
      })
      .expect("declared compile-time console output should pass");
    }
  }

  #[test]
  fn forbidden_capabilities_cannot_be_enabled_even_when_declared() {
    let all_forbidden = Arc::new(HashSet::from([
      MacroCapability::EnvRead,
      MacroCapability::FsRead,
      MacroCapability::ClockRead,
      MacroCapability::MutableState,
      MacroCapability::FsWrite,
      MacroCapability::Process,
      MacroCapability::HostFfi,
    ]));
    for (proc, expected_tag) in [
      (CalcitProc::GetEnv, ":env-read"),
      (CalcitProc::ReadFile, ":fs-read"),
      (CalcitProc::ReadDir, ":fs-read"),
      (CalcitProc::UnixTimeMs, ":clock-read"),
      (CalcitProc::NativeBufListNew, ":mutable-state"),
      (CalcitProc::Ref, ":mutable-state"),
      (CalcitProc::WriteFile, ":fs-write"),
      (CalcitProc::NativeReadStdinText, ":process"),
    ] {
      let error = with_compile_time_macro_context(Arc::from("app/impure"), all_forbidden.clone(), None, || {
        check_proc(proc, &CallStackList::default())
      })
      .expect_err("forbidden compile-time capability must never pass");
      assert_eq!(error.code(), Some("E_MACRO_CAPABILITY"));
      assert!(error.msg.contains(expected_tag), "{}", error.msg);
    }
  }
}
