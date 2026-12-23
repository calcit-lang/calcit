use crate::builtins::option_value;
use std::env;
use std::fs;
use std::process::exit;
use std::sync::LazyLock;
use std::sync::RwLock;
#[cfg(not(target_arch = "wasm32"))]
use std::time::Duration;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use crate::{
  builtins::meta::{new_named_enum_value, type_of},
  calcit::{Calcit, CalcitErr, CalcitErrKind, CalcitList, CalcitProc, CalcitStructValue, format_proc_examples_hint},
};

const MAX_SECURE_RANDOM_BYTES: usize = 65_536;
const MAX_WAIT_MILLISECONDS: f64 = u32::MAX as f64;

#[derive(Clone, Debug, Copy, PartialEq, Eq)]
pub enum CliRunningMode {
  Eval,
  Js,
  Ir,
}

static STARTED_INSTANT: LazyLock<RwLock<Instant>> = LazyLock::new(|| RwLock::new(Instant::now()));
static CLI_RUNNING_MODE: LazyLock<RwLock<CliRunningMode>> = LazyLock::new(|| RwLock::new(CliRunningMode::Eval));

pub fn raise(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  let mut s = String::from("");
  for (idx, x) in xs.iter().enumerate() {
    if idx > 0 {
      s.push(' ');
    }
    s.push_str(&x.turn_string());
  }
  CalcitErr::err_str(CalcitErrKind::Effect, s)
}

/// Runtime endpoint for the compiler-known `todo!` placeholder.
///
/// Unlike `raise`, this has a fixed shape so preprocessing can reliably emit
/// E_TODO and tools can identify unfinished scaffolded definitions.
pub fn todo(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  match xs {
    [] => CalcitErr::err_str(CalcitErrKind::Effect, "TODO: implementation is pending"),
    [Calcit::Str(message)] => CalcitErr::err_str(CalcitErrKind::Effect, format!("TODO: {message}")),
    [_] => CalcitErr::err_str(CalcitErrKind::Type, "todo! expects an optional string message"),
    _ => CalcitErr::err_str(CalcitErrKind::Arity, "todo! expects 0~1 arguments"),
  }
}

/// Runtime endpoint for `unreachable!`.
///
/// Preprocessing folds the call site and the optional note into one String,
/// so the runtime form always carries exactly one message.
pub fn unreachable(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  match xs {
    [] => CalcitErr::err_str(CalcitErrKind::Effect, "unreachable! was reached"),
    [Calcit::Str(message)] => CalcitErr::err_str(CalcitErrKind::Effect, message.to_string()),
    [other] => CalcitErr::err_str(CalcitErrKind::Effect, format!("unreachable! was reached: {}", other.turn_string())),
    _ => CalcitErr::err_str(CalcitErrKind::Arity, "unreachable! expects 0~1 arguments"),
  }
}

pub fn init_effects_states() {
  // trigger lazy instant
  let _eff = STARTED_INSTANT.read().expect("read instant");
}

pub fn monotonic_time_ms(_xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  let now = Instant::now();
  let started = STARTED_INSTANT.read().expect("read instant").to_owned();

  let time = match now.checked_duration_since(started) {
    Some(n) => (n.as_micros() as f64) / 1000.0,
    None => {
      eprintln!("[Warn] got no monotonic time from: {started:?} -> {now:?}");
      0.0
    }
  };

  Ok(Calcit::Number(time))
}

pub fn modify_cli_running_mode(mode: CliRunningMode) -> Result<(), String> {
  *CLI_RUNNING_MODE.write().expect("set mode") = mode;
  Ok(())
}

pub fn current_cli_running_mode() -> CliRunningMode {
  *CLI_RUNNING_MODE.read().expect("read mode")
}

pub fn calcit_running_mode(_xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  let mode = CLI_RUNNING_MODE.read().expect("read mode").to_owned();
  match mode {
    CliRunningMode::Eval => Ok(Calcit::tag("eval")),
    CliRunningMode::Js => Ok(Calcit::tag("js")),
    CliRunningMode::Ir => Ok(Calcit::tag("ir")),
  }
}

/// is evaluating in Rust, not for js
pub fn is_rust_eval() -> bool {
  let mode = CLI_RUNNING_MODE.read().expect("read mode").to_owned();
  matches!(mode, CliRunningMode::Eval)
}

pub fn call_get_calcit_backend(_xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  Ok(Calcit::tag("rust"))
}

pub fn quit(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  match xs {
    [Calcit::Number(n)] if n.is_finite() && n.fract() == 0.0 && (0.0..=255.0).contains(n) => exit(*n as i32),
    [Calcit::Number(n)] => CalcitErr::err_str(
      CalcitErrKind::Type,
      format!("quit requires an integer exit code in 0..255, got: {n}"),
    ),
    [a] => {
      let msg = format!(
        "quit requires an integer exit code in 0..255, but received: {}",
        type_of(std::slice::from_ref(a))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::Quit).unwrap_or_default();
      CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
    }
    _ => CalcitErr::err_str(CalcitErrKind::Arity, format!("quit expected 1 argument, got {}", xs.len())),
  }
}

pub fn get_env(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() > 2 {
    return CalcitErr::err_str(CalcitErrKind::Arity, "get-env get 1~2 arguments");
  }
  match xs.first() {
    Some(Calcit::Str(s)) => match env::var(&**s) {
      Ok(v) => option_value::some(Calcit::Str(v.into())),
      // A missing variable is the ordinary `none` case and stays silent.
      Err(env::VarError::NotPresent) => option_value::none(),
      Err(e @ env::VarError::NotUnicode(_)) => CalcitErr::err_str(
        CalcitErrKind::Type,
        format!("get-env {s}: environment value is not valid unicode: {e}"),
      ),
    },
    Some(a) => {
      let msg = format!(
        "get-env requires a string (environment variable name), but received: {}",
        type_of(std::slice::from_ref(a))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::GetEnv).unwrap_or_default();
      CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
    }
    None => CalcitErr::err_str(CalcitErrKind::Arity, "get-env expected an argument, got nothing"),
  }
}

static CLI_ARGS_OVERRIDE: RwLock<Option<Vec<std::ffi::OsString>>> = RwLock::new(None);

/// Override the argument list returned by `get-args` (used by `--script` and `--` passthrough).
/// Passing `None` restores the default `std::env::args_os()` behavior.
pub fn set_cli_args_override(args: Option<Vec<std::ffi::OsString>>) {
  let mut guard = CLI_ARGS_OVERRIDE.write().expect("CLI_ARGS_OVERRIDE lock should not be poisoned");
  *guard = args;
}

pub fn get_args(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if !xs.is_empty() {
    return CalcitErr::err_str(CalcitErrKind::Arity, format!("get-args expected no arguments, got {}", xs.len()));
  }
  let raw_args: Vec<std::ffi::OsString> = {
    let guard = CLI_ARGS_OVERRIDE.read().expect("CLI_ARGS_OVERRIDE lock should not be poisoned");
    match guard.as_ref() {
      Some(overridden) => overridden.clone(),
      None => env::args_os().collect(),
    }
  };
  let args = raw_args
    .into_iter()
    .map(|arg| {
      arg
        .into_string()
        .map(|text| Calcit::Str(text.into()))
        .map_err(|_| CalcitErr::use_str(CalcitErrKind::Effect, "get-args received a non-UTF-8 argument"))
    })
    .collect::<Result<Vec<_>, _>>()?;
  Ok(Calcit::from(CalcitList::from(args.as_slice())))
}

pub fn cwd(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if !xs.is_empty() {
    return CalcitErr::err_str(CalcitErrKind::Arity, format!("cwd expected no arguments, got {}", xs.len()));
  }
  let dir = env::current_dir().map_err(|e| CalcitErr::use_str(CalcitErrKind::Effect, format!("cwd failed: {e}")))?;
  let path = dir
    .into_os_string()
    .into_string()
    .map_err(|_| CalcitErr::use_str(CalcitErrKind::Effect, "cwd path is not valid UTF-8"))?;
  Ok(Calcit::Str(path.into()))
}

pub fn env_map(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if !xs.is_empty() {
    return CalcitErr::err_str(CalcitErrKind::Arity, format!("env-map expected no arguments, got {}", xs.len()));
  }
  let mut map = rpds::HashTrieMap::new_sync();
  for (key, value) in env::vars_os() {
    let key = key
      .into_string()
      .map_err(|_| CalcitErr::use_str(CalcitErrKind::Effect, "env-map encountered a non-UTF-8 variable name"))?;
    let value = value
      .into_string()
      .map_err(|_| CalcitErr::use_str(CalcitErrKind::Effect, format!("env-map {key}: value is not valid UTF-8")))?;
    map.insert_mut(Calcit::Str(key.into()), Calcit::Str(value.into()));
  }
  Ok(Calcit::Map(map))
}

pub fn stdin_tty(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  use std::io::IsTerminal;
  if !xs.is_empty() {
    return CalcitErr::err_str(CalcitErrKind::Arity, format!("stdin-tty? expected no arguments, got {}", xs.len()));
  }
  Ok(Calcit::Bool(std::io::stdin().is_terminal()))
}

pub fn stdout_tty(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  use std::io::IsTerminal;
  if !xs.is_empty() {
    return CalcitErr::err_str(CalcitErrKind::Arity, format!("stdout-tty? expected no arguments, got {}", xs.len()));
  }
  Ok(Calcit::Bool(std::io::stdout().is_terminal()))
}

pub fn read_stdin_line(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  use std::io::BufRead;
  if !xs.is_empty() {
    return CalcitErr::err_str(
      CalcitErrKind::Arity,
      format!("read-stdin-line expected no arguments, got {}", xs.len()),
    );
  }
  let mut line = String::new();
  let bytes_read = std::io::stdin()
    .lock()
    .read_line(&mut line)
    .map_err(|e| CalcitErr::use_str(CalcitErrKind::Effect, format!("read-stdin-line failed: {e}")))?;
  if bytes_read == 0 {
    return option_value::none();
  }
  if line.ends_with('\n') {
    line.pop();
    if line.ends_with('\r') {
      line.pop();
    }
  }
  option_value::some(Calcit::Str(line.into()))
}

pub fn unix_time_ms(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if !xs.is_empty() {
    return CalcitErr::err_str(
      CalcitErrKind::Arity,
      format!("unix-time-ms expected no arguments, got {}", xs.len()),
    );
  }
  let millis = SystemTime::now()
    .duration_since(UNIX_EPOCH)
    .map_err(|e| CalcitErr::use_str(CalcitErrKind::Effect, format!("unix-time-ms failed: {e}")))?
    .as_millis() as f64;
  Ok(Calcit::Number(millis))
}

/// Block the current thread for a portable integral millisecond duration.
pub fn wait_ms(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  let [
    result_type @ Calcit::EnumDef(_),
    Calcit::Number(milliseconds),
    Calcit::Str(_host_error),
  ] = xs
  else {
    return CalcitErr::err_str(
      CalcitErrKind::Type,
      "&wait-ms expected the Result enum definition, a millisecond duration, and a host error prefix",
    );
  };
  let result =
    if !milliseconds.is_finite() || milliseconds.fract() != 0.0 || *milliseconds < 0.0 || *milliseconds > MAX_WAIT_MILLISECONDS {
      new_named_enum_value(&[
        result_type.to_owned(),
        Calcit::tag("err"),
        Calcit::new_str(format!(
          "wait-ms expected an integer millisecond duration in 0..{}, got: {milliseconds}",
          u32::MAX
        )),
      ])
    } else {
      #[cfg(not(target_arch = "wasm32"))]
      let result = {
        if *milliseconds > 0.0 {
          std::thread::sleep(Duration::from_millis(*milliseconds as u64));
        }
        new_named_enum_value(&[result_type.to_owned(), Calcit::tag("ok"), Calcit::Unit])
      };
      #[cfg(target_arch = "wasm32")]
      let result = new_named_enum_value(&[
        result_type.to_owned(),
        Calcit::tag("err"),
        Calcit::new_str(format!("{_host_error}: native interpreter blocking wait is unavailable on wasm32")),
      ]);
      result
    }?;
  Ok(result)
}

/// Fill a Buffer from the operating system CSPRNG and preserve expected failures as Result values.
pub fn secure_random_bytes(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  let [result_type @ Calcit::EnumDef(_), Calcit::Number(size), Calcit::Str(host_error)] = xs else {
    return CalcitErr::err_str(
      CalcitErrKind::Type,
      "&secure-random-bytes expected the Result enum definition, a byte count, and a host error message",
    );
  };
  let result = if !size.is_finite() || size.fract() != 0.0 || *size < 0.0 || *size > MAX_SECURE_RANDOM_BYTES as f64 {
    new_named_enum_value(&[
      result_type.to_owned(),
      Calcit::tag("err"),
      Calcit::new_str(format!(
        "secure-random-bytes expected an integer byte count in 0..{MAX_SECURE_RANDOM_BYTES}, got: {size}"
      )),
    ])
  } else {
    #[cfg(not(target_arch = "wasm32"))]
    let result = {
      let mut bytes = vec![0; *size as usize];
      match getrandom::fill(&mut bytes) {
        Ok(()) => new_named_enum_value(&[result_type.to_owned(), Calcit::tag("ok"), Calcit::Buffer(bytes.into())]),
        Err(error) => new_named_enum_value(&[
          result_type.to_owned(),
          Calcit::tag("err"),
          Calcit::new_str(format!("{host_error}: {error}")),
        ]),
      }
    };
    #[cfg(target_arch = "wasm32")]
    let result = new_named_enum_value(&[
      result_type.to_owned(),
      Calcit::tag("err"),
      Calcit::new_str(format!("{host_error}: native interpreter CSPRNG is unavailable on wasm32")),
    ]);
    result
  }?;
  Ok(result)
}

pub fn read_file(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  match xs.first() {
    Some(Calcit::Str(s)) => match fs::read_to_string(&**s) {
      Ok(content) => Ok(Calcit::Str(content.into())),
      Err(e) => CalcitErr::err_str(CalcitErrKind::Effect, format!("read-file failed at {}: {e}", &**s)),
    },
    Some(a) => {
      let msg = format!(
        "read-file requires a string (file path), but received: {}",
        type_of(std::slice::from_ref(a))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::ReadFile).unwrap_or_default();
      CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
    }
    None => CalcitErr::err_str(CalcitErrKind::Arity, "read-file expected a filename, got nothing"),
  }
}

/// Read UTF-8 text and preserve filesystem failures as nominal Result values.
pub fn fs_read_text(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  let [result_type @ Calcit::EnumDef(_), Calcit::Str(path), Calcit::Str(host_error)] = xs else {
    return CalcitErr::err_str(
      CalcitErrKind::Type,
      "&fs-read-text expected the Result enum definition, a path string, and a host error prefix",
    );
  };
  let result = match fs::read_to_string(&**path) {
    Ok(content) => new_named_enum_value(&[result_type.to_owned(), Calcit::tag("ok"), Calcit::new_str(content)]),
    Err(error) => new_named_enum_value(&[
      result_type.to_owned(),
      Calcit::tag("err"),
      Calcit::new_str(format!("{host_error}: {error}")),
    ]),
  }?;
  Ok(result)
}

pub fn fs_read_bytes(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  let [result @ Calcit::EnumDef(_), Calcit::Str(path), Calcit::Str(message)] = xs else {
    return CalcitErr::err_str(CalcitErrKind::Type, "&fs-read-bytes expected Result, path, and error prefix");
  };
  match fs::read(&**path) {
    Ok(bytes) => new_named_enum_value(&[result.clone(), Calcit::tag("ok"), Calcit::Buffer(bytes.into())]),
    Err(error) => new_named_enum_value(&[result.clone(), Calcit::tag("err"), Calcit::new_str(format!("{message}: {error}"))]),
  }
}

pub fn fs_write_bytes(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  let [
    result @ Calcit::EnumDef(_),
    Calcit::Str(path),
    Calcit::Buffer(bytes),
    Calcit::Str(message),
  ] = xs
  else {
    return CalcitErr::err_str(
      CalcitErrKind::Type,
      "&fs-write-bytes expected Result, path, Buffer, and error prefix",
    );
  };
  match fs::write(&**path, bytes.as_ref()) {
    Ok(()) => new_named_enum_value(&[result.clone(), Calcit::tag("ok"), Calcit::Unit]),
    Err(error) => new_named_enum_value(&[result.clone(), Calcit::tag("err"), Calcit::new_str(format!("{message}: {error}"))]),
  }
}

pub fn fs_exists(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  let [Calcit::Str(path)] = xs else {
    return CalcitErr::err_str(CalcitErrKind::Type, "&fs-exists? expected a path string");
  };
  Ok(Calcit::Bool(std::path::Path::new(&**path).exists()))
}

pub fn fs_create_dir_all(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  let [result @ Calcit::EnumDef(_), Calcit::Str(path), Calcit::Str(message)] = xs else {
    return CalcitErr::err_str(CalcitErrKind::Type, "&fs-create-dir-all expected Result, path, and error prefix");
  };
  match fs::create_dir_all(&**path) {
    Ok(()) => new_named_enum_value(&[result.clone(), Calcit::tag("ok"), Calcit::Unit]),
    Err(error) => new_named_enum_value(&[result.clone(), Calcit::tag("err"), Calcit::new_str(format!("{message}: {error}"))]),
  }
}

pub fn fs_remove_file(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  let [result @ Calcit::EnumDef(_), Calcit::Str(path), Calcit::Str(message)] = xs else {
    return CalcitErr::err_str(CalcitErrKind::Type, "&fs-remove-file expected Result, path, and error prefix");
  };
  match fs::remove_file(&**path) {
    Ok(()) => new_named_enum_value(&[result.clone(), Calcit::tag("ok"), Calcit::Unit]),
    Err(error) => new_named_enum_value(&[result.clone(), Calcit::tag("err"), Calcit::new_str(format!("{message}: {error}"))]),
  }
}

pub fn fs_rename(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  let [
    result @ Calcit::EnumDef(_),
    Calcit::Str(from),
    Calcit::Str(to),
    Calcit::Str(message),
  ] = xs
  else {
    return CalcitErr::err_str(
      CalcitErrKind::Type,
      "&fs-rename expected Result, source path, destination path, and error prefix",
    );
  };
  match fs::rename(&**from, &**to) {
    Ok(()) => new_named_enum_value(&[result.clone(), Calcit::tag("ok"), Calcit::Unit]),
    Err(error) => new_named_enum_value(&[result.clone(), Calcit::tag("err"), Calcit::new_str(format!("{message}: {error}"))]),
  }
}

/// Consume bounded stdin without replacing malformed UTF-8 or closing fd 0.
pub fn read_stdin_text(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  use std::io::Read;
  let [result_type @ Calcit::EnumDef(_), Calcit::Str(host_error)] = xs else {
    return CalcitErr::err_str(CalcitErrKind::Type, "&read-stdin-text expected Result and a host error message");
  };
  const LIMIT: usize = 4 * 1024 * 1024;
  let mut bytes = Vec::new();
  let result = std::io::stdin().lock().take((LIMIT + 1) as u64).read_to_end(&mut bytes);
  let content = result
    .ok()
    .filter(|_| bytes.len() <= LIMIT)
    .and_then(|_| String::from_utf8(bytes).ok());
  match content {
    Some(text) => new_named_enum_value(&[result_type.to_owned(), Calcit::tag("ok"), Calcit::new_str(text)]),
    None => new_named_enum_value(&[result_type.to_owned(), Calcit::tag("err"), Calcit::Str(host_error.to_owned())]),
  }
}

/// Collect child paths (optionally recursively without following symlinks) as UTF-8 strings.
fn collect_utf8_dir_paths(dir: &std::path::Path, recursive: bool, paths: &mut Vec<String>) -> Result<(), String> {
  let entries = fs::read_dir(dir).map_err(|error| error.to_string())?;
  for entry in entries {
    let entry = entry.map_err(|error| error.to_string())?;
    let entry_path = entry.path();
    let text = entry_path
      .clone()
      .into_os_string()
      .into_string()
      .map_err(|_| String::from("directory entry is not valid UTF-8"))?;
    paths.push(text);
    if recursive && entry.file_type().map_err(|error| error.to_string())?.is_dir() {
      collect_utf8_dir_paths(&entry_path, true, paths)?;
    }
  }
  Ok(())
}

/// List immediate or recursive children as nominal filesystem paths and preserve host failures as Result values.
pub fn fs_read_dir(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if !(4..=5).contains(&xs.len()) {
    return CalcitErr::err_str(
      CalcitErrKind::Arity,
      format!("&fs-read-dir expected 4 or 5 arguments, got {}", xs.len()),
    );
  }
  let (result_type, path_type, path, host_error, recursive) = match xs {
    [
      result_type @ Calcit::EnumDef(_),
      Calcit::StructDef(path_type),
      Calcit::Str(path),
      Calcit::Str(host_error),
    ] => (result_type, path_type, path, host_error, false),
    [
      result_type @ Calcit::EnumDef(_),
      Calcit::StructDef(path_type),
      Calcit::Str(path),
      Calcit::Str(host_error),
      Calcit::Bool(recursive),
    ] => (result_type, path_type, path, host_error, *recursive),
    _ => {
      return CalcitErr::err_str(
        CalcitErrKind::Type,
        "&fs-read-dir expected Result and FsPath definitions, a path string, a host error prefix, and an optional boolean recursive flag",
      );
    }
  };
  let mut paths = vec![];
  let result = match collect_utf8_dir_paths(std::path::Path::new(&**path), recursive, &mut paths) {
    Ok(()) => {
      paths.sort();
      let values = paths
        .into_iter()
        .map(|child| Calcit::Struct(CalcitStructValue::from_values(path_type.to_owned(), vec![Calcit::new_str(child)])))
        .collect::<Vec<_>>();
      new_named_enum_value(&[result_type.to_owned(), Calcit::tag("ok"), Calcit::from(values)])
    }
    Err(detail) => new_named_enum_value(&[
      result_type.to_owned(),
      Calcit::tag("err"),
      Calcit::new_str(format!("{host_error}: {detail}")),
    ]),
  }?;
  Ok(result)
}

pub fn read_dir(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() > 2 {
    return CalcitErr::err_str(
      CalcitErrKind::Arity,
      format!("read-dir expected 1 or 2 arguments, got {}", xs.len()),
    );
  }
  let (path, recursive) = match (xs.first(), xs.get(1)) {
    (Some(Calcit::Str(path)), None) => (path, false),
    (Some(Calcit::Str(path)), Some(Calcit::Bool(recursive))) => (path, *recursive),
    (Some(path), recursive) => {
      return CalcitErr::err_str(
        CalcitErrKind::Type,
        format!(
          "read-dir requires a string path and an optional boolean, but received: {}{}",
          type_of(std::slice::from_ref(path))?.lisp_str(),
          recursive.map_or_else(String::new, |x| format!(" and {}", x.lisp_str()))
        ),
      );
    }
    (None, _) => return CalcitErr::err_str(CalcitErrKind::Arity, "read-dir expected a directory path, got nothing"),
  };

  fn collect_paths(path: &std::path::Path, recursive: bool, paths: &mut Vec<String>) -> Result<(), std::io::Error> {
    for entry in fs::read_dir(path)? {
      let entry = entry?;
      let entry_path = entry.path();
      paths.push(entry_path.to_string_lossy().to_string());
      if recursive && entry.file_type()?.is_dir() {
        collect_paths(&entry_path, true, paths)?;
      }
    }
    Ok(())
  }

  let mut paths = vec![];
  collect_paths(std::path::Path::new(&**path), recursive, &mut paths)
    .map_err(|e| CalcitErr::use_str(CalcitErrKind::Effect, format!("read-dir failed at {}: {e}", &**path)))?;
  paths.sort();
  Ok(Calcit::from(
    paths.into_iter().map(|path| Calcit::Str(path.into())).collect::<Vec<_>>(),
  ))
}

pub fn write_file(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  match (xs.first(), xs.get(1)) {
    (Some(Calcit::Str(path)), Some(Calcit::Str(content))) => match fs::write(&**path, &**content) {
      Ok(_) => Ok(Calcit::Unit),
      Err(e) => CalcitErr::err_str(CalcitErrKind::Effect, format!("write-file failed at {}: {e}", &**path)),
    },
    (Some(a), Some(b)) => {
      let msg = format!(
        "write-file requires 2 strings (path and content), but received: {} and {}",
        type_of(std::slice::from_ref(a))?.lisp_str(),
        type_of(std::slice::from_ref(b))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::WriteFile).unwrap_or_default();
      CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
    }
    (a, b) => {
      let msg = format!(
        "write-file requires 2 arguments (path and content), but received: {} arguments",
        if a.is_none() {
          0
        } else if b.is_none() {
          1
        } else {
          2
        }
      );
      let hint = format_proc_examples_hint(&CalcitProc::WriteFile).unwrap_or_default();
      CalcitErr::err_str_with_hint(CalcitErrKind::Arity, msg, hint)
    }
  }
}

/// Write UTF-8 text and preserve filesystem failures as nominal Result values.
pub fn fs_write_text(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  let [
    result_type @ Calcit::EnumDef(_),
    Calcit::Str(path),
    Calcit::Str(content),
    Calcit::Str(host_error),
  ] = xs
  else {
    return CalcitErr::err_str(
      CalcitErrKind::Type,
      "&fs-write-text expected the Result enum definition, path and content strings, and a host error prefix",
    );
  };
  let result = match fs::write(&**path, &**content) {
    Ok(()) => new_named_enum_value(&[result_type.to_owned(), Calcit::tag("ok"), Calcit::Unit]),
    Err(error) => new_named_enum_value(&[
      result_type.to_owned(),
      Calcit::tag("err"),
      Calcit::new_str(format!("{host_error}: {error}")),
    ]),
  }?;
  Ok(result)
}

#[cfg(test)]
mod tests {
  use super::{todo, write_file};
  use crate::calcit::Calcit;

  #[test]
  fn todo_runtime_error_has_a_stable_prefix() {
    let error = todo(&[Calcit::new_str("finish this")]).expect_err("todo must not return a value");
    assert!(error.to_string().contains("TODO: finish this"));
  }

  #[test]
  fn todo_runtime_error_has_a_default_message() {
    let error = todo(&[]).expect_err("todo must not return a value");
    assert!(error.to_string().contains("TODO: implementation is pending"));
  }

  #[test]
  fn write_file_returns_unit_after_success() {
    let path = std::env::temp_dir().join(format!("calcit-write-file-unit-{}", std::process::id()));
    let result =
      write_file(&[Calcit::new_str(path.to_string_lossy()), Calcit::new_str("unit contract")]).expect("write-file should succeed");

    assert!(matches!(result, Calcit::Unit));
    assert_eq!(std::fs::read_to_string(&path).expect("read test file"), "unit contract");
    std::fs::remove_file(path).expect("remove test file");
  }
}
