use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use calcit_core::wasm::ffi_abi::{FfiAsyncHandle, FfiAsyncLifecycle};
use calcit_core::wasm::ffi_async::FfiAsyncTaskQueueMetrics;

use super::async_runtime::{NATIVE_ASYNC_RUNTIME, NativeAsyncResource, NativeAsyncRuntime, NativeAsyncTask};

static FFI_METRICS_ENABLED: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct NativeAsyncTaskOutcomes {
  pub(super) cancel_requested_total: u64,
  pub(super) cancel_succeeded_total: u64,
  pub(super) cancel_failed_total: u64,
  pub(super) deadline_timeout_total: u64,
}

#[derive(Debug, Clone, Default)]
pub(super) struct NativeAsyncModuleQueueMetrics {
  pub(super) active_tasks: usize,
  pub(super) closing_tasks: usize,
  pub(super) completed_tasks: u64,
  pub(super) queued_events: usize,
  pub(super) queued_bytes: usize,
  pub(super) oldest_age: Option<Duration>,
  pub(super) accepted_total: u64,
  pub(super) coalesced_total: u64,
  pub(super) queue_full_total: u64,
  pub(super) dequeued_total: u64,
  pub(super) purged_total: u64,
  pub(super) cancel_requested_total: u64,
  pub(super) cancel_succeeded_total: u64,
  pub(super) cancel_failed_total: u64,
  pub(super) deadline_timeout_total: u64,
}

fn max_age(current: Option<Duration>, candidate: Option<Duration>) -> Option<Duration> {
  match (current, candidate) {
    (Some(current), Some(candidate)) => Some(current.max(candidate)),
    (None, Some(candidate)) => Some(candidate),
    (current, None) => current,
  }
}

impl NativeAsyncModuleQueueMetrics {
  pub(super) fn add_task(&mut self, lifecycle: FfiAsyncLifecycle, metrics: FfiAsyncTaskQueueMetrics) {
    match lifecycle {
      FfiAsyncLifecycle::Active => self.active_tasks += 1,
      FfiAsyncLifecycle::Closing => self.closing_tasks += 1,
      FfiAsyncLifecycle::Finished => {}
    }
    self.queued_events = self.queued_events.saturating_add(metrics.queued_events);
    self.queued_bytes = self.queued_bytes.saturating_add(metrics.queued_bytes);
    self.oldest_age = max_age(self.oldest_age, metrics.oldest_age);
    self.accepted_total = self.accepted_total.saturating_add(metrics.accepted_total);
    self.coalesced_total = self.coalesced_total.saturating_add(metrics.coalesced_total);
    self.queue_full_total = self.queue_full_total.saturating_add(metrics.queue_full_total);
    self.dequeued_total = self.dequeued_total.saturating_add(metrics.dequeued_total);
    self.purged_total = self.purged_total.saturating_add(metrics.purged_total);
  }

  pub(super) fn add_completed(&mut self, metrics: FfiAsyncTaskQueueMetrics, outcomes: NativeAsyncTaskOutcomes) {
    self.completed_tasks = self.completed_tasks.saturating_add(1);
    self.add_task(FfiAsyncLifecycle::Finished, metrics);
    self.add_outcomes(outcomes);
  }

  pub(super) fn add_outcomes(&mut self, outcomes: NativeAsyncTaskOutcomes) {
    self.cancel_requested_total = self.cancel_requested_total.saturating_add(outcomes.cancel_requested_total);
    self.cancel_succeeded_total = self.cancel_succeeded_total.saturating_add(outcomes.cancel_succeeded_total);
    self.cancel_failed_total = self.cancel_failed_total.saturating_add(outcomes.cancel_failed_total);
    self.deadline_timeout_total = self.deadline_timeout_total.saturating_add(outcomes.deadline_timeout_total);
  }

  pub(super) fn merge(&mut self, other: &Self) {
    self.active_tasks = self.active_tasks.saturating_add(other.active_tasks);
    self.closing_tasks = self.closing_tasks.saturating_add(other.closing_tasks);
    self.completed_tasks = self.completed_tasks.saturating_add(other.completed_tasks);
    self.queued_events = self.queued_events.saturating_add(other.queued_events);
    self.queued_bytes = self.queued_bytes.saturating_add(other.queued_bytes);
    self.oldest_age = max_age(self.oldest_age, other.oldest_age);
    self.accepted_total = self.accepted_total.saturating_add(other.accepted_total);
    self.coalesced_total = self.coalesced_total.saturating_add(other.coalesced_total);
    self.queue_full_total = self.queue_full_total.saturating_add(other.queue_full_total);
    self.dequeued_total = self.dequeued_total.saturating_add(other.dequeued_total);
    self.purged_total = self.purged_total.saturating_add(other.purged_total);
    self.cancel_requested_total = self.cancel_requested_total.saturating_add(other.cancel_requested_total);
    self.cancel_succeeded_total = self.cancel_succeeded_total.saturating_add(other.cancel_succeeded_total);
    self.cancel_failed_total = self.cancel_failed_total.saturating_add(other.cancel_failed_total);
    self.deadline_timeout_total = self.deadline_timeout_total.saturating_add(other.deadline_timeout_total);
  }
}

pub(super) fn format_oldest_age(age: Option<Duration>) -> String {
  age
    .map(|value| format!("{:.3}", value.as_secs_f64() * 1000.0))
    .unwrap_or_else(|| "none".to_owned())
}

pub(super) fn format_task_queue_metrics(metrics: FfiAsyncTaskQueueMetrics) -> String {
  format!(
    "queued_events={} queued_bytes={} oldest_ms={} accepted={} coalesced={} queue_full={} dequeued={} purged={}",
    metrics.queued_events,
    metrics.queued_bytes,
    format_oldest_age(metrics.oldest_age),
    metrics.accepted_total,
    metrics.coalesced_total,
    metrics.queue_full_total,
    metrics.dequeued_total,
    metrics.purged_total
  )
}

fn task_outcomes(task: &NativeAsyncTask) -> Result<NativeAsyncTaskOutcomes, String> {
  task
    .control
    .lock()
    .map(|state| state.outcomes)
    .map_err(|_| "async FFI task outcome metrics lock is poisoned".to_owned())
}

fn ffi_metrics_enabled() -> bool {
  FFI_METRICS_ENABLED.load(Ordering::Relaxed) || cfg!(test)
}

pub(super) fn update_task_outcomes(task: &NativeAsyncTask, f: impl FnOnce(&mut NativeAsyncTaskOutcomes)) -> Result<(), String> {
  if !ffi_metrics_enabled() {
    return Ok(());
  }
  let mut outcomes = task
    .control
    .lock()
    .map_err(|_| "async FFI task outcome metrics lock is poisoned".to_owned())?;
  f(&mut outcomes.outcomes);
  Ok(())
}

pub(super) fn archive_task_metrics(
  runtime: &NativeAsyncRuntime,
  task: &NativeAsyncTask,
  queue_metrics: FfiAsyncTaskQueueMetrics,
) -> Result<(), String> {
  if !ffi_metrics_enabled() || task.blocking.is_some() {
    return Ok(());
  }
  let outcomes = task_outcomes(task)?;
  runtime
    .completed_metrics
    .lock()
    .map_err(|_| "async FFI completed metrics lock is poisoned".to_owned())?
    .entry((task.lib_name.clone(), task.method.clone()))
    .or_default()
    .add_completed(queue_metrics, outcomes);
  Ok(())
}

fn collect_native_async_module_metrics(
  runtime: &NativeAsyncRuntime,
) -> Result<BTreeMap<(String, String), NativeAsyncModuleQueueMetrics>, String> {
  let mut modules = runtime
    .completed_metrics
    .lock()
    .map_err(|_| "async FFI completed metrics lock is poisoned".to_owned())?
    .clone();
  let queue_metrics: HashMap<FfiAsyncHandle, FfiAsyncTaskQueueMetrics> = runtime
    .queue
    .task_metrics_snapshot()
    .map_err(|error| error.to_string())?
    .into_iter()
    .collect();
  for (handle, state, resource) in runtime.registry.snapshot().map_err(|error| error.to_string())? {
    let NativeAsyncResource::Task(task) = resource else {
      continue;
    };
    if task.blocking.is_some() {
      continue;
    }
    let aggregate = modules.entry((task.lib_name.clone(), task.method.clone())).or_default();
    aggregate.add_task(state.lifecycle, queue_metrics.get(&handle).copied().unwrap_or_default());
    aggregate.add_outcomes(task_outcomes(&task)?);
  }
  Ok(modules)
}

fn module_metrics_json(metrics: &NativeAsyncModuleQueueMetrics) -> serde_json::Value {
  serde_json::json!({
    "activeTasks": metrics.active_tasks,
    "closingTasks": metrics.closing_tasks,
    "completedTasks": metrics.completed_tasks,
    "queuedEvents": metrics.queued_events,
    "queuedBytes": metrics.queued_bytes,
    "oldestQueuedAgeMs": metrics.oldest_age.map(|age| age.as_secs_f64() * 1000.0),
    "acceptedTotal": metrics.accepted_total,
    "coalescedTotal": metrics.coalesced_total,
    "queueFullTotal": metrics.queue_full_total,
    "dequeuedTotal": metrics.dequeued_total,
    "purgedTotal": metrics.purged_total,
    "cancelRequestedTotal": metrics.cancel_requested_total,
    "cancelSucceededTotal": metrics.cancel_succeeded_total,
    "cancelFailedTotal": metrics.cancel_failed_total,
    "deadlineTimeoutTotal": metrics.deadline_timeout_total,
  })
}

pub(super) fn native_async_metrics_json(runtime: &NativeAsyncRuntime) -> Result<String, String> {
  let modules = collect_native_async_module_metrics(runtime)?;
  let mut totals = NativeAsyncModuleQueueMetrics::default();
  let rows = modules
    .iter()
    .map(|((lib_name, method), metrics)| {
      totals.merge(metrics);
      let mut row = module_metrics_json(metrics);
      let object = row.as_object_mut().expect("module metrics JSON must be an object");
      object.insert("module".to_owned(), serde_json::Value::String(lib_name.clone()));
      object.insert("method".to_owned(), serde_json::Value::String(method.clone()));
      row
    })
    .collect::<Vec<_>>();
  serde_json::to_string(&serde_json::json!({
    "schemaVersion": 1,
    "units": { "age": "milliseconds", "bytes": "bytes" },
    "totals": module_metrics_json(&totals),
    "modules": rows,
  }))
  .map_err(|error| format!("failed to serialize native async FFI metrics: {error}"))
}

pub struct FfiMetricsReportOnDrop {
  enabled: bool,
}

impl FfiMetricsReportOnDrop {
  pub fn new(enabled: bool) -> Self {
    FFI_METRICS_ENABLED.store(enabled, Ordering::Relaxed);
    Self { enabled }
  }
}

impl Drop for FfiMetricsReportOnDrop {
  fn drop(&mut self) {
    if !self.enabled {
      return;
    }
    let Some(runtime) = NATIVE_ASYNC_RUNTIME.get() else {
      return;
    };
    match native_async_metrics_json(runtime) {
      Ok(report) => eprintln!("ffi-async-metrics: {report}"),
      Err(error) => eprintln!("[Warn] {error}"),
    }
    FFI_METRICS_ENABLED.store(false, Ordering::Relaxed);
  }
}
