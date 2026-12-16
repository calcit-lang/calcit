use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use calcit_core::{
  calcit::{Calcit, CalcitErrKind},
  call_stack::CallStackList,
  wasm::ffi_abi::{
    ASYNC_RESPONSE_REJECT, ASYNC_RESPONSE_RESOLVE, ASYNC_TASK_FLAG_REQUIRES_RESPONSE, ASYNC_TASK_FLAG_SERIAL_EVENTS, FfiAsyncEventKind,
    FfiAsyncHandle, FfiAsyncHandleKind, FfiAsyncHandleRegistry, FfiBuffer, async_status,
  },
  wasm::ffi_async::FfiAsyncEventQueue,
};
use cirru_edn::{Edn, EdnAnyRef};

use super::async_lifecycle::{
  decode_async_emit, decode_async_failure, dispatch_native_async_event, shutdown_native_async_runtime, validate_async_completion,
};
use super::async_runtime::{
  NativeAsyncCapability, NativeAsyncResource, NativeAsyncResponse, NativeAsyncResponseIndex, NativeAsyncRuntime, NativeAsyncTask,
  NativeAsyncTaskControl, NativeAsyncTaskState, NativeBlockingTask, async_capability, begin_async_task_cancel, encode_async_value,
  encode_blocking_callback_value, enqueue_native_async_event, expire_async_responses, ffi_response_reject, ffi_response_resolve,
  ffi_task_cancel, resolve_async_response_with,
};
use super::dylib::{
  c_safe_migration_error, free_blocking_host_buffer, invoke_native_blocking, resolve_native_blocking_task, store_blocking_host_buffer,
  try_call_dylib_edn, try_call_dylib_edn_fn,
};
use super::metrics::native_async_metrics_json;

type RecordedResponse = (u64, u64, u32, Vec<u8>);
static RESPONSE_EVENTS: Mutex<Vec<RecordedResponse>> = Mutex::new(Vec::new());

#[test]
fn opaque_async_payload_is_rejected_before_task_or_response_runtime_access() {
  let raw = async_capability(FfiAsyncHandle::from_raw(7), FfiAsyncHandleKind::Stream);
  let response = async_capability(FfiAsyncHandle::from_raw(8), FfiAsyncHandleKind::Response);
  let stack = CallStackList::default();
  for result in [
    ffi_task_cancel(vec![raw.clone(), raw.clone()], &stack),
    ffi_response_resolve(vec![response.clone(), raw.clone()], &stack),
    ffi_response_reject(vec![response, raw], &stack),
  ] {
    assert_eq!(
      result.expect_err("payload must fail before capability state lookup").msg,
      "failed to encode async FFI value: AnyRef is not serializable at $"
    );
  }
  assert_eq!(encode_async_value(&Calcit::Unit).expect("async Unit"), b"&unit");
  assert_eq!(
    encode_blocking_callback_value(&Calcit::Unit).expect("ignored blocking Unit"),
    b"\ndo nil\n"
  );
}

#[test]
fn missing_c_safe_symbols_report_migration_without_rust_symbol_probes() {
  for (kind, protocol, expected) in [
    ("synchronous", "buffer protocol v1", "`read_calcit_ffi_v1`"),
    ("callback", "async protocol v1", "`serve_calcit_ffi_async_v1`"),
    ("blocking", "blocking protocol v1", "`paint_calcit_ffi_blocking_v1`"),
  ] {
    let error = c_safe_migration_error(kind, protocol, "fixture.so", "demo", expected);
    assert!(error.msg.contains(protocol), "error: {}", error.msg);
    assert!(error.msg.contains(expected), "error: {}", error.msg);
    assert!(
      error.msg.contains("legacy Rust-ABI fallback has been removed"),
      "error: {}",
      error.msg
    );
    assert!(!error.msg.contains("abi_version"), "error: {}", error.msg);
    assert!(!error.msg.contains("edn_version"), "error: {}", error.msg);
  }
}

unsafe extern "C" fn record_response(
  context: u64,
  response_handle: u64,
  outcome: u32,
  payload_ptr: *const u8,
  payload_len: usize,
) -> i32 {
  let payload = if payload_len == 0 {
    vec![]
  } else {
    // SAFETY: test callers pass a readable payload for this synchronous call.
    unsafe { std::slice::from_raw_parts(payload_ptr, payload_len) }.to_vec()
  };
  RESPONSE_EVENTS
    .lock()
    .expect("response event lock")
    .push((context, response_handle, outcome, payload));
  async_status::OK
}

unsafe extern "C" fn record_shutdown_cancel(context: u64, _task_handle: u64, reason_ptr: *const u8, reason_len: usize) -> i32 {
  if context == 0 || reason_ptr.is_null() {
    return async_status::INVALID_PAYLOAD;
  }
  let reason = unsafe { std::slice::from_raw_parts(reason_ptr, reason_len) };
  if reason != b"{} (:code :host-shutdown)" {
    return async_status::INVALID_PAYLOAD;
  }
  // SAFETY: shutdown tests pass a live AtomicUsize address and invoke the
  // cancellation callback synchronously before the counter is dropped.
  unsafe { &*(context as *const AtomicUsize) }.fetch_add(1, Ordering::Relaxed);
  async_status::OK
}

unsafe extern "C" fn complete_shutdown_cancel(context: u64, task_handle: u64, _reason_ptr: *const u8, _reason_len: usize) -> i32 {
  // SAFETY: this test passes a live host-thread runtime address as context
  // and invokes cancellation synchronously before that runtime is dropped.
  let runtime = unsafe { &*(context as *const NativeAsyncRuntime) };
  match runtime.queue.enqueue(
    &runtime.registry,
    FfiAsyncHandle::from_raw(task_handle),
    None,
    FfiAsyncEventKind::Complete,
    b"&unit".to_vec(),
  ) {
    Ok(_) => async_status::OK,
    Err(error) => error.status_code(),
  }
}

fn test_task() -> NativeAsyncResource {
  NativeAsyncResource::Task(NativeAsyncTask {
    callback: Calcit::Nil,
    stack: Arc::new(CallStackList::default()),
    lib_name: "fixture".to_owned(),
    method: "server".to_owned(),
    control: Arc::new(Mutex::new(NativeAsyncTaskState::default())),
    blocking: None,
    started_at: Instant::now(),
  })
}

fn test_runtime(capacity: usize) -> NativeAsyncRuntime {
  NativeAsyncRuntime {
    registry: FfiAsyncHandleRegistry::new(),
    queue: FfiAsyncEventQueue::new(capacity).expect("create host queue"),
    responses: Mutex::new(NativeAsyncResponseIndex::default()),
    completed_metrics: Mutex::new(BTreeMap::new()),
  }
}

#[test]
fn task_cancel_purges_queued_emits_but_still_accepts_terminal() {
  let runtime = test_runtime(4);
  let handle = runtime
    .registry
    .register_with_flags(FfiAsyncHandleKind::Stream, ASYNC_TASK_FLAG_SERIAL_EVENTS, test_task())
    .expect("register cancellable task");
  let emit = b"([] |queued-before-cancel)";
  assert_eq!(
    unsafe {
      enqueue_native_async_event(
        &runtime,
        handle.raw(),
        handle.raw(),
        FfiAsyncEventKind::Emit as u32,
        FfiAsyncHandle::INVALID.raw(),
        emit.as_ptr(),
        emit.len(),
      )
    },
    async_status::OK
  );
  assert_eq!(runtime.queue.len(), Ok(1));

  let terminal = b"&unit";
  assert_eq!(
    unsafe {
      enqueue_native_async_event(
        &runtime,
        handle.raw(),
        handle.raw(),
        FfiAsyncEventKind::Complete as u32,
        FfiAsyncHandle::INVALID.raw(),
        terminal.as_ptr(),
        terminal.len(),
      )
    },
    async_status::OK
  );

  assert_eq!(begin_async_task_cancel(&runtime, handle), Ok(1));
  assert_eq!(runtime.queue.len(), Ok(1));
  assert_eq!(
    unsafe {
      enqueue_native_async_event(
        &runtime,
        handle.raw(),
        handle.raw(),
        FfiAsyncEventKind::Emit as u32,
        FfiAsyncHandle::INVALID.raw(),
        emit.as_ptr(),
        emit.len(),
      )
    },
    async_status::HANDLE_CLOSING
  );

  let report = runtime
    .queue
    .drain(&runtime.registry, 4, |event| dispatch_native_async_event(&runtime, event))
    .expect("drain terminal after cancel");
  assert_eq!(report.delivered, 1);
  assert!(report.lifecycle_failures.is_empty());
  assert_eq!(report.finished.len(), 1);
}

fn blocking_test_task_with_callback(callback: Calcit) -> (NativeAsyncResource, NativeBlockingTask) {
  let blocking = NativeBlockingTask {
    owner_thread: thread::current().id(),
    buffers: Arc::new(Mutex::new(HashMap::new())),
    failures: Arc::new(Mutex::new(vec![])),
  };
  (
    NativeAsyncResource::Task(NativeAsyncTask {
      callback,
      stack: Arc::new(CallStackList::default()),
      lib_name: "fixture".to_owned(),
      method: "blocking".to_owned(),
      control: Arc::new(Mutex::new(NativeAsyncTaskState::default())),
      blocking: Some(blocking.clone()),
      started_at: Instant::now(),
    }),
    blocking,
  )
}

fn blocking_test_task() -> (NativeAsyncResource, NativeBlockingTask) {
  blocking_test_task_with_callback(Calcit::Nil)
}

fn constant_callback(value: &str) -> Calcit {
  constant_callback_value(Calcit::Str(Arc::from(value)))
}

fn constant_callback_value(value: Calcit) -> Calcit {
  Calcit::Fn {
    id: Arc::from("blocking-fixture-callback"),
    info: Arc::new(calcit_core::calcit::CalcitFn {
      name: Arc::from("blocking-fixture-callback"),
      def_ns: Arc::from("tests.ffi"),
      def_ref: None,
      usage: calcit_core::calcit::CalcitFnUsageMeta::default(),
      scope: Arc::new(calcit_core::calcit::CalcitScope::default()),
      args: Arc::new(calcit_core::calcit::CalcitFnArgs::Args(vec![])),
      call_shape: calcit_core::calcit::CalcitFnCallShape::fixed(0),
      body: vec![value],
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      return_type: calcit_core::calcit::DYNAMIC_TYPE.clone(),
      arg_types: vec![],
      rest_type: None,
    }),
  }
}

fn register_test_response(runtime: &NativeAsyncRuntime, owner: FfiAsyncHandle, context: u64, deadline: Instant) -> FfiAsyncHandle {
  let response = NativeAsyncResponse {
    owner_task: owner,
    context,
    deadline,
    resolve: record_response,
  };
  let handle = runtime
    .registry
    .register_for_active_owner(owner, FfiAsyncHandleKind::Response, NativeAsyncResource::Response(response))
    .expect("register response");
  runtime
    .responses
    .lock()
    .expect("response index")
    .insert(handle, response)
    .expect("index response");
  handle
}

#[test]
fn blocking_host_buffers_require_exact_metadata_and_free_once() {
  let (_, blocking) = blocking_test_task();
  let mut output = FfiBuffer::empty();
  store_blocking_host_buffer(&blocking, b"|callback-result".to_vec(), &mut output).expect("store host buffer");
  assert_eq!(blocking.buffers.lock().expect("host buffers").len(), 1);

  let forged = FfiBuffer {
    ptr: output.ptr,
    len: output.len - 1,
    cap: output.cap,
  };
  assert_eq!(free_blocking_host_buffer(&blocking, forged), Err(async_status::INVALID_PAYLOAD));
  assert_eq!(blocking.buffers.lock().expect("host buffers").len(), 1);
  assert_eq!(free_blocking_host_buffer(&blocking, output), Ok(()));
  assert_eq!(free_blocking_host_buffer(&blocking, output), Err(async_status::INVALID_PAYLOAD));
}

#[test]
fn blocking_callback_runs_inline_and_returns_host_owned_edn() {
  let runtime = test_runtime(4);
  let (task, blocking) = blocking_test_task_with_callback(constant_callback("ok"));
  let handle = runtime
    .registry
    .register_with_flags(FfiAsyncHandleKind::OneShot, ASYNC_TASK_FLAG_SERIAL_EVENTS, task)
    .expect("register blocking task");
  let payload = b"[]";
  let mut output = FfiBuffer::empty();
  assert_eq!(
    unsafe { invoke_native_blocking(&runtime, handle.raw(), handle.raw(), payload.as_ptr(), payload.len(), &mut output) },
    async_status::OK
  );
  let output_bytes = unsafe { std::slice::from_raw_parts(output.ptr.cast_const(), output.len) };
  let output_edn = cirru_edn::parse(std::str::from_utf8(output_bytes).expect("callback UTF-8")).expect("callback EDN");
  assert_eq!(output_edn, Edn::str("ok"));
  assert_eq!(free_blocking_host_buffer(&blocking, output), Ok(()));
  assert_eq!(runtime.registry.state(handle).expect("blocking state").next_sequence, 2);

  assert_eq!(runtime.registry.finish(handle), Ok(()));
  let mut late_output = FfiBuffer::empty();
  assert_eq!(
    unsafe {
      invoke_native_blocking(
        &runtime,
        handle.raw(),
        handle.raw(),
        payload.as_ptr(),
        payload.len(),
        &mut late_output,
      )
    },
    async_status::HANDLE_FINISHED
  );
  assert!(late_output.ptr.is_null());
  assert!(matches!(runtime.registry.release(handle), Ok(NativeAsyncResource::Task(_))));
}

#[test]
fn blocking_unit_callback_uses_edn_nil_transport() {
  let runtime = test_runtime(4);
  let (task, blocking) = blocking_test_task_with_callback(constant_callback_value(Calcit::Unit));
  let handle = runtime
    .registry
    .register_with_flags(FfiAsyncHandleKind::OneShot, ASYNC_TASK_FLAG_SERIAL_EVENTS, task)
    .expect("register blocking task");
  let payload = b"[]";
  let mut output = FfiBuffer::empty();
  assert_eq!(
    unsafe { invoke_native_blocking(&runtime, handle.raw(), handle.raw(), payload.as_ptr(), payload.len(), &mut output) },
    async_status::OK
  );
  let output_bytes = unsafe { std::slice::from_raw_parts(output.ptr.cast_const(), output.len) };
  assert_eq!(
    cirru_edn::parse(std::str::from_utf8(output_bytes).expect("callback UTF-8")).expect("callback EDN"),
    Edn::Nil
  );
  assert_eq!(free_blocking_host_buffer(&blocking, output), Ok(()));
}

#[test]
fn blocking_opaque_callback_result_reports_error_and_releases_its_buffer() {
  let runtime = test_runtime(4);
  let opaque = Calcit::AnyRef(EdnAnyRef::new(7usize));
  let (task, blocking) = blocking_test_task_with_callback(constant_callback_value(opaque));
  let handle = runtime
    .registry
    .register_with_flags(FfiAsyncHandleKind::OneShot, ASYNC_TASK_FLAG_SERIAL_EVENTS, task)
    .expect("register blocking task");
  let payload = b"[]";
  let mut output = FfiBuffer::empty();
  assert_eq!(
    unsafe { invoke_native_blocking(&runtime, handle.raw(), handle.raw(), payload.as_ptr(), payload.len(), &mut output) },
    async_status::CALLBACK_ERROR
  );
  let output_bytes = unsafe { std::slice::from_raw_parts(output.ptr.cast_const(), output.len) };
  let message = std::str::from_utf8(output_bytes).expect("error UTF-8");
  assert_eq!(
    message,
    "failed to encode blocking callback result: failed to encode async FFI value: AnyRef is not serializable at $"
  );
  assert_eq!(blocking.failures.lock().expect("callback failures").as_slice(), [message]);
  assert_eq!(free_blocking_host_buffer(&blocking, output), Ok(()));
  assert!(blocking.buffers.lock().expect("host buffers").is_empty());
  runtime.registry.finish(handle).expect("finish blocking task");
  assert!(matches!(runtime.registry.release(handle), Ok(NativeAsyncResource::Task(_))));
  assert_eq!(runtime.registry.pending_count(), Ok(0));
}

#[test]
fn blocking_task_rejects_callback_dispatch_from_a_foreign_thread() {
  let runtime = Arc::new(test_runtime(4));
  let (task, blocking) = blocking_test_task();
  let handle = runtime
    .registry
    .register_with_flags(FfiAsyncHandleKind::OneShot, ASYNC_TASK_FLAG_SERIAL_EVENTS, task)
    .expect("register blocking task");
  assert!(resolve_native_blocking_task(&runtime, handle.raw(), handle.raw()).is_ok());

  let foreign_runtime = Arc::clone(&runtime);
  let status = thread::spawn(move || {
    resolve_native_blocking_task(&foreign_runtime, handle.raw(), handle.raw())
      .err()
      .expect("foreign thread must fail")
  })
  .join()
  .expect("foreign thread");
  assert_eq!(status, async_status::WRONG_THREAD);
  assert_eq!(
    blocking.failures.lock().expect("blocking failures").as_slice(),
    ["blocking FFI callback was invoked from a foreign thread"]
  );
}

#[test]
fn blocking_explicit_finish_is_exactly_once_and_prevents_late_callbacks() {
  let runtime = test_runtime(4);
  let (task, _) = blocking_test_task();
  let handle = runtime
    .registry
    .register_with_flags(FfiAsyncHandleKind::OneShot, ASYNC_TASK_FLAG_SERIAL_EVENTS, task)
    .expect("register blocking task");
  assert_eq!(runtime.registry.finish(handle), Ok(()));
  assert_eq!(
    runtime.registry.finish(handle),
    Err(calcit_core::wasm::ffi_abi::FfiAsyncHandleError::HandleFinished)
  );
  assert_eq!(
    runtime.registry.next_event_sequence(handle),
    Err(calcit_core::wasm::ffi_abi::FfiAsyncHandleError::HandleFinished)
  );
  assert!(matches!(runtime.registry.release(handle), Ok(NativeAsyncResource::Task(_))));
}

#[test]
fn foreign_producer_enters_through_c_payload_boundary_and_host_drains_completion() {
  let runtime = Arc::new(test_runtime(4));
  let handle = runtime
    .registry
    .register_with_flags(FfiAsyncHandleKind::Stream, ASYNC_TASK_FLAG_SERIAL_EVENTS, test_task())
    .expect("register fixture task");

  let producer_runtime = Arc::clone(&runtime);
  let producer = thread::spawn(move || {
    let payload = b"&unit";
    // SAFETY: the payload is readable for the duration of the call.
    unsafe {
      enqueue_native_async_event(
        &producer_runtime,
        handle.raw(),
        handle.raw(),
        FfiAsyncEventKind::Complete as u32,
        FfiAsyncHandle::INVALID.raw(),
        payload.as_ptr(),
        payload.len(),
      )
    }
  });
  assert_eq!(producer.join().expect("producer thread"), async_status::OK);

  let report = runtime
    .queue
    .drain(&runtime.registry, 4, |event| dispatch_native_async_event(&runtime, event))
    .expect("host-thread drain");
  assert_eq!(report.dequeued, 1);
  assert_eq!(report.delivered, 1);
  assert_eq!(report.finished.len(), 1);
  assert_eq!(report.finished[0].task_handle, handle.raw());
  assert!(report.callback_failures.is_empty());
  assert!(report.lifecycle_failures.is_empty());
}

#[test]
fn async_payload_decoders_require_list_unit_and_structured_failure() {
  let args = decode_async_emit(b"[] 1 |two").expect("decode emit list");
  assert_eq!(args.len(), 2);
  assert!(decode_async_emit(b"{} (:not-a-list true)").is_err());
  assert_eq!(validate_async_completion(b"  &unit\n"), Ok(()));
  assert!(validate_async_completion(b"nil").is_err());
  assert_eq!(
    decode_async_failure(b"{} (:code :closed)").expect("decode failure"),
    "{} $ :code :closed"
  );
}

#[test]
fn expired_response_is_rejected_once_and_released() {
  const CONTEXT: u64 = 101;
  let runtime = test_runtime(4);
  let owner = runtime
    .registry
    .register_with_flags(
      FfiAsyncHandleKind::Server,
      ASYNC_TASK_FLAG_SERIAL_EVENTS | ASYNC_TASK_FLAG_REQUIRES_RESPONSE,
      test_task(),
    )
    .expect("register server");
  let response = register_test_response(&runtime, owner, CONTEXT, Instant::now() - Duration::from_millis(1));

  expire_async_responses(&runtime).expect("expire responses");
  assert_eq!(
    runtime.registry.state(response),
    Err(calcit_core::wasm::ffi_abi::FfiAsyncHandleError::StaleHandle)
  );
  let events: Vec<RecordedResponse> = RESPONSE_EVENTS
    .lock()
    .expect("response events")
    .iter()
    .filter(|(context, ..)| *context == CONTEXT)
    .cloned()
    .collect();
  assert_eq!(
    events,
    vec![(CONTEXT, response.raw(), ASYNC_RESPONSE_REJECT, b"{} (:code :timeout)".to_vec())]
  );
  let metrics: serde_json::Value =
    serde_json::from_str(&native_async_metrics_json(&runtime).expect("metrics JSON")).expect("valid metrics JSON");
  assert_eq!(metrics["totals"]["deadlineTimeoutTotal"], 1);
  assert_eq!(metrics["modules"][0]["module"], "fixture");
  assert_eq!(metrics["modules"][0]["method"], "server");
}

#[test]
fn response_resolution_is_exactly_once_and_rejects_stale_reuse() {
  const CONTEXT: u64 = 202;
  let runtime = test_runtime(4);
  let owner = runtime
    .registry
    .register(FfiAsyncHandleKind::Server, test_task())
    .expect("register server");
  let response = register_test_response(&runtime, owner, CONTEXT, Instant::now() + Duration::from_secs(1));
  let capability = NativeAsyncCapability {
    handle: response,
    kind: FfiAsyncHandleKind::Response,
  };

  resolve_async_response_with(&runtime, capability, ASYNC_RESPONSE_RESOLVE, b"|ok").expect("resolve response");
  let error =
    resolve_async_response_with(&runtime, capability, ASYNC_RESPONSE_RESOLVE, b"|late").expect_err("stale response must fail");
  assert!(error.contains("stale"), "error: {error}");
  let events: Vec<RecordedResponse> = RESPONSE_EVENTS
    .lock()
    .expect("response events")
    .iter()
    .filter(|(context, ..)| *context == CONTEXT)
    .cloned()
    .collect();
  assert_eq!(events, vec![(CONTEXT, response.raw(), ASYNC_RESPONSE_RESOLVE, b"|ok".to_vec())]);
}

#[test]
fn concurrent_response_resolution_invokes_module_exactly_once() {
  const CONTEXT: u64 = 303;
  let runtime = Arc::new(test_runtime(4));
  let owner = runtime
    .registry
    .register(FfiAsyncHandleKind::Server, test_task())
    .expect("register server");
  let response = register_test_response(&runtime, owner, CONTEXT, Instant::now() + Duration::from_secs(1));
  let capability = NativeAsyncCapability {
    handle: response,
    kind: FfiAsyncHandleKind::Response,
  };
  let barrier = Arc::new(std::sync::Barrier::new(3));
  let mut workers = vec![];
  for payload in [b"|first".as_slice(), b"|second".as_slice()] {
    let runtime = Arc::clone(&runtime);
    let barrier = Arc::clone(&barrier);
    workers.push(thread::spawn(move || {
      barrier.wait();
      resolve_async_response_with(&runtime, capability, ASYNC_RESPONSE_RESOLVE, payload)
    }));
  }
  barrier.wait();
  let outcomes: Vec<Result<(), String>> = workers
    .into_iter()
    .map(|worker| worker.join().expect("response resolver thread"))
    .collect();

  assert_eq!(outcomes.iter().filter(|outcome| outcome.is_ok()).count(), 1);
  let events: Vec<RecordedResponse> = RESPONSE_EVENTS
    .lock()
    .expect("response events")
    .iter()
    .filter(|(context, ..)| *context == CONTEXT)
    .cloned()
    .collect();
  assert_eq!(events.len(), 1);
  assert_eq!(events[0].1, response.raw());
  assert_eq!(events[0].2, ASYNC_RESPONSE_RESOLVE);
}

#[test]
fn queued_response_expiry_skips_request_without_finishing_server() {
  const CONTEXT: u64 = 404;
  let runtime = test_runtime(4);
  let owner = runtime
    .registry
    .register_with_flags(
      FfiAsyncHandleKind::Server,
      ASYNC_TASK_FLAG_SERIAL_EVENTS | ASYNC_TASK_FLAG_REQUIRES_RESPONSE,
      test_task(),
    )
    .expect("register server");
  let response = register_test_response(&runtime, owner, CONTEXT, Instant::now() + Duration::from_millis(1));
  let request = b"[] |request";
  assert_eq!(
    unsafe {
      enqueue_native_async_event(
        &runtime,
        owner.raw(),
        owner.raw(),
        FfiAsyncEventKind::Emit as u32,
        response.raw(),
        request.as_ptr(),
        request.len(),
      )
    },
    async_status::OK
  );
  thread::sleep(Duration::from_millis(5));
  expire_async_responses(&runtime).expect("expire queued response");
  let complete = b"&unit";
  assert_eq!(
    unsafe {
      enqueue_native_async_event(
        &runtime,
        owner.raw(),
        owner.raw(),
        FfiAsyncEventKind::Complete as u32,
        FfiAsyncHandle::INVALID.raw(),
        complete.as_ptr(),
        complete.len(),
      )
    },
    async_status::OK
  );

  let report = runtime
    .queue
    .drain(&runtime.registry, 4, |event| dispatch_native_async_event(&runtime, event))
    .expect("drain queued expiry and completion");
  assert_eq!(report.dequeued, 2);
  assert_eq!(report.delivered, 2);
  assert_eq!(report.finished.len(), 1);
  assert!(report.callback_failures.is_empty());
  assert!(report.lifecycle_failures.is_empty());
  let events: Vec<RecordedResponse> = RESPONSE_EVENTS
    .lock()
    .expect("response events")
    .iter()
    .filter(|(context, ..)| *context == CONTEXT)
    .cloned()
    .collect();
  assert_eq!(events.len(), 1);
  assert_eq!(events[0].2, ASYNC_RESPONSE_REJECT);
}

#[test]
fn response_handle_must_belong_to_the_enqueuing_server() {
  let runtime = test_runtime(4);
  let first = runtime
    .registry
    .register_with_flags(
      FfiAsyncHandleKind::Server,
      ASYNC_TASK_FLAG_SERIAL_EVENTS | ASYNC_TASK_FLAG_REQUIRES_RESPONSE,
      test_task(),
    )
    .expect("register first server");
  let second = runtime
    .registry
    .register_with_flags(
      FfiAsyncHandleKind::Server,
      ASYNC_TASK_FLAG_SERIAL_EVENTS | ASYNC_TASK_FLAG_REQUIRES_RESPONSE,
      test_task(),
    )
    .expect("register second server");
  let response = register_test_response(&runtime, first, 0, Instant::now() + Duration::from_secs(1));
  let payload = b"[] |request";

  assert_eq!(
    unsafe {
      enqueue_native_async_event(
        &runtime,
        second.raw(),
        second.raw(),
        FfiAsyncEventKind::Emit as u32,
        response.raw(),
        payload.as_ptr(),
        payload.len(),
      )
    },
    async_status::INVALID_HANDLE
  );
  assert_eq!(runtime.queue.len(), Ok(0));

  assert_eq!(
    unsafe {
      enqueue_native_async_event(
        &runtime,
        first.raw(),
        second.raw(),
        FfiAsyncEventKind::Emit as u32,
        FfiAsyncHandle::INVALID.raw(),
        payload.as_ptr(),
        payload.len(),
      )
    },
    async_status::INVALID_HANDLE
  );
}

#[test]
fn runtime_shutdown_cancels_tasks_rejects_responses_and_force_cleans_after_grace() {
  const RESPONSE_CONTEXT: u64 = 808;
  let shutdown_cancels = AtomicUsize::new(0);
  let runtime = test_runtime(4);
  let task = test_task();
  let NativeAsyncResource::Task(task_state) = &task else {
    unreachable!("test task is a task resource");
  };
  task_state.control.lock().expect("task control").control = Some(NativeAsyncTaskControl {
    context: (&shutdown_cancels as *const AtomicUsize) as u64,
    cancel: record_shutdown_cancel,
  });
  let owner = runtime
    .registry
    .register_with_flags(
      FfiAsyncHandleKind::Server,
      ASYNC_TASK_FLAG_SERIAL_EVENTS | ASYNC_TASK_FLAG_REQUIRES_RESPONSE,
      task,
    )
    .expect("register shutdown server");
  let response = register_test_response(&runtime, owner, RESPONSE_CONTEXT, Instant::now() + Duration::from_secs(1));

  assert_eq!(
    shutdown_native_async_runtime(&runtime, Duration::ZERO, false, true).expect("shutdown runtime"),
    1
  );
  assert_eq!(shutdown_cancels.load(Ordering::Relaxed), 1);
  assert_eq!(
    runtime.registry.state(owner),
    Err(calcit_core::wasm::ffi_abi::FfiAsyncHandleError::StaleHandle)
  );
  assert_eq!(
    runtime.registry.state(response),
    Err(calcit_core::wasm::ffi_abi::FfiAsyncHandleError::StaleHandle)
  );
  assert_eq!(runtime.registry.pending_count(), Ok(0));
  assert_eq!(runtime.queue.task_metrics(owner), Ok(None));
  assert!(!runtime.queue.wait_for_event(Duration::ZERO).expect("closed queue"));
  assert_eq!(
    runtime.registry.register(FfiAsyncHandleKind::Stream, test_task()),
    Err(calcit_core::wasm::ffi_abi::FfiAsyncHandleError::HostClosing)
  );
  let responses: Vec<RecordedResponse> = RESPONSE_EVENTS
    .lock()
    .expect("response events")
    .iter()
    .filter(|(context, ..)| *context == RESPONSE_CONTEXT)
    .cloned()
    .collect();
  assert_eq!(
    responses,
    vec![(
      RESPONSE_CONTEXT,
      response.raw(),
      ASYNC_RESPONSE_REJECT,
      b"{} (:code :host-shutdown)".to_vec()
    )]
  );
  let metrics: serde_json::Value =
    serde_json::from_str(&native_async_metrics_json(&runtime).expect("metrics JSON")).expect("valid metrics JSON");
  assert_eq!(metrics["totals"]["activeTasks"], 0);
  assert_eq!(metrics["totals"]["completedTasks"], 1);
  assert_eq!(metrics["totals"]["cancelRequestedTotal"], 1);
  assert_eq!(metrics["totals"]["cancelSucceededTotal"], 1);
  assert_eq!(metrics["totals"]["cancelFailedTotal"], 0);
}

#[test]
fn runtime_shutdown_drains_cooperative_terminal_before_deadline() {
  let runtime = test_runtime(4);
  let task = test_task();
  let NativeAsyncResource::Task(task_state) = &task else {
    unreachable!("test task is a task resource");
  };
  task_state.control.lock().expect("task control").control = Some(NativeAsyncTaskControl {
    context: (&runtime as *const NativeAsyncRuntime) as u64,
    cancel: complete_shutdown_cancel,
  });
  let owner = runtime
    .registry
    .register_with_flags(FfiAsyncHandleKind::Stream, ASYNC_TASK_FLAG_SERIAL_EVENTS, task)
    .expect("register cooperative stream");

  assert_eq!(
    shutdown_native_async_runtime(&runtime, Duration::from_millis(50), false, true).expect("shutdown runtime"),
    0
  );
  assert_eq!(
    runtime.registry.state(owner),
    Err(calcit_core::wasm::ffi_abi::FfiAsyncHandleError::StaleHandle)
  );
  assert_eq!(runtime.registry.pending_count(), Ok(0));
  assert!(runtime.queue.is_empty().expect("empty shutdown queue"));
  assert_eq!(runtime.queue.task_metrics(owner), Ok(None));
}

#[test]
fn runtime_shutdown_drain_failure_respects_execution_mode_after_cleanup() {
  for fail_on_error in [false, true] {
    let runtime = test_runtime(4);
    let handle = runtime
      .registry
      .register_with_flags(FfiAsyncHandleKind::Stream, ASYNC_TASK_FLAG_SERIAL_EVENTS, test_task())
      .expect("register shutdown task");
    let payload = b"{} (:code :shutdown-mode-failure)";
    // SAFETY: the registered task and payload remain live during enqueue.
    assert_eq!(
      unsafe {
        enqueue_native_async_event(
          &runtime,
          handle.raw(),
          handle.raw(),
          FfiAsyncEventKind::Fail as u32,
          FfiAsyncHandle::INVALID.raw(),
          payload.as_ptr(),
          payload.len(),
        )
      },
      async_status::OK
    );

    let result = shutdown_native_async_runtime(&runtime, Duration::ZERO, false, fail_on_error);
    if fail_on_error {
      assert!(
        result
          .expect_err("once mode reports drain failure")
          .contains("shutdown-mode-failure")
      );
    } else {
      assert_eq!(result, Ok(0), "watch mode retains successful cleanup");
    }
    assert_eq!(runtime.registry.pending_count(), Ok(0));
    assert_eq!(
      runtime.registry.state(handle),
      Err(calcit_core::wasm::ffi_abi::FfiAsyncHandleError::StaleHandle)
    );
    assert!(runtime.queue.is_empty().expect("empty shutdown queue"));
    assert!(!runtime.queue.wait_for_event(Duration::ZERO).expect("closed shutdown queue"));
  }
}

#[test]
fn runtime_shutdown_does_not_cancel_an_already_closing_task_twice() {
  let shutdown_cancels = AtomicUsize::new(0);
  let runtime = test_runtime(4);
  let task = test_task();
  let NativeAsyncResource::Task(task_state) = &task else {
    unreachable!("test task is a task resource");
  };
  task_state.control.lock().expect("task control").control = Some(NativeAsyncTaskControl {
    context: (&shutdown_cancels as *const AtomicUsize) as u64,
    cancel: record_shutdown_cancel,
  });
  let owner = runtime
    .registry
    .register_with_flags(FfiAsyncHandleKind::Stream, ASYNC_TASK_FLAG_SERIAL_EVENTS, task)
    .expect("register closing stream");
  runtime.registry.begin_close(owner).expect("begin explicit close");

  assert_eq!(
    shutdown_native_async_runtime(&runtime, Duration::ZERO, false, true).expect("shutdown runtime"),
    1
  );
  assert_eq!(shutdown_cancels.load(Ordering::Relaxed), 0);
  assert_eq!(
    runtime.registry.state(owner),
    Err(calcit_core::wasm::ffi_abi::FfiAsyncHandleError::StaleHandle)
  );
}

#[test]
fn try_call_dylib_edn_wraps_runtime_failures_and_preserves_contract_errors() {
  use calcit_core::calcit::{CORE_NS, CalcitEnumDef, CalcitList, CalcitStructDef, CalcitStructValue, CalcitTypeAnnotation};
  use calcit_core::program::{PROGRAM_CODE_DATA, ProgramDefEntry, ProgramFileData, lock_program_test_state};
  use cirru_edn::EdnTag;

  let _global_guard = crate::GLOBAL_TEST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
  let _guard = lock_program_test_state();
  let result_prototype = CalcitStructValue {
    struct_ref: Arc::new(CalcitStructDef {
      field_defaults: Default::default(),
      definition_ref: None,
      name: EdnTag::new("Result"),
      fields: Arc::new(vec![EdnTag::new("err"), EdnTag::new("ok")]),
      declaration_fields: None,
      field_types: Arc::new(vec![
        Arc::new(CalcitTypeAnnotation::Dynamic),
        Arc::new(CalcitTypeAnnotation::Dynamic),
      ]),
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      impls: vec![],
    }),
    values: Arc::from([
      Calcit::List(Arc::new(CalcitList::Vector(vec![Calcit::Number(0.0)]))),
      Calcit::List(Arc::new(CalcitList::Vector(vec![Calcit::Number(0.0)]))),
    ]),
  };
  let result_enum = Arc::new(CalcitEnumDef::from_struct(result_prototype).expect("result enum"));
  let prev_core = {
    let mut prgm = PROGRAM_CODE_DATA.write().expect("seed Result enum");
    let prev = prgm.get(CORE_NS).cloned();
    let entry = prgm.entry(Arc::from(CORE_NS)).or_insert_with(|| ProgramFileData {
      import_map: HashMap::new(),
      defs: HashMap::new(),
    });
    entry.defs.entry(Arc::from("Result")).or_insert(ProgramDefEntry {
      tags: Default::default(),
      code: Calcit::EnumDef(result_enum),
      schema: calcit_core::calcit::DYNAMIC_TYPE.clone(),
      doc: Arc::from(""),
      examples: vec![],
      ffi: None,
    });
    prev
  };

  let stack = CallStackList::default();
  let missing_res = try_call_dylib_edn(
    vec![Calcit::new_str("/nonexistent/libcalcit_missing.dylib"), Calcit::new_str("paste")],
    &stack,
  )
  .expect("missing dylib converts to Result :err");
  let Calcit::Enum(enum_val) = missing_res else {
    panic!("expected Result enum, got: {missing_res}");
  };
  assert_eq!(*enum_val.tag, Calcit::tag("err"));
  assert_eq!(enum_val.extra.len(), 1);
  let Calcit::Str(msg) = &enum_val.extra[0] else {
    panic!("expected string err payload, got: {:?}", enum_val.extra);
  };
  assert!(msg.contains("failed to load dylib"), "unexpected msg: {msg}");

  let missing_fn_res = try_call_dylib_edn_fn(
    vec![
      Calcit::new_str("/nonexistent/libcalcit_missing.dylib"),
      Calcit::new_str("watch"),
      constant_callback_value(Calcit::Unit),
    ],
    &stack,
  )
  .expect("missing callback dylib converts to Result :err");
  let Calcit::Enum(fn_enum_val) = missing_fn_res else {
    panic!("expected Result enum, got: {missing_fn_res}");
  };
  assert_eq!(*fn_enum_val.tag, Calcit::tag("err"));
  let Calcit::Str(fn_msg) = &fn_enum_val.extra[0] else {
    panic!("expected string err payload, got: {:?}", fn_enum_val.extra);
  };
  assert!(fn_msg.contains("failed to load dylib"), "unexpected msg: {fn_msg}");

  // Contract errors must remain immediate CalcitErr rather than Result :err.
  let arity_err = try_call_dylib_edn(vec![Calcit::new_str("lib")], &stack).expect_err("bad arity");
  assert_eq!(arity_err.kind, CalcitErrKind::Arity);
  assert!(arity_err.msg.contains("at least 2 arguments"), "{}", arity_err.msg);

  let bad_lib = try_call_dylib_edn(vec![Calcit::Number(1.0), Calcit::new_str("m")], &stack).expect_err("non-str lib");
  assert_eq!(bad_lib.kind, CalcitErrKind::Type);

  let bad_method = try_call_dylib_edn(vec![Calcit::new_str("lib"), Calcit::Number(1.0)], &stack).expect_err("non-str method");
  assert_eq!(bad_method.kind, CalcitErrKind::Type);

  let fn_arity_err = try_call_dylib_edn_fn(vec![Calcit::new_str("lib"), Calcit::new_str("m")], &stack).expect_err("bad fn arity");
  assert_eq!(fn_arity_err.kind, CalcitErrKind::Arity);
  assert!(fn_arity_err.msg.contains("at least 3 arguments"), "{}", fn_arity_err.msg);

  let bad_cb =
    try_call_dylib_edn_fn(vec![Calcit::new_str("lib"), Calcit::new_str("m"), Calcit::Nil], &stack).expect_err("non-Fn callback");
  assert_eq!(bad_cb.kind, CalcitErrKind::Type);

  let mut prgm = PROGRAM_CODE_DATA.write().expect("restore core state");
  if let Some(prev) = prev_core {
    prgm.insert(Arc::from(CORE_NS), prev);
  } else {
    prgm.remove(CORE_NS);
  }
}
