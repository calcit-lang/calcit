use std::path::{Path, PathBuf};
use std::process;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;
use std::time::Instant;

use calcit_core::data::edn::sanitize_edn_for_format;
use cirru_edn::Edn;

static TRACE_FFI: AtomicBool = AtomicBool::new(false);
static TRACE_FFI_EVENT_ID: AtomicUsize = AtomicUsize::new(1);
static TRACE_FFI_STARTED: LazyLock<Instant> = LazyLock::new(Instant::now);

#[allow(dead_code)]
pub fn set_trace_ffi(v: bool) {
  TRACE_FFI.store(v, Ordering::Relaxed);
  if v {
    let cwd = std::env::current_dir()
      .map(|p| p.display().to_string())
      .unwrap_or_else(|_| "<unknown-cwd>".to_string());
    let exe = std::env::current_exe()
      .map(|p| p.display().to_string())
      .unwrap_or_else(|_| "<unknown-exe>".to_string());
    trace_ffi_event(
      "enable",
      format!(
        "cwd={cwd} exe={exe} buffer={} async={} resource={} host={}",
        calcit_core::wasm::ffi_abi::BUFFER_PROTOCOL_VERSION,
        calcit_core::wasm::ffi_abi::ASYNC_PROTOCOL_VERSION,
        calcit_core::wasm::ffi_abi::RESOURCE_PROTOCOL_VERSION,
        std::env::consts::OS,
      ),
    );
  }
}

pub(super) fn should_trace_ffi() -> bool {
  TRACE_FFI.load(Ordering::Relaxed)
}

pub(super) fn format_edn_args_for_trace(args: &[Edn]) -> String {
  let sanitized: Vec<Edn> = args.iter().map(sanitize_edn_for_format).collect();
  match cirru_edn::format(&Edn::List(cirru_edn::EdnListView(sanitized)), true) {
    Ok(s) => s.trim().to_owned(),
    Err(e) => format!("<failed to format ffi args: {e}>"),
  }
}

pub(super) fn resolve_trace_path(lib_name: &str) -> String {
  let path = Path::new(lib_name);
  let resolved: PathBuf = if path.is_absolute() {
    path.to_path_buf()
  } else {
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")).join(path)
  };

  match resolved.canonicalize() {
    Ok(p) => p.display().to_string(),
    Err(_) => resolved.display().to_string(),
  }
}

pub(super) fn emit_ffi_trace(label: &str, message: std::fmt::Arguments<'_>) {
  let event_id = TRACE_FFI_EVENT_ID.fetch_add(1, Ordering::Relaxed);
  let elapsed_ms = TRACE_FFI_STARTED.elapsed().as_secs_f64() * 1000.0;
  eprintln!(
    "[ffi #{event_id} +{elapsed_ms:.3}ms pid={} tid={:?}] {label} {message}",
    process::id(),
    thread::current().id(),
  );
}

macro_rules! trace_ffi {
  ($label:expr, $($arg:tt)*) => {
    if $crate::injection::trace::should_trace_ffi() {
      $crate::injection::trace::emit_ffi_trace($label, format_args!($($arg)*));
    }
  };
}
pub(super) use trace_ffi;

pub(super) fn trace_ffi_event(label: &str, message: impl AsRef<str>) {
  trace_ffi!(label, "{}", message.as_ref());
}

pub(super) fn trace_ffi_resource_event(label: &str, lib_name: &str, handle: u64, generation: u64, status: i32) {
  trace_ffi!(label, "lib={lib_name} handle={handle} generation={generation} status={status}");
}
