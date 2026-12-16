use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use calcit_core::{
  calcit::{Calcit, CalcitErr, CalcitErrKind},
  call_stack::CallStackList,
  data::edn::calcit_to_edn,
  runner::track,
  wasm::ffi_abi::{
    ASYNC_RESPONSE_REJECT, ASYNC_RESPONSE_RESOLVE, ASYNC_TASK_FLAG_REQUIRES_RESPONSE, FfiAsyncEventKind, FfiAsyncHandle,
    FfiAsyncHandleKind, FfiAsyncHandleRegistry, FfiAsyncHostV1, FfiAsyncLifecycle, FfiAsyncResponseResolve, FfiAsyncTaskCancel,
    async_status,
  },
  wasm::ffi_async::{FfiAsyncEventQueue, copy_async_payload},
};
use cirru_edn::EdnAnyRef;

use super::CTRL_C_CALLBACK_PENDING;
use super::metrics::{
  NativeAsyncModuleQueueMetrics, NativeAsyncTaskOutcomes, archive_task_metrics, format_task_queue_metrics, update_task_outcomes,
};
use super::trace::trace_ffi_event;

const ASYNC_EVENT_QUEUE_CAPACITY: usize = 1024;
const ASYNC_EVENT_QUEUE_BYTE_CAPACITY: usize = 64 * 1024 * 1024;
const ASYNC_TERMINAL_EVENT_RESERVE: usize = 16;
const ASYNC_TERMINAL_BYTE_RESERVE: usize = 64 * 1024;
const MAX_ASYNC_RESPONSES_PER_TASK: usize = ASYNC_EVENT_QUEUE_CAPACITY;
const MAX_ASYNC_RESPONSE_TIMEOUT_MS: u64 = 24 * 60 * 60 * 1000;
pub(super) const ASYNC_SHUTDOWN_GRACE: Duration = Duration::from_secs(2);

#[derive(Clone)]
pub(super) struct NativeAsyncTask {
  pub(super) callback: Calcit,
  pub(super) stack: Arc<CallStackList>,
  pub(super) lib_name: String,
  pub(super) method: String,
  pub(super) control: Arc<Mutex<NativeAsyncTaskState>>,
  pub(super) blocking: Option<NativeBlockingTask>,
  pub(super) started_at: Instant,
}

#[derive(Clone)]
pub(super) struct NativeBlockingTask {
  pub(super) owner_thread: thread::ThreadId,
  pub(super) buffers: Arc<Mutex<HashMap<usize, Box<[u8]>>>>,
  pub(super) failures: Arc<Mutex<Vec<String>>>,
}

#[derive(Clone, Copy)]
pub(super) struct NativeAsyncTaskControl {
  pub(super) context: u64,
  pub(super) cancel: FfiAsyncTaskCancel,
}

#[derive(Default)]
pub(super) struct NativeAsyncTaskState {
  pub(super) control: Option<NativeAsyncTaskControl>,
  pub(super) outcomes: NativeAsyncTaskOutcomes,
}

#[derive(Clone, Copy)]
pub(super) struct NativeAsyncResponse {
  pub(super) owner_task: FfiAsyncHandle,
  pub(super) context: u64,
  pub(super) deadline: Instant,
  pub(super) resolve: FfiAsyncResponseResolve,
}

#[derive(Clone)]
pub(super) enum NativeAsyncResource {
  Task(NativeAsyncTask),
  Response(NativeAsyncResponse),
}

#[derive(Default)]
pub(super) struct NativeAsyncResponseIndex {
  deadlines: BTreeMap<Instant, HashSet<FfiAsyncHandle>>,
  responses: HashMap<FfiAsyncHandle, (FfiAsyncHandle, Instant)>,
  by_owner: HashMap<FfiAsyncHandle, HashSet<FfiAsyncHandle>>,
}

impl NativeAsyncResponseIndex {
  pub(super) fn insert(&mut self, handle: FfiAsyncHandle, response: NativeAsyncResponse) -> Result<(), ()> {
    let owner_responses = self.by_owner.entry(response.owner_task).or_default();
    if owner_responses.len() >= MAX_ASYNC_RESPONSES_PER_TASK {
      return Err(());
    }
    owner_responses.insert(handle);
    self.responses.insert(handle, (response.owner_task, response.deadline));
    self.deadlines.entry(response.deadline).or_default().insert(handle);
    Ok(())
  }

  pub(super) fn remove(&mut self, handle: FfiAsyncHandle) -> bool {
    let Some((owner, deadline)) = self.responses.remove(&handle) else {
      return false;
    };
    if let Some(deadline_responses) = self.deadlines.get_mut(&deadline) {
      deadline_responses.remove(&handle);
      if deadline_responses.is_empty() {
        self.deadlines.remove(&deadline);
      }
    }
    if let Some(owner_responses) = self.by_owner.get_mut(&owner) {
      owner_responses.remove(&handle);
      if owner_responses.is_empty() {
        self.by_owner.remove(&owner);
      }
    }
    true
  }

  pub(super) fn take_due(&mut self, now: Instant) -> Vec<FfiAsyncHandle> {
    let mut due = vec![];
    for (deadline, handles) in self.deadlines.extract_if(..=now, |_, _| true) {
      for handle in handles {
        let Some((owner, current)) = self.responses.remove(&handle) else {
          continue;
        };
        debug_assert_eq!(current, deadline);
        if let Some(owner_responses) = self.by_owner.get_mut(&owner) {
          owner_responses.remove(&handle);
          if owner_responses.is_empty() {
            self.by_owner.remove(&owner);
          }
        }
        due.push(handle);
      }
    }
    due
  }

  pub(super) fn take_owner(&mut self, owner: FfiAsyncHandle) -> Vec<FfiAsyncHandle> {
    let Some(handles) = self.by_owner.remove(&owner) else {
      return vec![];
    };
    for &handle in &handles {
      if let Some((_, deadline)) = self.responses.remove(&handle)
        && let Some(due) = self.deadlines.get_mut(&deadline)
      {
        due.remove(&handle);
        if due.is_empty() {
          self.deadlines.remove(&deadline);
        }
      }
    }
    handles.into_iter().collect()
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct NativeAsyncCapability {
  pub(super) handle: FfiAsyncHandle,
  pub(super) kind: FfiAsyncHandleKind,
}

pub(super) struct NativeAsyncRuntime {
  pub(super) registry: FfiAsyncHandleRegistry<NativeAsyncResource>,
  pub(super) queue: FfiAsyncEventQueue,
  pub(super) responses: Mutex<NativeAsyncResponseIndex>,
  pub(super) completed_metrics: Mutex<BTreeMap<(String, String), NativeAsyncModuleQueueMetrics>>,
}

pub(super) static NATIVE_ASYNC_RUNTIME: OnceLock<NativeAsyncRuntime> = OnceLock::new();

/// Bind the async queue to the CLI worker thread before any dylib can publish
/// work. Tests that only inject proc metadata do not initialize global runtime
/// state and therefore cannot accidentally claim host-thread ownership.
pub fn init_async_runtime() -> Result<(), String> {
  if NATIVE_ASYNC_RUNTIME.get().is_some() {
    return Ok(());
  }
  let runtime = NativeAsyncRuntime {
    registry: FfiAsyncHandleRegistry::new(),
    queue: FfiAsyncEventQueue::with_limits(calcit_core::wasm::ffi_async::FfiAsyncQueueLimits {
      event_capacity: ASYNC_EVENT_QUEUE_CAPACITY,
      byte_capacity: ASYNC_EVENT_QUEUE_BYTE_CAPACITY,
      terminal_event_reserve: ASYNC_TERMINAL_EVENT_RESERVE,
      terminal_byte_reserve: ASYNC_TERMINAL_BYTE_RESERVE,
    })
    .map_err(|error| error.to_string())?,
    responses: Mutex::new(NativeAsyncResponseIndex::default()),
    completed_metrics: Mutex::new(BTreeMap::new()),
  };
  NATIVE_ASYNC_RUNTIME
    .set(runtime)
    .map_err(|_| "async FFI runtime was initialized concurrently".to_owned())?;
  track::reset_shutdown();
  ctrlc::set_handler(|| {
    CTRL_C_CALLBACK_PENDING.store(true, Ordering::Release);
    track::request_shutdown();
  })
  .map_err(|error| format!("failed to install Calcit Ctrl-C handler: {error}"))
}

pub fn shutdown_requested() -> bool {
  track::shutdown_requested()
}

pub(super) fn native_async_runtime() -> Result<&'static NativeAsyncRuntime, String> {
  NATIVE_ASYNC_RUNTIME
    .get()
    .ok_or_else(|| "async FFI runtime is not initialized on the CLI worker thread".to_owned())
}

pub(super) fn async_host_table(task_handle: FfiAsyncHandle) -> FfiAsyncHostV1 {
  FfiAsyncHostV1::new(
    task_handle.raw(),
    native_async_enqueue,
    native_async_configure_task,
    native_async_open_response,
  )
}

unsafe extern "C" fn native_async_enqueue(
  context: u64,
  task_handle: u64,
  event_kind: u32,
  response_handle: u64,
  payload_ptr: *const u8,
  payload_len: usize,
) -> i32 {
  std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
    let Ok(runtime) = native_async_runtime() else {
      return async_status::HOST_CLOSING;
    };
    // SAFETY: the C caller promises that a non-empty payload remains readable
    // for this call. The helper validates length/null and copies immediately.
    unsafe { enqueue_native_async_event(runtime, context, task_handle, event_kind, response_handle, payload_ptr, payload_len) }
  }))
  .unwrap_or(async_status::INTERNAL_ERROR)
}

pub(super) unsafe fn enqueue_native_async_event(
  runtime: &NativeAsyncRuntime,
  context: u64,
  task_handle: u64,
  event_kind: u32,
  response_handle: u64,
  payload_ptr: *const u8,
  payload_len: usize,
) -> i32 {
  let kind = match FfiAsyncEventKind::try_from(event_kind) {
    Ok(kind) => kind,
    Err(error) => return error.status_code(),
  };
  // SAFETY: forwarded from the C entry point's documented pointer contract.
  let payload = match unsafe { copy_async_payload(payload_ptr, payload_len) } {
    Ok(payload) => payload,
    Err(error) => return error.status_code(),
  };
  let task_handle = FfiAsyncHandle::from_raw(task_handle);
  if context != task_handle.raw() {
    return async_status::INVALID_HANDLE;
  }
  if !matches!(runtime.registry.clone_value(task_handle), Ok(NativeAsyncResource::Task(_))) {
    return async_status::INVALID_HANDLE;
  }
  let response_handle = if response_handle == FfiAsyncHandle::INVALID.raw() {
    None
  } else {
    Some(FfiAsyncHandle::from_raw(response_handle))
  };
  if let Some(response_handle) = response_handle {
    let response = match runtime.registry.clone_value(response_handle) {
      Ok(NativeAsyncResource::Response(response)) if response.owner_task == task_handle => response,
      Ok(_) => return async_status::INVALID_HANDLE,
      Err(error) => return error.status_code(),
    };
    if response.deadline <= Instant::now() {
      return async_status::HANDLE_FINISHED;
    }
  }

  match runtime
    .queue
    .enqueue(&runtime.registry, task_handle, response_handle, kind, payload)
  {
    Ok(outcome) => {
      let (queued_events, queued_bytes) = runtime.queue.usage().unwrap_or((0, 0));
      let task_metrics = runtime.queue.task_metrics(task_handle).ok().flatten().unwrap_or_default();
      trace_ffi_event(
        "async-enqueue",
        format!(
          "task={} kind={kind:?} sequence={} disposition={:?} global_queued_events={queued_events} global_queued_bytes={queued_bytes} {} producer={:?}",
          task_handle.raw(),
          outcome.sequence,
          outcome.disposition,
          format_task_queue_metrics(task_metrics),
          thread::current().id()
        ),
      );
      async_status::OK
    }
    Err(error) => {
      let (queued_events, queued_bytes) = runtime.queue.usage().unwrap_or((0, 0));
      let task_metrics = runtime.queue.task_metrics(task_handle).ok().flatten().unwrap_or_default();
      trace_ffi_event(
        "async-enqueue-rejected",
        format!(
          "task={} kind={kind:?} status={} global_queued_events={queued_events} global_queued_bytes={queued_bytes} {} error={error}",
          task_handle.raw(),
          error.status_code(),
          format_task_queue_metrics(task_metrics)
        ),
      );
      error.status_code()
    }
  }
}

unsafe extern "C" fn native_async_configure_task(
  context: u64,
  task_handle: u64,
  kind: u32,
  flags: u32,
  task_context: u64,
  cancel: Option<FfiAsyncTaskCancel>,
) -> i32 {
  std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
    if context != task_handle {
      return async_status::INVALID_HANDLE;
    }
    let Ok(runtime) = native_async_runtime() else {
      return async_status::HOST_CLOSING;
    };
    let kind = match FfiAsyncHandleKind::try_from(kind) {
      Ok(kind) if kind != FfiAsyncHandleKind::Response => kind,
      Ok(_) => return async_status::INVALID_PAYLOAD,
      Err(error) => return error.status_code(),
    };
    if kind == FfiAsyncHandleKind::Server && cancel.is_none() {
      return async_status::INVALID_PAYLOAD;
    }
    let resource = match runtime.registry.clone_value(FfiAsyncHandle::from_raw(task_handle)) {
      Ok(NativeAsyncResource::Task(task)) => task,
      Ok(_) => return async_status::INVALID_HANDLE,
      Err(error) => return error.status_code(),
    };
    if let Err(error) = runtime.registry.configure(FfiAsyncHandle::from_raw(task_handle), kind, flags) {
      return error.status_code();
    }
    let Ok(mut control) = resource.control.lock() else {
      return async_status::INTERNAL_ERROR;
    };
    control.control = cancel.map(|cancel| NativeAsyncTaskControl {
      context: task_context,
      cancel,
    });
    trace_ffi_event(
      "async-configure",
      format!("task={task_handle} kind={kind:?} flags=0x{flags:x} cancel={}", cancel.is_some()),
    );
    async_status::OK
  }))
  .unwrap_or(async_status::INTERNAL_ERROR)
}

unsafe extern "C" fn native_async_open_response(
  context: u64,
  task_handle: u64,
  response_context: u64,
  timeout_ms: u64,
  resolve: Option<FfiAsyncResponseResolve>,
  out_handle: *mut u64,
) -> i32 {
  std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
    if context != task_handle {
      return async_status::INVALID_HANDLE;
    }
    if out_handle.is_null() || timeout_ms == 0 || timeout_ms > MAX_ASYNC_RESPONSE_TIMEOUT_MS {
      return async_status::INVALID_PAYLOAD;
    }
    let Some(resolve) = resolve else {
      return async_status::INVALID_PAYLOAD;
    };
    let Ok(runtime) = native_async_runtime() else {
      return async_status::HOST_CLOSING;
    };
    let task_handle = FfiAsyncHandle::from_raw(task_handle);
    let task_state = match runtime.registry.state(task_handle) {
      Ok(state) => state,
      Err(error) => return error.status_code(),
    };
    if task_state.kind != FfiAsyncHandleKind::Server
      || task_state.flags & ASYNC_TASK_FLAG_REQUIRES_RESPONSE == 0
      || task_state.lifecycle != FfiAsyncLifecycle::Active
    {
      return async_status::INVALID_HANDLE;
    }
    let Some(deadline) = Instant::now().checked_add(Duration::from_millis(timeout_ms)) else {
      return async_status::INVALID_PAYLOAD;
    };
    let response = NativeAsyncResponse {
      owner_task: task_handle,
      context: response_context,
      deadline,
      resolve,
    };
    let Ok(mut responses) = runtime.responses.lock() else {
      return async_status::INTERNAL_ERROR;
    };
    let response_handle = match runtime.registry.register_for_active_owner(
      task_handle,
      FfiAsyncHandleKind::Response,
      NativeAsyncResource::Response(response),
    ) {
      Ok(handle) => handle,
      Err(error) => return error.status_code(),
    };
    if responses.insert(response_handle, response).is_err() {
      let _ = runtime.registry.finish(response_handle);
      let _ = runtime.registry.release(response_handle);
      return async_status::QUEUE_FULL;
    }
    drop(responses);
    // SAFETY: the C caller provided a non-null writable out pointer for this
    // synchronous call; only one fixed-width value is written.
    unsafe { out_handle.write(response_handle.raw()) };
    trace_ffi_event(
      "async-response-open",
      format!(
        "task={} response={} timeout_ms={timeout_ms}",
        task_handle.raw(),
        response_handle.raw()
      ),
    );
    async_status::OK
  }))
  .unwrap_or(async_status::INTERNAL_ERROR)
}

pub(super) fn async_capability(handle: FfiAsyncHandle, kind: FfiAsyncHandleKind) -> Calcit {
  Calcit::AnyRef(EdnAnyRef::new(NativeAsyncCapability { handle, kind }))
}

fn read_native_async_capability(value: &Calcit) -> Result<NativeAsyncCapability, CalcitErr> {
  let Calcit::AnyRef(reference) = value else {
    return Err(CalcitErr::use_str(
      CalcitErrKind::Type,
      format!("expected async FFI capability, got: {value}"),
    ));
  };
  let guard = reference
    .0
    .read()
    .map_err(|_| CalcitErr::use_str(CalcitErrKind::Unexpected, "async FFI capability lock is poisoned"))?;
  let Some(capability) = guard.as_any().downcast_ref::<NativeAsyncCapability>().copied() else {
    return Err(CalcitErr::use_str(CalcitErrKind::Type, "expected async FFI capability"));
  };
  Ok(capability)
}

fn read_async_capability(value: &Calcit, expected: FfiAsyncHandleKind) -> Result<NativeAsyncCapability, CalcitErr> {
  let capability = read_native_async_capability(value)?;
  if capability.kind != expected {
    return Err(CalcitErr::use_str(
      CalcitErrKind::Type,
      format!("expected async FFI {expected:?} capability, got {:?}", capability.kind),
    ));
  }
  Ok(capability)
}

fn read_async_task_capability(value: &Calcit) -> Result<NativeAsyncCapability, CalcitErr> {
  let capability = read_native_async_capability(value)?;
  if capability.kind == FfiAsyncHandleKind::Response {
    return Err(CalcitErr::use_str(
      CalcitErrKind::Type,
      "expected async FFI task capability, got response capability",
    ));
  }
  Ok(capability)
}

pub(super) fn encode_async_value(value: &Calcit) -> Result<Vec<u8>, CalcitErr> {
  if matches!(value, Calcit::Unit) {
    return Ok(b"&unit".to_vec());
  }
  let value = calcit_to_edn(value)?;
  calcit_core::wasm::ffi_abi::encode_edn_payload(&value)
    .map_err(|error| CalcitErr::use_str(CalcitErrKind::Unexpected, format!("failed to encode async FFI value: {error}")))
}

/// Blocking callback results use the Cirru EDN transport expected by native
/// adapters. Unit has no Cirru EDN representation, so normalize it to `nil` at
/// this ignored-result boundary while preserving Unit inside Calcit.
pub(super) fn encode_blocking_callback_value(value: &Calcit) -> Result<Vec<u8>, CalcitErr> {
  if matches!(value, Calcit::Unit) {
    return encode_async_value(&Calcit::Nil);
  }
  encode_async_value(value)
}

pub(super) fn resolve_async_response_with(
  runtime: &NativeAsyncRuntime,
  capability: NativeAsyncCapability,
  outcome: u32,
  payload: &[u8],
) -> Result<(), String> {
  let response = claim_async_response(runtime, capability.handle)?;
  if response.deadline <= Instant::now() {
    let reject_error =
      finish_claimed_response(runtime, capability.handle, response, ASYNC_RESPONSE_REJECT, b"{} (:code :timeout)").err();
    return Err(match reject_error {
      Some(error) => format!("async FFI response capability expired; timeout rejection failed: {error}"),
      None => "async FFI response capability has expired".to_owned(),
    });
  }
  finish_claimed_response(runtime, capability.handle, response, outcome, payload)
}

fn claim_async_response(runtime: &NativeAsyncRuntime, handle: FfiAsyncHandle) -> Result<NativeAsyncResponse, String> {
  let state = runtime.registry.state(handle).map_err(|error| error.to_string())?;
  if state.kind != FfiAsyncHandleKind::Response {
    return Err("async FFI capability does not reference a response".to_owned());
  }
  runtime.registry.begin_close(handle).map_err(|error| error.to_string())?;
  let NativeAsyncResource::Response(response) = runtime.registry.clone_value(handle).map_err(|error| error.to_string())? else {
    return Err("async FFI capability does not reference a response".to_owned());
  };
  runtime
    .responses
    .lock()
    .map_err(|_| "async FFI response index lock is poisoned".to_owned())?
    .remove(handle);
  Ok(response)
}

fn finish_claimed_response(
  runtime: &NativeAsyncRuntime,
  handle: FfiAsyncHandle,
  response: NativeAsyncResponse,
  outcome: u32,
  payload: &[u8],
) -> Result<(), String> {
  let status = unsafe { (response.resolve)(response.context, handle.raw(), outcome, payload.as_ptr(), payload.len()) };
  runtime.registry.finish(handle).map_err(|error| error.to_string())?;
  match runtime.registry.release(handle) {
    Ok(NativeAsyncResource::Response(_)) => {}
    Ok(NativeAsyncResource::Task(_)) => {
      return Err("async FFI response released a task resource".to_owned());
    }
    Err(error) => return Err(error.to_string()),
  }
  trace_ffi_event(
    "async-response-finish",
    format!("task={} response={} outcome={outcome}", response.owner_task.raw(), handle.raw()),
  );
  if status == async_status::OK {
    Ok(())
  } else {
    Err(format!(
      "async FFI response {} was rejected by the module with status {status}",
      handle.raw()
    ))
  }
}

fn resolve_async_response(capability: NativeAsyncCapability, outcome: u32, payload: &[u8]) -> Result<Calcit, CalcitErr> {
  let runtime = native_async_runtime().map_err(|error| CalcitErr::use_str(CalcitErrKind::Unexpected, error))?;
  resolve_async_response_with(runtime, capability, outcome, payload)
    .map_err(|error| CalcitErr::use_str(CalcitErrKind::Unexpected, error))?;
  Ok(Calcit::Unit)
}

fn ffi_response_settle(xs: Vec<Calcit>, proc_name: &str, outcome: u32) -> Result<Calcit, CalcitErr> {
  if xs.len() != 2 {
    return CalcitErr::err_str(CalcitErrKind::Arity, format!("{proc_name} expected 2 arguments, got: {xs:?}"));
  }
  let capability = read_async_capability(&xs[0], FfiAsyncHandleKind::Response)?;
  let payload = encode_async_value(&xs[1])?;
  resolve_async_response(capability, outcome, &payload)
}

pub(super) fn ffi_response_resolve(xs: Vec<Calcit>, _call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
  ffi_response_settle(xs, "&ffi-response-resolve", ASYNC_RESPONSE_RESOLVE)
}

pub(super) fn ffi_response_reject(xs: Vec<Calcit>, _call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
  ffi_response_settle(xs, "&ffi-response-reject", ASYNC_RESPONSE_REJECT)
}

pub(super) fn reject_response_for_host(runtime: &NativeAsyncRuntime, handle: FfiAsyncHandle, reason: &[u8]) -> Option<String> {
  let response = match claim_async_response(runtime, handle) {
    Ok(response) => response,
    Err(error) => return Some(format!("response {} claim failed: {error}", handle.raw())),
  };
  finish_claimed_response(runtime, handle, response, ASYNC_RESPONSE_REJECT, reason).err()
}

pub(super) fn expire_async_responses(runtime: &NativeAsyncRuntime) -> Result<(), String> {
  let now = Instant::now();
  let handles = runtime
    .responses
    .lock()
    .map_err(|_| "async FFI response index lock is poisoned".to_owned())?
    .take_due(now);
  for handle in handles {
    if let Ok(NativeAsyncResource::Response(response)) = runtime.registry.clone_value(handle)
      && let Ok(NativeAsyncResource::Task(task)) = runtime.registry.clone_value(response.owner_task)
    {
      update_task_outcomes(&task, |outcomes| {
        outcomes.deadline_timeout_total = outcomes.deadline_timeout_total.saturating_add(1);
      })?;
    }
    if let Some(error) = reject_response_for_host(runtime, handle, b"{} (:code :timeout)") {
      eprintln!("[Error] async FFI response timeout: {error}");
    } else {
      eprintln!("[Error] async FFI response {} timed out", handle.raw());
    }
  }
  Ok(())
}

pub(super) fn reject_owned_responses(runtime: &NativeAsyncRuntime, owner: FfiAsyncHandle, reason: &[u8]) -> Result<(), String> {
  let handles = runtime
    .responses
    .lock()
    .map_err(|_| "async FFI response index lock is poisoned".to_owned())?
    .take_owner(owner);
  for handle in handles {
    if let Some(error) = reject_response_for_host(runtime, handle, reason) {
      eprintln!("[Error] async FFI response cleanup: {error}");
    }
  }
  Ok(())
}

pub(super) fn discard_owned_responses(runtime: &NativeAsyncRuntime, owner: FfiAsyncHandle) -> Result<usize, String> {
  let mut discarded = 0;
  let handles = runtime
    .responses
    .lock()
    .map_err(|_| "async FFI response index lock is poisoned".to_owned())?
    .take_owner(owner);
  for handle in handles {
    let _ = runtime.registry.finish(handle);
    if runtime.registry.release(handle).is_ok() {
      discarded += 1;
    }
  }
  Ok(discarded)
}

pub(super) fn begin_async_task_cancel(runtime: &NativeAsyncRuntime, handle: FfiAsyncHandle) -> Result<usize, String> {
  runtime.registry.begin_close(handle).map_err(|error| error.to_string())?;
  runtime.queue.discard_handle_emit_events(handle).map_err(|error| error.to_string())
}

pub(super) fn ffi_task_cancel(xs: Vec<Calcit>, _call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
  if xs.is_empty() || xs.len() > 2 {
    return CalcitErr::err_str(
      CalcitErrKind::Arity,
      format!("&ffi-task-cancel expected 1 or 2 arguments, got: {xs:?}"),
    );
  }
  let capability = read_async_task_capability(&xs[0])?;
  let reason = if xs.len() == 2 {
    encode_async_value(&xs[1])?
  } else {
    b"{} (:code :cancelled)".to_vec()
  };
  let runtime = native_async_runtime().map_err(|error| CalcitErr::use_str(CalcitErrKind::Unexpected, error))?;
  let state = runtime
    .registry
    .state(capability.handle)
    .map_err(|error| CalcitErr::use_str(CalcitErrKind::Unexpected, error.to_string()))?;
  if state.lifecycle == FfiAsyncLifecycle::Closing {
    return Ok(Calcit::Unit);
  }
  let NativeAsyncResource::Task(task) = runtime
    .registry
    .clone_value(capability.handle)
    .map_err(|error| CalcitErr::use_str(CalcitErrKind::Unexpected, error.to_string()))?
  else {
    return CalcitErr::err_str(CalcitErrKind::Unexpected, "async FFI capability does not reference a task");
  };
  let control = task
    .control
    .lock()
    .map_err(|_| CalcitErr::use_str(CalcitErrKind::Unexpected, "async FFI task control lock is poisoned"))?
    .control
    .ok_or_else(|| CalcitErr::use_str(CalcitErrKind::Unexpected, "async FFI task does not provide cancellation"))?;
  let purged =
    begin_async_task_cancel(runtime, capability.handle).map_err(|error| CalcitErr::use_str(CalcitErrKind::Unexpected, error))?;
  update_task_outcomes(&task, |outcomes| {
    outcomes.cancel_requested_total = outcomes.cancel_requested_total.saturating_add(1);
  })
  .map_err(|error| CalcitErr::use_str(CalcitErrKind::Unexpected, error))?;
  let status = unsafe { (control.cancel)(control.context, capability.handle.raw(), reason.as_ptr(), reason.len()) };
  trace_ffi_event(
    "async-task-cancel",
    format!("task={} status={status} purged={purged}", capability.handle.raw()),
  );
  if status == async_status::OK {
    update_task_outcomes(&task, |outcomes| {
      outcomes.cancel_succeeded_total = outcomes.cancel_succeeded_total.saturating_add(1);
    })
    .map_err(|error| CalcitErr::use_str(CalcitErrKind::Unexpected, error))?;
    Ok(Calcit::Unit)
  } else {
    update_task_outcomes(&task, |outcomes| {
      outcomes.cancel_failed_total = outcomes.cancel_failed_total.saturating_add(1);
    })
    .map_err(|error| CalcitErr::use_str(CalcitErrKind::Unexpected, error))?;
    let _ = runtime.queue.discard_handle_events(capability.handle);
    let _ = reject_owned_responses(runtime, capability.handle, b"{} (:code :cancel-failed)");
    let _ = runtime.registry.finish(capability.handle);
    let metrics = runtime
      .queue
      .take_task_metrics(capability.handle)
      .ok()
      .flatten()
      .unwrap_or_default();
    if let Ok(NativeAsyncResource::Task(released_task)) = runtime.registry.release(capability.handle) {
      if let Err(error) = archive_task_metrics(runtime, &released_task, metrics) {
        eprintln!("[Warn] {error}");
      }
      track::track_task_release();
    }
    trace_ffi_event(
      "async-task-cancel-failed",
      format!(
        "task={} status={status} {}",
        capability.handle.raw(),
        format_task_queue_metrics(metrics)
      ),
    );
    CalcitErr::err_str(
      CalcitErrKind::Unexpected,
      format!(
        "async FFI task {} cancellation failed with status {status}",
        capability.handle.raw()
      ),
    )
  }
}
