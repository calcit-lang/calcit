use std::collections::{BTreeMap, HashMap};
use std::thread;
use std::time::{Duration, Instant};

use calcit_core::{
  calcit::Calcit,
  call_stack::display_stack,
  data::edn::{edn_to_calcit, sanitize_edn_for_format},
  runner::{self, track},
  wasm::ffi_abi::{
    ASYNC_RESPONSE_REJECT, FfiAsyncEventKind, FfiAsyncHandle, FfiAsyncHandleError, FfiAsyncHandleKind, FfiAsyncHandleState,
    FfiAsyncLifecycle, async_status,
  },
  wasm::ffi_async::{FfiAsyncDrainReport, FfiAsyncLifecycleFailure, FfiAsyncQueuedEvent, FfiAsyncTaskQueueMetrics},
};
use cirru_edn::Edn;

use super::async_runtime::{
  ASYNC_SHUTDOWN_GRACE, NativeAsyncResource, NativeAsyncResponse, NativeAsyncRuntime, async_capability, discard_owned_responses,
  expire_async_responses, native_async_runtime, reject_owned_responses, reject_response_for_host, shutdown_requested,
};
use super::metrics::{
  NativeAsyncModuleQueueMetrics, archive_task_metrics, format_oldest_age, format_task_queue_metrics, update_task_outcomes,
};
use super::run_pending_ctrl_c_callback;
use super::trace::trace_ffi_event;

pub(super) fn decode_async_emit(payload: &[u8]) -> Result<Vec<Calcit>, String> {
  let source = std::str::from_utf8(payload).map_err(|error| format!("async FFI event payload is not UTF-8: {error}"))?;
  let value = cirru_edn::parse(source).map_err(|error| format!("async FFI event payload is not valid Cirru EDN: {error}"))?;
  let Edn::List(cirru_edn::EdnListView(args)) = value else {
    return Err(format!("async FFI Emit payload must be a Cirru EDN list, got: {value}"));
  };
  Ok(args.iter().map(|arg| edn_to_calcit(arg, &Calcit::Nil)).collect())
}

pub(super) fn validate_async_completion(payload: &[u8]) -> Result<(), String> {
  let source = std::str::from_utf8(payload).map_err(|error| format!("async FFI completion payload is not UTF-8: {error}"))?;
  if source.trim() == "&unit" {
    Ok(())
  } else {
    Err(format!(
      "async FFI Complete payload must be explicit `&unit`, got: {}",
      source.trim()
    ))
  }
}

pub(super) fn decode_async_failure(payload: &[u8]) -> Result<String, String> {
  let source = std::str::from_utf8(payload).map_err(|error| format!("async FFI failure payload is not UTF-8: {error}"))?;
  let value = cirru_edn::parse(source).map_err(|error| format!("async FFI failure payload is not valid Cirru EDN: {error}"))?;
  cirru_edn::format(&sanitize_edn_for_format(&value), true)
    .map(|message| message.trim().to_owned())
    .map_err(|error| format!("failed to format async FFI failure payload: {error}"))
}

pub(super) fn dispatch_native_async_event(runtime: &NativeAsyncRuntime, event: &FfiAsyncQueuedEvent) -> Result<(), String> {
  let handle = event.task_handle();
  let NativeAsyncResource::Task(task) = runtime.registry.clone_value(handle).map_err(|error| error.to_string())? else {
    return Err("async FFI event targeted a non-task handle".to_owned());
  };
  let kind = event.kind().map_err(|error| error.to_string())?;
  trace_ffi_event(
    "async-drain",
    format!(
      "lib={} symbol={} task={} kind={kind:?} sequence={} producer={:?} queued_ms={:.3}",
      task.lib_name,
      task.method,
      handle.raw(),
      event.descriptor.sequence,
      event.producer_thread(),
      event.queued_for().as_secs_f64() * 1000.0
    ),
  );

  match kind {
    FfiAsyncEventKind::Emit => {
      let mut args = decode_async_emit(event.payload())?;
      if event.descriptor.response_handle != FfiAsyncHandle::INVALID.raw() {
        let response_handle = FfiAsyncHandle::from_raw(event.descriptor.response_handle);
        let response = match runtime.registry.clone_value(response_handle) {
          Ok(NativeAsyncResource::Response(response)) => response,
          Ok(NativeAsyncResource::Task(_)) => return Err("async FFI event carried a non-response handle".to_owned()),
          Err(FfiAsyncHandleError::StaleHandle | FfiAsyncHandleError::HandleFinished) => {
            trace_ffi_event(
              "async-response-skip",
              format!(
                "task={} response={} sequence={} reason=expired-or-finished",
                handle.raw(),
                response_handle.raw(),
                event.descriptor.sequence
              ),
            );
            return Ok(());
          }
          Err(error) => return Err(error.to_string()),
        };
        if response.owner_task != handle {
          return Err("async FFI response handle belongs to another task".to_owned());
        }
        if response.deadline <= Instant::now() {
          if let Some(error) = reject_response_for_host(runtime, response_handle, b"{} (:code :timeout)") {
            eprintln!("[Error] async FFI response expiry at dispatch: {error}");
          }
          return Ok(());
        }
        args.push(async_capability(response_handle, FfiAsyncHandleKind::Response));
      }
      let Calcit::Fn { info, .. } = &task.callback else {
        return Err("async FFI task lost its Calcit callback".to_owned());
      };
      match runner::run_fn(&args, info, &task.stack) {
        Ok(ret) => {
          trace_ffi_event(
            "async-callback-out",
            format!(
              "lib={} symbol={} task={} sequence={} ret={}",
              task.lib_name,
              task.method,
              handle.raw(),
              event.descriptor.sequence,
              ret.turn_string()
            ),
          );
          Ok(())
        }
        Err(error) => {
          let _ = display_stack(
            &format!("[Error] async FFI callback failed: {}", error.msg),
            &error.stack,
            error.location.as_ref(),
          );
          Err(format!("Calcit callback failed: {}", error.msg))
        }
      }
    }
    FfiAsyncEventKind::Complete => validate_async_completion(event.payload()),
    FfiAsyncEventKind::Fail => Err(format!("async FFI task failed: {}", decode_async_failure(event.payload())?)),
  }
}

pub(super) fn drain_async_events_from(runtime: &NativeAsyncRuntime, limit: usize) -> Result<FfiAsyncDrainReport, String> {
  expire_async_responses(runtime)?;
  let mut report = runtime
    .queue
    .drain(&runtime.registry, limit, |event| dispatch_native_async_event(runtime, event))
    .map_err(|error| error.to_string())?;

  for failure in &report.callback_failures {
    eprintln!(
      "[Error] async FFI task {} sequence {}: {}",
      failure.descriptor.task_handle, failure.descriptor.sequence, failure.message
    );
  }
  for failure in &report.lifecycle_failures {
    eprintln!(
      "[Error] async FFI lifecycle task {} sequence {}: {}",
      failure.descriptor.task_handle, failure.descriptor.sequence, failure.error
    );
  }
  for failure in &report.queue_failures {
    eprintln!(
      "[Error] async FFI queue task {} sequence {}: {}",
      failure.descriptor.task_handle, failure.descriptor.sequence, failure.error
    );
  }

  for descriptor in report.finished.clone() {
    let handle = FfiAsyncHandle::from_raw(descriptor.task_handle);
    reject_owned_responses(runtime, handle, b"{} (:code :owner-finished)")?;
    let task = match runtime.registry.release(handle) {
      Ok(NativeAsyncResource::Task(task)) => task,
      Ok(NativeAsyncResource::Response(_)) => {
        return Err(format!("async FFI task {} released a response resource", handle.raw()));
      }
      Err(error) => {
        report.lifecycle_failures.push(FfiAsyncLifecycleFailure { descriptor, error });
        continue;
      }
    };
    let metrics = runtime
      .queue
      .take_task_metrics(handle)
      .map_err(|error| error.to_string())?
      .unwrap_or_default();
    archive_task_metrics(runtime, &task, metrics)?;
    track::track_task_release();
    trace_ffi_event(
      "async-task-release",
      format!(
        "lib={} symbol={} task={} sequence={} {} pending={}",
        task.lib_name,
        task.method,
        handle.raw(),
        descriptor.sequence,
        format_task_queue_metrics(metrics),
        track::count_pending_tasks()
      ),
    );
  }

  Ok(report)
}

pub fn drain_async_events(limit: usize) -> Result<FfiAsyncDrainReport, String> {
  drain_async_events_from(native_async_runtime()?, limit)
}

fn reject_response_during_shutdown(
  runtime: &NativeAsyncRuntime,
  handle: FfiAsyncHandle,
  response: NativeAsyncResponse,
) -> Result<(), String> {
  runtime
    .responses
    .lock()
    .map_err(|_| "async FFI response index lock is poisoned".to_owned())?
    .remove(handle);
  let reason = b"{} (:code :host-shutdown)";
  let status = unsafe { (response.resolve)(response.context, handle.raw(), ASYNC_RESPONSE_REJECT, reason.as_ptr(), reason.len()) };
  runtime.registry.finish(handle).map_err(|error| error.to_string())?;
  match runtime.registry.release(handle).map_err(|error| error.to_string())? {
    NativeAsyncResource::Response(_) => {}
    NativeAsyncResource::Task(_) => return Err(format!("async FFI response {} released a task resource", handle.raw())),
  }
  trace_ffi_event(
    "async-response-shutdown",
    format!("task={} response={} status={status}", response.owner_task.raw(), handle.raw()),
  );
  if status == async_status::OK {
    Ok(())
  } else {
    Err(format!(
      "async FFI response {} shutdown rejection failed with status {status}",
      handle.raw()
    ))
  }
}

fn reject_all_responses_during_shutdown(
  runtime: &NativeAsyncRuntime,
  snapshot: &[(FfiAsyncHandle, FfiAsyncHandleState, NativeAsyncResource)],
) {
  for (handle, state, resource) in snapshot {
    if state.kind == FfiAsyncHandleKind::Response
      && let NativeAsyncResource::Response(response) = resource
      && let Err(error) = reject_response_during_shutdown(runtime, *handle, *response)
    {
      eprintln!("[Error] {error}");
    }
  }
}

fn begin_native_async_shutdown(runtime: &NativeAsyncRuntime) -> Result<usize, String> {
  let snapshot = runtime.registry.snapshot().map_err(|error| error.to_string())?;
  let queue_metrics: HashMap<FfiAsyncHandle, FfiAsyncTaskQueueMetrics> = runtime
    .queue
    .task_metrics_snapshot()
    .map_err(|error| error.to_string())?
    .into_iter()
    .collect();
  let mut module_metrics: BTreeMap<(String, String), NativeAsyncModuleQueueMetrics> = BTreeMap::new();
  for (handle, state, resource) in &snapshot {
    if let NativeAsyncResource::Task(task) = resource {
      module_metrics
        .entry((task.lib_name.clone(), task.method.clone()))
        .or_default()
        .add_task(state.lifecycle, queue_metrics.get(handle).copied().unwrap_or_default());
    }
  }
  for ((lib_name, method), metrics) in module_metrics {
    trace_ffi_event(
      "async-shutdown-summary",
      format!(
        "lib={lib_name} symbol={method} active={} closing={} queued_events={} queued_bytes={} oldest_ms={} accepted={} coalesced={} queue_full={} dequeued={} purged={}",
        metrics.active_tasks,
        metrics.closing_tasks,
        metrics.queued_events,
        metrics.queued_bytes,
        format_oldest_age(metrics.oldest_age),
        metrics.accepted_total,
        metrics.coalesced_total,
        metrics.queue_full_total,
        metrics.dequeued_total,
        metrics.purged_total
      ),
    );
  }
  let pending = runtime.registry.begin_shutdown().map_err(|error| error.to_string())?;

  reject_all_responses_during_shutdown(runtime, &snapshot);

  let reason = b"{} (:code :host-shutdown)";
  for (handle, state, resource) in snapshot {
    if state.kind == FfiAsyncHandleKind::Response || state.lifecycle != FfiAsyncLifecycle::Active {
      continue;
    }
    let NativeAsyncResource::Task(task) = resource else {
      continue;
    };
    let control = task
      .control
      .lock()
      .map_err(|_| format!("async FFI task {} control lock is poisoned", handle.raw()))?
      .control;
    let Some(control) = control else {
      trace_ffi_event(
        "async-shutdown-wait",
        format!(
          "lib={} symbol={} task={} kind={:?} cancellable=false {}",
          task.lib_name,
          task.method,
          handle.raw(),
          state.kind,
          format_task_queue_metrics(queue_metrics.get(&handle).copied().unwrap_or_default())
        ),
      );
      continue;
    };
    update_task_outcomes(&task, |outcomes| {
      outcomes.cancel_requested_total = outcomes.cancel_requested_total.saturating_add(1);
    })?;
    let status = unsafe { (control.cancel)(control.context, handle.raw(), reason.as_ptr(), reason.len()) };
    update_task_outcomes(&task, |outcomes| {
      if status == async_status::OK || status == async_status::HANDLE_FINISHED {
        outcomes.cancel_succeeded_total = outcomes.cancel_succeeded_total.saturating_add(1);
      } else {
        outcomes.cancel_failed_total = outcomes.cancel_failed_total.saturating_add(1);
      }
    })?;
    trace_ffi_event(
      "async-shutdown-cancel",
      format!(
        "lib={} symbol={} task={} kind={:?} status={status} {}",
        task.lib_name,
        task.method,
        handle.raw(),
        state.kind,
        format_task_queue_metrics(queue_metrics.get(&handle).copied().unwrap_or_default())
      ),
    );
    if status != async_status::OK && status != async_status::HANDLE_FINISHED {
      eprintln!(
        "[Error] async FFI shutdown cancellation failed: lib={} symbol={} task={} status={status}",
        task.lib_name,
        task.method,
        handle.raw()
      );
    }
  }
  trace_ffi_event("async-shutdown-begin", format!("pending={}", pending.len()));
  Ok(pending.len())
}

fn force_cleanup_native_async(runtime: &NativeAsyncRuntime, release_tracked_tasks: bool) -> Result<usize, String> {
  let snapshot = runtime.registry.snapshot().map_err(|error| error.to_string())?;
  let mut forced = 0;

  reject_all_responses_during_shutdown(runtime, &snapshot);

  for (handle, state, resource) in snapshot {
    if state.kind == FfiAsyncHandleKind::Response {
      continue;
    }
    let NativeAsyncResource::Task(task) = resource else {
      continue;
    };
    let unfinished = state.lifecycle != FfiAsyncLifecycle::Finished;
    let purged = runtime.queue.discard_handle_events(handle).map_err(|error| error.to_string())?;
    let discarded_responses = discard_owned_responses(runtime, handle)?;
    if state.lifecycle != FfiAsyncLifecycle::Finished {
      runtime.registry.finish(handle).map_err(|error| error.to_string())?;
    }
    match runtime.registry.release(handle).map_err(|error| error.to_string())? {
      NativeAsyncResource::Task(_) if release_tracked_tasks => track::track_task_release(),
      NativeAsyncResource::Task(_) => {}
      NativeAsyncResource::Response(_) => return Err(format!("async FFI task {} released a response resource", handle.raw())),
    }
    let metrics = runtime
      .queue
      .take_task_metrics(handle)
      .map_err(|error| error.to_string())?
      .unwrap_or_default();
    archive_task_metrics(runtime, &task, metrics)?;
    if unfinished {
      forced += 1;
      eprintln!(
        "[Warn] force-cleaned unfinished async FFI task: lib={} symbol={} task={} kind={:?} age_ms={:.3} purged={} responses={} {}",
        task.lib_name,
        task.method,
        handle.raw(),
        state.kind,
        task.started_at.elapsed().as_secs_f64() * 1000.0,
        purged,
        discarded_responses,
        format_task_queue_metrics(metrics)
      );
    }
  }
  Ok(forced)
}

pub(super) fn shutdown_native_async_runtime(
  runtime: &NativeAsyncRuntime,
  grace: Duration,
  release_tracked_tasks: bool,
  fail_on_error: bool,
) -> Result<usize, String> {
  let requested = begin_native_async_shutdown(runtime)?;
  let deadline = Instant::now() + grace;
  let mut failure = None;
  while runtime.registry.pending_count().map_err(|error| error.to_string())? > 0 && Instant::now() < deadline {
    let report = drain_async_events_from(runtime, 256)?;
    if failure.is_none() {
      failure = async_drain_failure(&report);
    }
    if runtime.registry.pending_count().map_err(|error| error.to_string())? == 0 {
      break;
    }
    let remaining = deadline.saturating_duration_since(Instant::now()).min(Duration::from_millis(40));
    if !remaining.is_zero() {
      runtime.queue.wait_for_event(remaining).map_err(|error| error.to_string())?;
    }
  }
  let report = drain_async_events_from(runtime, 256)?;
  if failure.is_none() {
    failure = async_drain_failure(&report);
  }
  runtime.queue.close().map_err(|error| error.to_string())?;
  let forced = force_cleanup_native_async(runtime, release_tracked_tasks)?;
  trace_ffi_event("async-shutdown-complete", format!("requested={requested} forced={forced}"));
  match failure {
    Some(error) if fail_on_error => Err(error),
    _ => Ok(forced),
  }
}

fn async_drain_failure(report: &FfiAsyncDrainReport) -> Option<String> {
  if let Some(failure) = report.callback_failures.first() {
    return Some(format!(
      "async FFI task {} sequence {}: {}",
      failure.descriptor.task_handle, failure.descriptor.sequence, failure.message
    ));
  }
  if let Some(failure) = report.lifecycle_failures.first() {
    return Some(format!(
      "async FFI lifecycle task {} sequence {}: {}",
      failure.descriptor.task_handle, failure.descriptor.sequence, failure.error
    ));
  }
  report.queue_failures.first().map(|failure| {
    format!(
      "async FFI queue task {} sequence {}: {}",
      failure.descriptor.task_handle, failure.descriptor.sequence, failure.error
    )
  })
}

pub fn exit_when_async_cleared(fail_on_error: bool) -> Result<(), String> {
  let runtime = native_async_runtime()?;
  let mut shutdown_complete = false;
  loop {
    if shutdown_requested() && !shutdown_complete {
      if let Err(error) = run_pending_ctrl_c_callback() {
        eprintln!("[Error] {error}");
      }
      shutdown_native_async_runtime(runtime, ASYNC_SHUTDOWN_GRACE, true, fail_on_error)?;
      shutdown_complete = true;
    }
    let report = drain_async_events(256)?;
    if fail_on_error && let Some(error) = async_drain_failure(&report) {
      // The drain has released finished tasks. Cancel remaining resources
      // through the existing bounded shutdown before propagating the failure.
      track::request_shutdown();
      if let Err(cleanup_error) = shutdown_native_async_runtime(runtime, ASYNC_SHUTDOWN_GRACE, true, true) {
        return Err(format!("{error}; async shutdown failed: {cleanup_error}"));
      }
      return Err(error);
    }
    if track::count_pending_tasks() == 0 && runtime.queue.is_empty().map_err(|error| error.to_string())? {
      return Ok(());
    }
    if shutdown_complete {
      thread::sleep(Duration::from_millis(10));
      continue;
    }
    if runtime.queue.is_empty().map_err(|error| error.to_string())? {
      runtime
        .queue
        .wait_for_event(Duration::from_millis(40))
        .map_err(|error| error.to_string())?;
    }
  }
}
