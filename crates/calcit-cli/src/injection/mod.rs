mod async_lifecycle;
mod async_runtime;
mod dylib;
mod metrics;
mod output;
mod trace;
mod wasm_host_bridge;

#[cfg(test)]
mod tests;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use calcit_core::{
  builtins::{self, RegisteredProcDescriptor, RegisteredProcPlatform, RegisteredProcStability, proc_tags},
  calcit::{Calcit, CalcitErr, CalcitErrKind, CalcitTypeAnnotation, ProcTypeSignature},
  call_stack::CallStackList,
  runner,
};
use colored::Colorize;

pub use async_lifecycle::{drain_async_events, exit_when_async_cleared};
pub use async_runtime::{init_async_runtime, shutdown_requested};
pub use dylib::{blocking_dylib_edn_fn, call_dylib_edn, call_dylib_edn_fn, try_call_dylib_edn, try_call_dylib_edn_fn};
pub use metrics::FfiMetricsReportOnDrop;
pub use output::{
  CapturedMacroDiagnostic, MacroDiagnosticCaptureGuard, set_program_output_silenced, set_stdout_to_stderr, stderr_println,
  stdout_println, take_captured_macro_diagnostics,
};
pub use trace::set_trace_ffi;
pub use wasm_host_bridge::{
  CALCIT_WASM_HOST_DYLIB_ENV, install_wasi_component_host_bridge_for_program, install_wasi_component_host_bridge_for_snapshot,
};

static CTRL_C_CALLBACK_PENDING: AtomicBool = AtomicBool::new(false);
type CtrlCCallback = (Arc<Calcit>, Arc<CallStackList>);
static CTRL_C_CALLBACK: Mutex<Option<CtrlCCallback>> = Mutex::new(None);
static PLATFORM_APIS_INJECTED: AtomicBool = AtomicBool::new(false);

fn run_pending_ctrl_c_callback() -> Result<(), String> {
  if !CTRL_C_CALLBACK_PENDING.swap(false, Ordering::AcqRel) {
    return Ok(());
  }
  let callback = CTRL_C_CALLBACK
    .lock()
    .map_err(|_| "Ctrl-C callback lock is poisoned".to_owned())?
    .clone();
  let Some((callback, stack)) = callback else {
    return Ok(());
  };
  let Calcit::Fn { info, .. } = callback.as_ref() else {
    return Err("registered Ctrl-C callback is not a function".to_owned());
  };
  runner::run_fn_during_shutdown(&[], info, &stack)
    .map(|_| ())
    .map_err(|error| format!("Ctrl-C callback failed: {}", error.msg))
}

#[allow(dead_code)]
pub fn inject_platform_apis() {
  if PLATFORM_APIS_INJECTED.swap(true, Ordering::Relaxed) {
    return;
  }
  builtins::register_import_proc_with_descriptor(
    "&call-dylib-edn",
    call_dylib_edn,
    RegisteredProcDescriptor {
      arity_min: 2,
      arity_max: None,
      platforms: vec![RegisteredProcPlatform::Native],
      stability: RegisteredProcStability::Public,
      docs_hint: Some(Arc::from("Fix: use native runtime and pass (lib-name method ...args).")),
      callback_last: false,
      tags: proc_tags(["interop", "io"]),
      ..Default::default()
    },
  );
  let try_dylib_signature = ProcTypeSignature {
    arg_types: vec![
      Arc::new(CalcitTypeAnnotation::String),
      Arc::new(CalcitTypeAnnotation::String),
      Arc::new(CalcitTypeAnnotation::Variadic(calcit_core::calcit::DYNAMIC_TYPE.clone())),
    ],
    return_type: Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Result"),
      Arc::new(vec![
        calcit_core::calcit::DYNAMIC_TYPE.clone(),
        Arc::new(CalcitTypeAnnotation::String),
      ]),
    )),
  };
  builtins::register_import_proc_with_descriptor(
    "&try-call-dylib-edn",
    try_call_dylib_edn,
    RegisteredProcDescriptor {
      arity_min: 2,
      arity_max: None,
      platforms: vec![RegisteredProcPlatform::Native],
      stability: RegisteredProcStability::Public,
      docs_hint: Some(Arc::from("Fix: use native runtime and pass (lib-name method ...args).")),
      callback_last: false,
      type_signature: Some(try_dylib_signature),
      tags: proc_tags(["interop", "io"]),
    },
  );
  let log_io = proc_tags(["log", "io"]);
  let log_signature = ProcTypeSignature {
    arg_types: vec![Arc::new(CalcitTypeAnnotation::Variadic(calcit_core::calcit::DYNAMIC_TYPE.clone()))],
    return_type: Arc::new(CalcitTypeAnnotation::Unit),
  };
  builtins::register_import_proc_with_descriptor(
    "echo",
    stdout_println,
    RegisteredProcDescriptor {
      tags: log_io.clone(),
      type_signature: Some(log_signature.clone()),
      ..Default::default()
    },
  );
  builtins::register_import_proc_with_descriptor(
    "println",
    stdout_println,
    RegisteredProcDescriptor {
      tags: log_io.clone(),
      type_signature: Some(log_signature.clone()),
      ..Default::default()
    },
  );
  builtins::register_import_proc_with_descriptor(
    "eprintln",
    stderr_println,
    RegisteredProcDescriptor {
      tags: log_io,
      type_signature: Some(log_signature),
      ..Default::default()
    },
  );
  let native_async_capability_type = Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("calcit.core/NativeAsyncCapability"),
    Arc::new(vec![]),
  ));
  let async_dylib_signature = ProcTypeSignature {
    arg_types: vec![
      Arc::new(CalcitTypeAnnotation::String),
      Arc::new(CalcitTypeAnnotation::String),
      Arc::new(CalcitTypeAnnotation::Variadic(calcit_core::calcit::DYNAMIC_TYPE.clone())),
    ],
    return_type: native_async_capability_type.clone(),
  };
  let try_async_dylib_signature = ProcTypeSignature {
    arg_types: vec![
      Arc::new(CalcitTypeAnnotation::String),
      Arc::new(CalcitTypeAnnotation::String),
      Arc::new(CalcitTypeAnnotation::Variadic(calcit_core::calcit::DYNAMIC_TYPE.clone())),
    ],
    return_type: Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Result"),
      Arc::new(vec![native_async_capability_type, Arc::new(CalcitTypeAnnotation::String)]),
    )),
  };
  builtins::register_import_proc_with_descriptor(
    "&call-dylib-edn-fn",
    call_dylib_edn_fn,
    RegisteredProcDescriptor {
      arity_min: 3,
      arity_max: None,
      platforms: vec![RegisteredProcPlatform::Native],
      stability: RegisteredProcStability::Public,
      docs_hint: Some(Arc::from("Fix: use native runtime and put callback fn as last argument.")),
      callback_last: true,
      type_signature: Some(async_dylib_signature),
      tags: proc_tags(["interop", "io"]),
    },
  );
  builtins::register_import_proc_with_descriptor(
    "&try-call-dylib-edn-fn",
    try_call_dylib_edn_fn,
    RegisteredProcDescriptor {
      arity_min: 3,
      arity_max: None,
      platforms: vec![RegisteredProcPlatform::Native],
      stability: RegisteredProcStability::Public,
      docs_hint: Some(Arc::from("Fix: use native runtime and put callback fn as last argument.")),
      callback_last: true,
      type_signature: Some(try_async_dylib_signature),
      tags: proc_tags(["interop", "io"]),
    },
  );
  builtins::register_import_proc_with_descriptor(
    "&blocking-dylib-edn-fn",
    blocking_dylib_edn_fn,
    RegisteredProcDescriptor {
      arity_min: 3,
      arity_max: None,
      platforms: vec![RegisteredProcPlatform::Native],
      stability: RegisteredProcStability::Public,
      docs_hint: Some(Arc::from("Fix: use native runtime and put callback fn as last argument.")),
      callback_last: true,
      tags: proc_tags(["interop", "io"]),
      ..Default::default()
    },
  );
  for (name, proc, arity_min, arity_max) in [
    (
      "&ffi-response-resolve",
      async_runtime::ffi_response_resolve as calcit_core::builtins::FnType,
      2,
      Some(2),
    ),
    (
      "&ffi-response-reject",
      async_runtime::ffi_response_reject as calcit_core::builtins::FnType,
      2,
      Some(2),
    ),
    (
      "&ffi-task-cancel",
      async_runtime::ffi_task_cancel as calcit_core::builtins::FnType,
      1,
      Some(2),
    ),
  ] {
    builtins::register_import_proc_with_descriptor(
      name,
      proc,
      RegisteredProcDescriptor {
        arity_min,
        arity_max,
        platforms: vec![RegisteredProcPlatform::Native],
        stability: RegisteredProcStability::Public,
        docs_hint: Some(Arc::from("Fix: use a capability received from native async FFI.")),
        callback_last: false,
        tags: proc_tags(["interop", "io"]),
        type_signature: Some(ProcTypeSignature {
          arg_types: vec![calcit_core::calcit::DYNAMIC_TYPE.clone(), calcit_core::calcit::DYNAMIC_TYPE.clone()],
          return_type: Arc::new(CalcitTypeAnnotation::Unit),
        }),
      },
    );
  }
  builtins::register_import_proc_with_descriptor(
    "async-sleep",
    builtins::meta::async_sleep,
    RegisteredProcDescriptor {
      tags: proc_tags(["io"]),
      ..Default::default()
    },
  );
  builtins::register_import_proc_with_descriptor(
    "on-control-c",
    on_ctrl_c,
    RegisteredProcDescriptor {
      tags: proc_tags(["control", "io"]),
      ..Default::default()
    },
  );

  if calcit_core::verbose_tool_output() {
    eprintln!("{}", "registered platform APIs".dimmed());
  }
}

/// need to put it here since the crate does not compile for dylib
pub fn on_ctrl_c(xs: Vec<Calcit>, call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
  if xs.len() == 1 {
    if !matches!(&xs[0], Calcit::Fn { .. }) {
      return CalcitErr::err_str(
        CalcitErrKind::Type,
        format!("on-control-c expected a callback function, got: {}", xs[0]),
      );
    }
    *CTRL_C_CALLBACK
      .lock()
      .map_err(|_| CalcitErr::use_str(CalcitErrKind::Unexpected, "Ctrl-C callback lock is poisoned"))? =
      Some((Arc::new(xs[0].to_owned()), Arc::new(call_stack.to_owned())));
    Ok(Calcit::Nil)
  } else {
    CalcitErr::err_str(CalcitErrKind::Arity, format!("on-control-c expected a callback function {xs:?}"))
  }
}
