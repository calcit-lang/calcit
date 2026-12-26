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

#[derive(Default)]
struct NativeHttpStreamState {
  next_id: i64,
  committed_in_scope: bool,
  active_writer_id: Option<i64>,
  bytes: Vec<u8>,
  text_only: bool,
}

std::thread_local! {
  static NATIVE_HTTP_STREAM_STATE: std::cell::RefCell<NativeHttpStreamState> =
    std::cell::RefCell::new(NativeHttpStreamState::default());
}

struct NativeHttpStreamScopeGuard;

impl Drop for NativeHttpStreamScopeGuard {
  fn drop(&mut self) {
    NATIVE_HTTP_STREAM_STATE.with(|cell| {
      let mut st = cell.borrow_mut();
      st.committed_in_scope = false;
      st.active_writer_id = None;
      st.bytes.clear();
      st.text_only = true;
    });
  }
}

fn is_valid_stream_header_name(name: &str) -> bool {
  !name.is_empty()
    && name.bytes().all(|byte| {
      byte.is_ascii_alphanumeric()
        || matches!(
          byte,
          b'!' | b'#' | b'$' | b'%' | b'&' | b'\'' | b'*' | b'+' | b'-' | b'.' | b'^' | b'_' | b'`' | b'|' | b'~'
        )
    })
}

fn is_valid_stream_header_value(value: &[u8]) -> bool {
  value.iter().all(|&byte| byte == b'\t' || (byte >= 0x20 && byte != 0x7f))
}

fn is_forbidden_stream_response_header(name: &str) -> bool {
  [
    "connection",
    "keep-alive",
    "proxy-connection",
    "transfer-encoding",
    "upgrade",
    "trailer",
  ]
  .iter()
  .any(|h| name.eq_ignore_ascii_case(h))
}

fn validate_native_stream_headers(headers: &CalcitList) -> Result<(), &'static str> {
  for item in headers.iter() {
    let Calcit::Struct(hdr) = item else {
      return Err("invalid HTTP response header entry");
    };
    let mut name_str: Option<&str> = None;
    let mut val_str: Option<&str> = None;
    for (tag, val) in hdr.struct_ref.fields.iter().zip(hdr.values.iter()) {
      match (tag.ref_str(), val) {
        ("name", Calcit::Str(s)) => name_str = Some(s.as_ref()),
        ("value", Calcit::Str(s)) => val_str = Some(s.as_ref()),
        _ => {}
      }
    }
    let (Some(name), Some(value)) = (name_str, val_str) else {
      return Err("invalid HTTP response header entry");
    };
    if name.eq_ignore_ascii_case("content-length") {
      return Err("streaming HTTP response cannot specify Content-Length header");
    }
    if !is_valid_stream_header_name(name)
      || !is_valid_stream_header_value(value.as_bytes())
      || is_forbidden_stream_response_header(name)
    {
      return Err("invalid or forbidden HTTP response header");
    }
  }
  Ok(())
}

pub fn http_stream_response(xs: &[Calcit], call_stack: &crate::call_stack::CallStackList) -> Result<Calcit, CalcitErr> {
  let [
    Calcit::StructDef(writer_def),
    Calcit::StructDef(resp_def),
    Calcit::EnumDef(body_def),
    Calcit::Number(status),
    Calcit::List(headers),
    callback,
  ] = xs
  else {
    return CalcitErr::err_str(
      CalcitErrKind::Type,
      "&http-stream-response! expected (HttpStreamWriter, HttpResponse, HttpBody, status, headers, callback)",
    );
  };

  let already_committed = NATIVE_HTTP_STREAM_STATE.with(|cell| cell.borrow().committed_in_scope);
  if already_committed {
    return crate::builtins::core_enum_value("Result", "err", vec![Calcit::new_str("response stream already committed")]);
  }

  if !status.is_finite() || status.fract() != 0.0 || !(*status >= 200.0 && *status <= 599.0) {
    return crate::builtins::core_enum_value(
      "Result",
      "err",
      vec![Calcit::new_str("invalid HTTP status code: expected integer in 200..599")],
    );
  }

  if let Err(msg) = validate_native_stream_headers(headers) {
    return crate::builtins::core_enum_value("Result", "err", vec![Calcit::new_str(msg)]);
  }

  let writer_id = NATIVE_HTTP_STREAM_STATE.with(|cell| {
    let mut st = cell.borrow_mut();
    st.next_id = st.next_id.wrapping_add(1).max(1);
    let id = st.next_id;
    st.committed_in_scope = true;
    st.active_writer_id = Some(id);
    st.bytes.clear();
    st.text_only = true;
    id
  });
  let _guard = NativeHttpStreamScopeGuard;

  let writer_val = Calcit::Struct(CalcitStructValue::from_values(
    std::sync::Arc::clone(writer_def),
    vec![Calcit::Number(writer_id as f64)],
  ));

  let cb_res = match callback {
    Calcit::Fn { info, .. } => crate::runner::run_fn(&[writer_val], info, call_stack)?,
    Calcit::Proc(proc) => crate::builtins::handle_proc(*proc, &[writer_val], call_stack)?,
    Calcit::Registered(alias) => crate::builtins::call_registered_proc(alias, vec![writer_val], call_stack)?,
    other => {
      return CalcitErr::err_str(
        CalcitErrKind::Type,
        format!("http-stream-response! expected a callback function, got: {other}"),
      );
    }
  };

  let (accumulated_bytes, text_only) = NATIVE_HTTP_STREAM_STATE.with(|cell| {
    let mut st = cell.borrow_mut();
    st.active_writer_id = None;
    (std::mem::take(&mut st.bytes), st.text_only)
  });

  if let Calcit::Enum(ev) = &cb_res
    && matches!(ev.tag.as_ref(), Calcit::Tag(t) if t.ref_str() == "err")
  {
    let err_msg = ev
      .extra
      .first()
      .cloned()
      .unwrap_or_else(|| Calcit::new_str("stream callback failed"));
    return crate::builtins::core_enum_value("Result", "err", vec![err_msg]);
  }

  let body_enum_def = Calcit::EnumDef(std::sync::Arc::clone(body_def));
  let body_val = if accumulated_bytes.is_empty() {
    new_named_enum_value(&[body_enum_def, Calcit::tag("empty")])?
  } else if text_only && let Ok(text) = String::from_utf8(accumulated_bytes.clone()) {
    new_named_enum_value(&[body_enum_def, Calcit::tag("text"), Calcit::new_str(text)])?
  } else {
    new_named_enum_value(&[body_enum_def, Calcit::tag("bytes"), Calcit::Buffer(accumulated_bytes.into())])?
  };

  let mut resp_values = Vec::with_capacity(resp_def.fields.len());
  for field_tag in resp_def.fields.iter() {
    match field_tag.ref_str() {
      "status" => resp_values.push(Calcit::Number(*status)),
      "headers" => resp_values.push(Calcit::List(std::sync::Arc::clone(headers))),
      "body" => resp_values.push(body_val.clone()),
      _ => resp_values.push(Calcit::Nil),
    }
  }
  let resp_val = Calcit::Struct(CalcitStructValue::from_values(std::sync::Arc::clone(resp_def), resp_values));
  crate::builtins::core_enum_value("Result", "ok", vec![resp_val])
}

fn extract_stream_writer_id(writer: &Calcit) -> Option<i64> {
  let Calcit::Struct(sv) = writer else {
    return None;
  };
  if sv.struct_ref.name.ref_str() != "HttpStreamWriter" {
    return None;
  }
  match sv.values.first() {
    Some(Calcit::Number(n)) if n.is_finite() && n.fract() == 0.0 => Some(*n as i64),
    _ => None,
  }
}

pub fn http_stream_write(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  let [writer, Calcit::Str(chunk)] = xs else {
    return CalcitErr::err_str(CalcitErrKind::Type, "&http-stream-write! expected (HttpStreamWriter, String)");
  };
  let Some(writer_id) = extract_stream_writer_id(writer) else {
    return CalcitErr::err_str(CalcitErrKind::Type, "&http-stream-write! expected an HttpStreamWriter");
  };
  let wrote = NATIVE_HTTP_STREAM_STATE.with(|cell| {
    let mut st = cell.borrow_mut();
    if st.active_writer_id != Some(writer_id) {
      return false;
    }
    st.bytes.extend_from_slice(chunk.as_bytes());
    true
  });
  if wrote {
    crate::builtins::core_enum_value("Result", "ok", vec![Calcit::Unit])
  } else {
    crate::builtins::core_enum_value(
      "Result",
      "err",
      vec![Calcit::new_str("stream write failed: writer is closed or inactive")],
    )
  }
}

pub fn http_stream_write_bytes(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  let [writer, Calcit::Buffer(chunk)] = xs else {
    return CalcitErr::err_str(CalcitErrKind::Type, "&http-stream-write-bytes! expected (HttpStreamWriter, Buffer)");
  };
  let Some(writer_id) = extract_stream_writer_id(writer) else {
    return CalcitErr::err_str(CalcitErrKind::Type, "&http-stream-write-bytes! expected an HttpStreamWriter");
  };
  let wrote = NATIVE_HTTP_STREAM_STATE.with(|cell| {
    let mut st = cell.borrow_mut();
    if st.active_writer_id != Some(writer_id) {
      return false;
    }
    st.text_only = false;
    st.bytes.extend_from_slice(chunk);
    true
  });
  if wrote {
    crate::builtins::core_enum_value("Result", "ok", vec![Calcit::Unit])
  } else {
    crate::builtins::core_enum_value(
      "Result",
      "err",
      vec![Calcit::new_str("stream write failed: writer is closed or inactive")],
    )
  }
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
