use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::thread;
use std::time::Instant;

use calcit_core::{
  calcit::{Calcit, CalcitErr, CalcitErrKind},
  call_stack::{CallStackList, display_stack},
  data::edn::{calcit_to_edn, edn_to_calcit},
  runner::{self, track},
  wasm::ffi_abi::{
    ASYNC_TASK_FLAG_SERIAL_EVENTS, FfiAsyncHandle, FfiAsyncHandleKind, FfiAsyncLifecycle, FfiAsyncTaskDescriptor, FfiBlockingHostV1,
    FfiBuffer, async_status,
  },
  wasm::ffi_async::{FfiAsyncTaskQueueMetrics, copy_async_payload},
};
use cirru_edn::Edn;

use super::async_lifecycle::decode_async_emit;
use super::async_runtime::{
  NativeAsyncResource, NativeAsyncRuntime, NativeAsyncTask, NativeAsyncTaskState, NativeBlockingTask, async_capability,
  async_host_table, discard_owned_responses, encode_blocking_callback_value, native_async_runtime,
};
use super::metrics::{archive_task_metrics, format_task_queue_metrics};
use super::trace::{format_edn_args_for_trace, resolve_trace_path, trace_ffi, trace_ffi_event, trace_ffi_resource_event};

/// lazily cache dylibs, in case Linux drops memory of libraries
static DYLIBS: LazyLock<Mutex<HashMap<String, Arc<libloading::Library>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// load dylib, cache it
fn load_dylib(lib_name: &str) -> Result<Arc<libloading::Library>, CalcitErr> {
  let mut dylibs = DYLIBS
    .lock()
    .map_err(|_| CalcitErr::use_str(CalcitErrKind::Unexpected, "failed to lock dylib cache"))?;
  if let Some(lib) = dylibs.get(lib_name) {
    trace_ffi!("reuse-dylib", "lib={lib_name} resolved={}", resolve_trace_path(lib_name));
    return Ok(Arc::clone(lib));
  }
  trace_ffi!("load-dylib", "lib={lib_name} resolved={}", resolve_trace_path(lib_name));
  let lib = unsafe { libloading::Library::new(lib_name) }
    .map_err(|e| CalcitErr::use_str(CalcitErrKind::Unexpected, format!("failed to load dylib `{lib_name}`: {e}")))?;
  let lib = Arc::new(lib);
  dylibs.insert(lib_name.to_owned(), lib.to_owned());
  Ok(lib)
}

pub(super) fn c_safe_migration_error(kind: &str, protocol: &str, lib_name: &str, method: &str, expected: &str) -> CalcitErr {
  CalcitErr::use_str(
    CalcitErrKind::Unexpected,
    format!(
      "FFI {kind} method `{method}` in `{lib_name}` does not provide C-safe {protocol}. Expected {expected}; the legacy Rust-ABI fallback has been removed. Upgrade and rebuild the native module."
    ),
  )
}

fn parse_dylib_str_arg(val: &Calcit, proc_name: &str, what: &str) -> Result<String, CalcitErr> {
  if let Calcit::Str(s) = val {
    Ok((**s).to_owned())
  } else {
    Err(CalcitErr::use_str(
      CalcitErrKind::Type,
      format!("{proc_name} expected {what}, got: {val}"),
    ))
  }
}

fn parse_dylib_callback_args(xs: Vec<Calcit>, proc_name: &str) -> Result<(String, String, Vec<Edn>, Calcit), CalcitErr> {
  if xs.len() < 3 {
    return Err(CalcitErr::use_str(
      CalcitErrKind::Arity,
      format!("{proc_name} expected >3 arguments, got: {xs:?}"),
    ));
  }
  let lib_name = parse_dylib_str_arg(&xs[0], proc_name, "a lib_name")?;
  let method = parse_dylib_str_arg(&xs[1], proc_name, "a method name")?;
  let mut ys: Vec<Edn> = Vec::with_capacity(xs.len() - 2);
  let callback = xs[xs.len() - 1].to_owned();
  let size = xs.len();
  for (idx, v) in xs.iter().enumerate() {
    if idx > 1 && idx < size - 1 {
      ys.push(calcit_to_edn(v)?);
    }
  }
  if !matches!(callback, Calcit::Fn { .. }) {
    return Err(CalcitErr::use_str(
      CalcitErrKind::Type,
      format!("expected last argument to be callback fn, got: {callback}"),
    ));
  }
  Ok((lib_name, method, ys, callback))
}

fn blocking_host_table(task_handle: FfiAsyncHandle) -> FfiBlockingHostV1 {
  FfiBlockingHostV1::new(
    task_handle.raw(),
    native_blocking_invoke,
    native_blocking_finish,
    native_blocking_free_buffer,
  )
}

pub(super) fn resolve_native_blocking_task(
  runtime: &NativeAsyncRuntime,
  context: u64,
  task_handle: u64,
) -> Result<(FfiAsyncHandle, NativeAsyncTask, NativeBlockingTask), i32> {
  let handle = FfiAsyncHandle::from_raw(task_handle);
  let task = match runtime.registry.clone_value(handle) {
    Ok(NativeAsyncResource::Task(task)) => task,
    Ok(NativeAsyncResource::Response(_)) => return Err(async_status::INVALID_HANDLE),
    Err(error) => return Err(error.status_code()),
  };
  let Some(blocking) = task.blocking.clone() else {
    return Err(async_status::INVALID_HANDLE);
  };
  if context != task_handle {
    record_blocking_failure(&blocking, "blocking FFI host context does not own this task");
    return Err(async_status::INVALID_HANDLE);
  }
  if blocking.owner_thread != thread::current().id() {
    record_blocking_failure(&blocking, "blocking FFI callback was invoked from a foreign thread");
    return Err(async_status::WRONG_THREAD);
  }
  Ok((handle, task, blocking))
}

fn record_blocking_failure(blocking: &NativeBlockingTask, message: impl Into<String>) {
  if let Ok(mut failures) = blocking.failures.lock() {
    failures.push(message.into());
  }
}

pub(super) fn store_blocking_host_buffer(blocking: &NativeBlockingTask, bytes: Vec<u8>, out: *mut FfiBuffer) -> Result<(), i32> {
  if out.is_null() || bytes.is_empty() {
    return Err(async_status::INVALID_PAYLOAD);
  }
  let mut bytes = bytes.into_boxed_slice();
  let ptr = bytes.as_mut_ptr();
  let len = bytes.len();
  let key = ptr as usize;
  let mut buffers = blocking.buffers.lock().map_err(|_| async_status::INTERNAL_ERROR)?;
  if buffers.insert(key, bytes).is_some() {
    return Err(async_status::INTERNAL_ERROR);
  }
  // SAFETY: the C caller provides a writable output descriptor for this
  // synchronous host call. Ownership of the bytes remains in `buffers`.
  unsafe { out.write(FfiBuffer { ptr, len, cap: len }) };
  Ok(())
}

pub(super) fn free_blocking_host_buffer(blocking: &NativeBlockingTask, buffer: FfiBuffer) -> Result<(), i32> {
  if buffer.ptr.is_null() || buffer.len == 0 || buffer.cap != buffer.len {
    return Err(async_status::INVALID_PAYLOAD);
  }
  let key = buffer.ptr as usize;
  let mut buffers = blocking.buffers.lock().map_err(|_| async_status::INTERNAL_ERROR)?;
  let Some(bytes) = buffers.remove(&key) else {
    return Err(async_status::INVALID_PAYLOAD);
  };
  if bytes.len() != buffer.len {
    buffers.insert(key, bytes);
    return Err(async_status::INVALID_PAYLOAD);
  }
  Ok(())
}

unsafe extern "C" fn native_blocking_invoke(
  context: u64,
  task_handle: u64,
  payload_ptr: *const u8,
  payload_len: usize,
  out: *mut FfiBuffer,
) -> i32 {
  std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
    let Ok(runtime) = native_async_runtime() else {
      return async_status::HOST_CLOSING;
    };
    // SAFETY: forwarded from the C entry point's documented pointer contract.
    unsafe { invoke_native_blocking(runtime, context, task_handle, payload_ptr, payload_len, out) }
  }))
  .unwrap_or(async_status::INTERNAL_ERROR)
}

pub(super) unsafe fn invoke_native_blocking(
  runtime: &NativeAsyncRuntime,
  context: u64,
  task_handle: u64,
  payload_ptr: *const u8,
  payload_len: usize,
  out: *mut FfiBuffer,
) -> i32 {
  if out.is_null() {
    return async_status::INVALID_PAYLOAD;
  }
  // SAFETY: validated non-null above; initialize before any fallible work so
  // a rejected call never exposes uninitialized host memory.
  unsafe { out.write(FfiBuffer::empty()) };
  let (handle, task, blocking) = match resolve_native_blocking_task(runtime, context, task_handle) {
    Ok(task) => task,
    Err(status) => return status,
  };
  // SAFETY: the caller promises a readable payload for this synchronous call.
  let payload = match unsafe { copy_async_payload(payload_ptr, payload_len) } {
    Ok(payload) => payload,
    Err(error) => {
      record_blocking_failure(&blocking, error.to_string());
      return error.status_code();
    }
  };
  let args = match decode_async_emit(&payload) {
    Ok(args) => args,
    Err(error) => {
      record_blocking_failure(&blocking, error);
      return async_status::INVALID_PAYLOAD;
    }
  };
  let sequence = match runtime.registry.next_event_sequence(handle) {
    Ok(sequence) => sequence,
    Err(error) => {
      record_blocking_failure(&blocking, error.to_string());
      return error.status_code();
    }
  };
  let Calcit::Fn { info, .. } = &task.callback else {
    return async_status::INVALID_HANDLE;
  };
  trace_ffi_event(
    "blocking-callback-in-v1",
    format!(
      "lib={} symbol={} task={} sequence={} argc={}",
      task.lib_name,
      task.method,
      handle.raw(),
      sequence,
      args.len()
    ),
  );
  match runner::run_fn(&args, info, &task.stack) {
    Ok(ret) => match encode_blocking_callback_value(&ret) {
      Ok(output) => match store_blocking_host_buffer(&blocking, output, out) {
        Ok(()) => async_status::OK,
        Err(status) => status,
      },
      Err(error) => {
        let message = format!("failed to encode blocking callback result: {}", error.msg);
        record_blocking_failure(&blocking, message.clone());
        match store_blocking_host_buffer(&blocking, message.into_bytes(), out) {
          Ok(()) => async_status::CALLBACK_ERROR,
          Err(status) => status,
        }
      }
    },
    Err(error) => {
      let _ = display_stack(
        &format!("[Error] blocking FFI callback failed: {}", error.msg),
        &error.stack,
        error.location.as_ref(),
      );
      let message = format!("Calcit callback failed: {}", error.msg);
      record_blocking_failure(&blocking, message.clone());
      match store_blocking_host_buffer(&blocking, message.into_bytes(), out) {
        Ok(()) => async_status::CALLBACK_ERROR,
        Err(status) => status,
      }
    }
  }
}

unsafe extern "C" fn native_blocking_finish(context: u64, task_handle: u64) -> i32 {
  std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
    let Ok(runtime) = native_async_runtime() else {
      return async_status::HOST_CLOSING;
    };
    let (handle, _, blocking) = match resolve_native_blocking_task(runtime, context, task_handle) {
      Ok(task) => task,
      Err(status) => return status,
    };
    match runtime.registry.finish(handle) {
      Ok(()) => async_status::OK,
      Err(error) => {
        record_blocking_failure(&blocking, error.to_string());
        error.status_code()
      }
    }
  }))
  .unwrap_or(async_status::INTERNAL_ERROR)
}

unsafe extern "C" fn native_blocking_free_buffer(context: u64, task_handle: u64, buffer: FfiBuffer) -> i32 {
  std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
    let Ok(runtime) = native_async_runtime() else {
      return async_status::HOST_CLOSING;
    };
    let (_, _, blocking) = match resolve_native_blocking_task(runtime, context, task_handle) {
      Ok(task) => task,
      Err(status) => return status,
    };
    match free_blocking_host_buffer(&blocking, buffer) {
      Ok(()) => async_status::OK,
      Err(status) => {
        record_blocking_failure(&blocking, format!("blocking FFI rejected host buffer free with status {status}"));
        status
      }
    }
  }))
  .unwrap_or(async_status::INTERNAL_ERROR)
}

// &call-dylib-edn
pub fn call_dylib_edn(xs: Vec<Calcit>, _call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
  if xs.len() < 2 {
    return CalcitErr::err_str(CalcitErrKind::Arity, format!("&call-dylib-edn expected >2 arguments, got: {xs:?}"));
  }
  let lib_name = parse_dylib_str_arg(&xs[0], "&call-dylib-edn", "a lib_name")?;
  let method = parse_dylib_str_arg(&xs[1], "&call-dylib-edn", "a method name")?;
  let mut ys: Vec<Edn> = Vec::with_capacity(xs.len());
  for v in xs.into_iter().skip(2) {
    ys.push(calcit_to_edn(&v)?);
  }

  trace_ffi!(
    "call",
    "lib={lib_name} resolved={} symbol={method} argc={} args={}",
    resolve_trace_path(&lib_name),
    ys.len(),
    format_edn_args_for_trace(&ys)
  );

  let lib = load_dylib(&lib_name)?;
  match calcit_core::wasm::ffi_abi::try_call_buffer(&lib, &lib_name, &method, ys, Some(trace_ffi_resource_event))
    .map_err(|error| CalcitErr::use_str(CalcitErrKind::Unexpected, error))?
  {
    Some(ret) => {
      trace_ffi!(
        "return-buffer",
        "lib={lib_name} symbol={method}_calcit_ffi_v1 ret={}",
        format_edn_args_for_trace(std::slice::from_ref(&ret))
      );
      Ok(edn_to_calcit(&ret, &Calcit::Nil))
    }
    None => {
      let symbol = calcit_core::wasm::ffi_abi::buffer_method_symbol(&method);
      trace_ffi_event("buffer-required", format!("lib={lib_name} symbol={symbol} missing=true"));
      Err(c_safe_migration_error(
        "synchronous",
        "buffer protocol v1",
        &lib_name,
        &method,
        &format!("`calcit_ffi_buffer_version`, `{symbol}`, and `calcit_ffi_buffer_free`"),
      ))
    }
  }
}

fn wrap_dylib_result(outcome: Result<Calcit, CalcitErr>) -> Result<Calcit, CalcitErr> {
  match outcome {
    Ok(value) => calcit_core::builtins::core_enum_value("Result", "ok", vec![value]),
    Err(failure) => calcit_core::builtins::core_enum_value("Result", "err", vec![Calcit::Str(Arc::from(failure.msg))]),
  }
}

/// Result-returning wrapper over `&call-dylib-edn` that converts runtime dylib/FFI failures into `Result :err`.
pub fn try_call_dylib_edn(xs: Vec<Calcit>, call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
  if xs.len() < 2 {
    return CalcitErr::err_str(
      CalcitErrKind::Arity,
      format!("&try-call-dylib-edn expected at least 2 arguments, got: {xs:?}"),
    );
  }
  parse_dylib_str_arg(&xs[0], "&try-call-dylib-edn", "a lib_name")?;
  parse_dylib_str_arg(&xs[1], "&try-call-dylib-edn", "a method name")?;
  wrap_dylib_result(call_dylib_edn(xs, call_stack))
}

fn try_start_async_callback_v1(
  lib: &libloading::Library,
  lib_name: &str,
  method: &str,
  args: Vec<Edn>,
  callback: Calcit,
  call_stack: &CallStackList,
) -> Result<Option<Calcit>, CalcitErr> {
  let Some(start) = calcit_core::wasm::ffi_abi::lookup_async_start(lib, lib_name, method)
    .map_err(|error| CalcitErr::use_str(CalcitErrKind::Unexpected, error))?
  else {
    return Ok(None);
  };
  let runtime = native_async_runtime().map_err(|error| CalcitErr::use_str(CalcitErrKind::Unexpected, error))?;
  let request =
    calcit_core::wasm::ffi_abi::encode_buffer_request(args).map_err(|error| CalcitErr::use_str(CalcitErrKind::Unexpected, error))?;
  let task = NativeAsyncTask {
    callback,
    stack: Arc::new(call_stack.to_owned()),
    lib_name: lib_name.to_owned(),
    method: method.to_owned(),
    control: Arc::new(Mutex::new(NativeAsyncTaskState::default())),
    blocking: None,
    started_at: Instant::now(),
  };
  let handle = runtime
    .registry
    .register_with_flags(
      FfiAsyncHandleKind::Stream,
      ASYNC_TASK_FLAG_SERIAL_EVENTS,
      NativeAsyncResource::Task(task),
    )
    .map_err(|error| CalcitErr::use_str(CalcitErrKind::Unexpected, error.to_string()))?;
  let descriptor = FfiAsyncTaskDescriptor::new(handle.raw(), FfiAsyncHandleKind::Stream as u32, ASYNC_TASK_FLAG_SERIAL_EVENTS);
  let host = async_host_table(handle);

  track::track_task_add();
  trace_ffi_event(
    "async-start",
    format!(
      "lib={lib_name} symbol={} task={} request_bytes={} pending={}",
      calcit_core::wasm::ffi_abi::async_method_symbol(method),
      handle.raw(),
      request.len(),
      track::count_pending_tasks()
    ),
  );
  let status = unsafe { start(request.as_ptr(), request.len(), &descriptor, &host) };
  if status == async_status::OK {
    let state = runtime
      .registry
      .state(handle)
      .map_err(|error| CalcitErr::use_str(CalcitErrKind::Unexpected, error.to_string()))?;
    let NativeAsyncResource::Task(task) = runtime
      .registry
      .clone_value(handle)
      .map_err(|error| CalcitErr::use_str(CalcitErrKind::Unexpected, error.to_string()))?
    else {
      return CalcitErr::err_str(CalcitErrKind::Unexpected, "async FFI start replaced its task resource").map(Some);
    };
    let cancellable = task
      .control
      .lock()
      .map_err(|_| CalcitErr::use_str(CalcitErrKind::Unexpected, "async FFI task control lock is poisoned"))?
      .control
      .is_some();
    return Ok(Some(if cancellable {
      async_capability(handle, state.kind)
    } else {
      Calcit::Unit
    }));
  }

  let _ = runtime.registry.begin_close(handle);
  let purged = runtime.queue.discard_handle_events(handle).unwrap_or(0);
  let discarded_responses = discard_owned_responses(runtime, handle).unwrap_or(0);
  let _ = runtime.registry.finish(handle);
  let metrics = runtime.queue.take_task_metrics(handle).ok().flatten().unwrap_or_default();
  if let Ok(NativeAsyncResource::Task(released_task)) = runtime.registry.release(handle)
    && let Err(error) = archive_task_metrics(runtime, &released_task, metrics)
  {
    eprintln!("[Warn] {error}");
  }
  track::track_task_release();
  trace_ffi_event(
    "async-start-failed",
    format!(
      "lib={lib_name} symbol={} task={} status={status} purged={purged} discarded_responses={discarded_responses} {} pending={}",
      calcit_core::wasm::ffi_abi::async_method_symbol(method),
      handle.raw(),
      format_task_queue_metrics(metrics),
      track::count_pending_tasks()
    ),
  );
  CalcitErr::err_str(
    CalcitErrKind::Unexpected,
    format!(
      "FFI async method `{}` in `{lib_name}` failed to start with status {status}",
      calcit_core::wasm::ffi_abi::async_method_symbol(method)
    ),
  )
  .map(Some)
}

/// pass callback function to FFI function, so it can call multiple times
/// currently for HTTP servers
pub fn call_dylib_edn_fn(xs: Vec<Calcit>, call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
  let (lib_name, method, ys, callback) = parse_dylib_callback_args(xs, "&call-dylib-edn-fn")?;

  trace_ffi!(
    "spawn-callback",
    "lib={lib_name} resolved={} symbol={method} argc={} args={}",
    resolve_trace_path(&lib_name),
    ys.len(),
    format_edn_args_for_trace(&ys)
  );

  let lib = load_dylib(&lib_name)?;
  if let Some(result) = try_start_async_callback_v1(&lib, &lib_name, &method, ys, callback, call_stack)? {
    return Ok(result);
  }
  let symbol = calcit_core::wasm::ffi_abi::async_method_symbol(&method);
  trace_ffi_event("async-required", format!("lib={lib_name} symbol={symbol} missing=true"));
  Err(c_safe_migration_error(
    "callback",
    "async protocol v1",
    &lib_name,
    &method,
    &format!("`calcit_ffi_async_version` and `{symbol}`"),
  ))
}

/// Result-returning wrapper over `&call-dylib-edn-fn` that converts runtime dylib/FFI failures into `Result :err`.
pub fn try_call_dylib_edn_fn(xs: Vec<Calcit>, call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
  if xs.len() < 3 {
    return CalcitErr::err_str(
      CalcitErrKind::Arity,
      format!("&try-call-dylib-edn-fn expected at least 3 arguments, got: {xs:?}"),
    );
  }
  parse_dylib_str_arg(&xs[0], "&try-call-dylib-edn-fn", "a lib_name")?;
  parse_dylib_str_arg(&xs[1], "&try-call-dylib-edn-fn", "a method name")?;
  if !matches!(xs.last(), Some(Calcit::Fn { .. })) {
    return CalcitErr::err_str(
      CalcitErrKind::Type,
      format!(
        "expected last argument to be callback fn, got: {}",
        xs.last().expect("checked len >= 3")
      ),
    );
  }
  wrap_dylib_result(call_dylib_edn_fn(xs, call_stack))
}

fn release_blocking_task(runtime: &NativeAsyncRuntime, handle: FfiAsyncHandle) -> Result<(usize, Vec<String>), String> {
  match runtime.registry.state(handle).map_err(|error| error.to_string())?.lifecycle {
    FfiAsyncLifecycle::Active | FfiAsyncLifecycle::Closing => {
      runtime.registry.finish(handle).map_err(|error| error.to_string())?;
    }
    FfiAsyncLifecycle::Finished => {}
  }
  let NativeAsyncResource::Task(task) = runtime.registry.release(handle).map_err(|error| error.to_string())? else {
    return Err("blocking FFI handle released a response resource".to_owned());
  };
  archive_task_metrics(runtime, &task, FfiAsyncTaskQueueMetrics::default())?;
  let (leaked, failures) = match task.blocking {
    Some(blocking) => {
      let leaked = blocking
        .buffers
        .lock()
        .map_err(|_| "blocking FFI host buffer lock is poisoned".to_owned())?
        .len();
      let failures = blocking
        .failures
        .lock()
        .map_err(|_| "blocking FFI failure log lock is poisoned".to_owned())?
        .clone();
      (leaked, failures)
    }
    None => return Err("blocking FFI handle lost its blocking state".to_owned()),
  };
  track::track_task_release();
  trace_ffi_event(
    "blocking-task-release-v1",
    format!(
      "task={} leaked_buffers={leaked} pending={}",
      handle.raw(),
      track::count_pending_tasks()
    ),
  );
  Ok((leaked, failures))
}

fn try_call_blocking_v1(
  lib: &libloading::Library,
  lib_name: &str,
  method: &str,
  args: Vec<Edn>,
  callback: Calcit,
  call_stack: &CallStackList,
) -> Result<Option<Calcit>, CalcitErr> {
  let runtime = native_async_runtime().map_err(|error| CalcitErr::use_str(CalcitErrKind::Unexpected, error))?;
  let task = NativeAsyncTask {
    callback,
    stack: Arc::new(call_stack.to_owned()),
    lib_name: lib_name.to_owned(),
    method: method.to_owned(),
    control: Arc::new(Mutex::new(NativeAsyncTaskState::default())),
    blocking: Some(NativeBlockingTask {
      owner_thread: thread::current().id(),
      buffers: Arc::new(Mutex::new(HashMap::new())),
      failures: Arc::new(Mutex::new(vec![])),
    }),
    started_at: Instant::now(),
  };
  let handle = runtime
    .registry
    .register_with_flags(
      FfiAsyncHandleKind::OneShot,
      ASYNC_TASK_FLAG_SERIAL_EVENTS,
      NativeAsyncResource::Task(task),
    )
    .map_err(|error| CalcitErr::use_str(CalcitErrKind::Unexpected, error.to_string()))?;
  let descriptor = FfiAsyncTaskDescriptor::new(handle.raw(), FfiAsyncHandleKind::OneShot as u32, ASYNC_TASK_FLAG_SERIAL_EVENTS);
  let host = blocking_host_table(handle);
  track::track_task_add();
  trace_ffi_event(
    "blocking-call-v1",
    format!(
      "lib={lib_name} symbol={} task={} argc={} pending={}",
      calcit_core::wasm::ffi_abi::blocking_method_symbol(method),
      handle.raw(),
      args.len(),
      track::count_pending_tasks()
    ),
  );

  let outcome = calcit_core::wasm::ffi_abi::try_call_blocking(lib, lib_name, method, args, &descriptor, &host);
  let (leaked, mut failures) = release_blocking_task(runtime, handle)
    .map_err(|error| CalcitErr::use_str(CalcitErrKind::Unexpected, format!("blocking task cleanup failed: {error}")))?;
  let value = match outcome {
    Ok(value) => value,
    Err(error) => {
      failures.insert(0, error);
      None
    }
  };
  if leaked > 0 {
    failures.push(format!("leaked {leaked} host callback buffer(s)"));
  }
  if !failures.is_empty() {
    return Err(CalcitErr::use_str(
      CalcitErrKind::Unexpected,
      format!("FFI blocking method `{method}` in `{lib_name}` failed: {}", failures.join("; ")),
    ));
  }
  match value {
    None => Ok(None),
    Some(ret) => {
      trace_ffi_event(
        "blocking-return-v1",
        format!(
          "lib={lib_name} symbol={} ret={}",
          calcit_core::wasm::ffi_abi::blocking_method_symbol(method),
          format_edn_args_for_trace(std::slice::from_ref(&ret))
        ),
      );
      Ok(Some(Calcit::Nil))
    }
  }
}

/// Pass a callback to a C-safe FFI method while the dylib owns the host
/// thread. Missing C-safe protocol or method symbols are migration errors.
pub fn blocking_dylib_edn_fn(xs: Vec<Calcit>, call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
  let (lib_name, method, ys, callback) = parse_dylib_callback_args(xs, "&blocking-dylib-edn-fn")?;

  trace_ffi!(
    "blocking-call",
    "lib={lib_name} resolved={} symbol={method} argc={} args={}",
    resolve_trace_path(&lib_name),
    ys.len(),
    format_edn_args_for_trace(&ys)
  );

  let lib = load_dylib(&lib_name)?;
  let has_blocking_v1 = calcit_core::wasm::ffi_abi::has_blocking_method(&lib, &lib_name, &method)
    .map_err(|error| CalcitErr::use_str(CalcitErrKind::Unexpected, error))?;
  if has_blocking_v1 {
    return try_call_blocking_v1(&lib, &lib_name, &method, ys, callback, call_stack)?.ok_or_else(|| {
      CalcitErr::use_str(
        CalcitErrKind::Unexpected,
        format!("FFI blocking method `{method}` in `{lib_name}` disappeared after protocol lookup"),
      )
    });
  }
  let symbol = calcit_core::wasm::ffi_abi::blocking_method_symbol(&method);
  trace_ffi_event("blocking-required", format!("lib={lib_name} symbol={symbol} missing=true"));
  Err(c_safe_migration_error(
    "blocking",
    "blocking protocol v1",
    &lib_name,
    &method,
    &format!("`calcit_ffi_async_version`, `{symbol}`, and `calcit_ffi_buffer_free`"),
  ))
}
