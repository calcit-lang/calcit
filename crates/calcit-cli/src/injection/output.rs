use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};

use calcit_core::{
  calcit::{Calcit, CalcitErr},
  call_stack::CallStackList,
  runner,
};

static STDOUT_TO_STDERR: AtomicBool = AtomicBool::new(false);
static SILENCE_PROGRAM_OUTPUT: AtomicBool = AtomicBool::new(false);

#[allow(dead_code)]
pub fn set_stdout_to_stderr(v: bool) {
  STDOUT_TO_STDERR.store(v, Ordering::Relaxed);
}

#[allow(dead_code)]
pub fn set_program_output_silenced(v: bool) {
  SILENCE_PROGRAM_OUTPUT.store(v, Ordering::Relaxed);
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedMacroDiagnostic {
  pub macro_name: String,
  pub location: calcit_core::calcit::NodeLocation,
  pub message: String,
}

thread_local! {
  static MACRO_DIAGNOSTIC_CAPTURE: RefCell<Option<Vec<CapturedMacroDiagnostic>>> = const { RefCell::new(None) };
}

#[allow(dead_code)]
pub struct MacroDiagnosticCaptureGuard {
  previous: Option<Vec<CapturedMacroDiagnostic>>,
}

#[allow(dead_code)]
impl MacroDiagnosticCaptureGuard {
  /// Capture locatable compile-time project macro logs on the current thread
  /// while keeping general program output silenced.
  pub fn new() -> Self {
    let previous = MACRO_DIAGNOSTIC_CAPTURE.with(|cell| cell.borrow_mut().replace(Vec::new()));
    Self { previous }
  }
}

impl Default for MacroDiagnosticCaptureGuard {
  fn default() -> Self {
    Self::new()
  }
}

impl Drop for MacroDiagnosticCaptureGuard {
  fn drop(&mut self) {
    let previous = self.previous.take();
    MACRO_DIAGNOSTIC_CAPTURE.with(|cell| {
      *cell.borrow_mut() = previous;
    });
  }
}

#[allow(dead_code)]
pub fn take_captured_macro_diagnostics() -> Vec<CapturedMacroDiagnostic> {
  MACRO_DIAGNOSTIC_CAPTURE.with(|cell| cell.borrow_mut().as_mut().map(std::mem::take).unwrap_or_default())
}

fn try_capture_project_macro_diagnostic(message: &str) -> bool {
  let is_capturing = MACRO_DIAGNOSTIC_CAPTURE.with(|cell| cell.borrow().is_some());
  if !is_capturing {
    return false;
  }
  let Some(context) = runner::macro_capability::current_macro_context() else {
    return false;
  };
  if !context.compile_time {
    return false;
  }
  let Some((macro_ns, _)) = context.macro_name.split_once('/') else {
    return false;
  };
  if !runner::preprocess::is_project_namespace(macro_ns) {
    return false;
  }
  let Some(location) = context
    .call_location
    .filter(|location| location.def.as_ref() != calcit_core::calcit::GENERATED_DEF)
  else {
    return false;
  };
  MACRO_DIAGNOSTIC_CAPTURE.with(|cell| {
    if let Some(buffer) = cell.borrow_mut().as_mut() {
      buffer.push(CapturedMacroDiagnostic {
        macro_name: context.macro_name.to_string(),
        location,
        message: message.to_owned(),
      });
      true
    } else {
      false
    }
  })
}

fn format_println_args(xs: Vec<Calcit>) -> String {
  let mut s = String::new();
  for (idx, x) in xs.into_iter().enumerate() {
    if idx > 0 {
      s.push(' ');
    }
    s.push_str(&x.turn_string());
  }
  s
}

pub fn stdout_println(xs: Vec<Calcit>, _call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
  let s = format_println_args(xs);
  if try_capture_project_macro_diagnostic(&s) {
    return Ok(Calcit::Unit);
  }
  if SILENCE_PROGRAM_OUTPUT.load(Ordering::Relaxed) {
    return Ok(Calcit::Unit);
  }
  if STDOUT_TO_STDERR.load(Ordering::Relaxed) {
    eprintln!("{s}");
  } else {
    println!("{s}");
  }
  Ok(Calcit::Unit)
}

pub fn stderr_println(xs: Vec<Calcit>, _call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
  let s = format_println_args(xs);
  if try_capture_project_macro_diagnostic(&s) {
    return Ok(Calcit::Unit);
  }
  if !SILENCE_PROGRAM_OUTPUT.load(Ordering::Relaxed) {
    eprintln!("{s}");
  }
  Ok(Calcit::Unit)
}
