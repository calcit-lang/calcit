//! Compile-time purity checks for `defmacro` bodies.
//!
//! Macros must remain deterministic AST rewriters. Impure host IO, clock/env
//! reads, global state mutation, and JS/Native FFI calls inside a macro's
//! executable compile-time body are rejected with `E_MACRO_CAPABILITY`.
//! Quoted template code inside `quote` / `quasiquote` is generated for runtime
//! and is exempt, except for `~` / `~@` unquotes inside `quasiquote` which DO
//! execute at macro expansion time.
//!
//! Compile-time file reads (`read-file`, `fs-path:read-text`,
//! `fs-path:read-bytes`) are rejected with `E_MACRO_CAPABILITY`,
//! pointing users to `include-text` / `include-bytes`.

use crate::calcit::{self, Calcit, CalcitErr, CalcitErrKind, CalcitProc, CalcitSyntax, MethodKind, NodeLocation};
use crate::call_stack::CallStackList;
use crate::program;

pub const MACRO_IMPURE_EFFECT_ERROR: &str = "E_MACRO_CAPABILITY";
pub const MACRO_IMPURE_READ_FILE_ERROR: &str = "E_MACRO_CAPABILITY";

enum PurityFinding {
  Impure(String),
  ReadFile(String),
}

fn classify_node(node: &Calcit) -> Option<PurityFinding> {
  match node {
    Calcit::Proc(proc) => match proc {
      CalcitProc::WriteFile => Some(PurityFinding::Impure("write-file".to_owned())),
      CalcitProc::NativeFsWriteText => Some(PurityFinding::Impure("fs-path:write-text!".to_owned())),
      CalcitProc::NativeFsWriteBytes => Some(PurityFinding::Impure("fs-path:write-bytes!".to_owned())),
      CalcitProc::NativeFsCreateDirAll => Some(PurityFinding::Impure("fs-path:create-dir-all!".to_owned())),
      CalcitProc::NativeFsRemoveFile => Some(PurityFinding::Impure("fs-path:remove-file!".to_owned())),
      CalcitProc::NativeFsRename => Some(PurityFinding::Impure("fs-path:rename!".to_owned())),
      CalcitProc::Quit => Some(PurityFinding::Impure("quit!".to_owned())),
      CalcitProc::GetEnv => Some(PurityFinding::Impure("get-env".to_owned())),
      CalcitProc::NativeCwd => Some(PurityFinding::Impure("cwd".to_owned())),
      CalcitProc::NativeEnvMap => Some(PurityFinding::Impure("env-map".to_owned())),
      CalcitProc::NativeStdinTty => Some(PurityFinding::Impure("stdin-tty?".to_owned())),
      CalcitProc::NativeStdoutTty => Some(PurityFinding::Impure("stdout-tty?".to_owned())),
      CalcitProc::NativeReadStdinLine => Some(PurityFinding::Impure("read-stdin-line".to_owned())),
      CalcitProc::UnixTimeMs => Some(PurityFinding::Impure("unix-time-ms".to_owned())),
      CalcitProc::MonotonicTimeMs => Some(PurityFinding::Impure("monotonic-time-ms".to_owned())),
      CalcitProc::NativeSecureRandomBytes => Some(PurityFinding::Impure("secure-random-bytes".to_owned())),
      CalcitProc::NativeReadStdinText => Some(PurityFinding::Impure("read-stdin-text".to_owned())),
      CalcitProc::NativeWaitMs => Some(PurityFinding::Impure("wait-ms".to_owned())),
      CalcitProc::ReadFile => Some(PurityFinding::ReadFile("read-file".to_owned())),
      CalcitProc::NativeFsReadText => Some(PurityFinding::ReadFile("fs-path:read-text".to_owned())),
      CalcitProc::NativeFsReadBytes => Some(PurityFinding::ReadFile("fs-path:read-bytes".to_owned())),
      CalcitProc::NativeFsExists => Some(PurityFinding::ReadFile("fs-path:exists?".to_owned())),
      _ => None,
    },
    Calcit::Syntax(syntax, _) => match syntax {
      CalcitSyntax::Reset => Some(PurityFinding::Impure("reset!".to_owned())),
      CalcitSyntax::Defref => Some(PurityFinding::Impure("defref".to_owned())),
      _ => None,
    },
    Calcit::RawCode(..) => Some(PurityFinding::Impure("&raw-code".to_owned())),
    Calcit::Import(import) => {
      if import.ns.as_ref() == calcit::CORE_NS {
        match import.def.as_ref() {
          "write-file" | "&write-file" => Some(PurityFinding::Impure("write-file".to_owned())),
          "fs-path:write-text" | "fs-path:write-text!" | "&fs-write-text" => {
            Some(PurityFinding::Impure("fs-path:write-text!".to_owned()))
          }
          "fs-path:write-bytes" | "fs-path:write-bytes!" | "&fs-write-bytes" => {
            Some(PurityFinding::Impure("fs-path:write-bytes!".to_owned()))
          }
          "fs-path:create-dir-all" | "fs-path:create-dir-all!" | "&fs-create-dir-all" => {
            Some(PurityFinding::Impure("fs-path:create-dir-all!".to_owned()))
          }
          "fs-path:remove-file" | "fs-path:remove-file!" | "&fs-remove-file" => {
            Some(PurityFinding::Impure("fs-path:remove-file!".to_owned()))
          }
          "fs-path:rename" | "fs-path:rename!" | "&fs-rename" => Some(PurityFinding::Impure("fs-path:rename!".to_owned())),
          "quit!" => Some(PurityFinding::Impure("quit!".to_owned())),
          "get-env" | "&get-env" => Some(PurityFinding::Impure("get-env".to_owned())),
          "cwd" | "&cwd" => Some(PurityFinding::Impure("cwd".to_owned())),
          "env-map" | "&env-map" => Some(PurityFinding::Impure("env-map".to_owned())),
          "stdin-tty?" | "&stdin-tty?" => Some(PurityFinding::Impure("stdin-tty?".to_owned())),
          "stdout-tty?" | "&stdout-tty?" => Some(PurityFinding::Impure("stdout-tty?".to_owned())),
          "read-stdin-line" | "&read-stdin-line" => Some(PurityFinding::Impure("read-stdin-line".to_owned())),
          "unix-time-ms" => Some(PurityFinding::Impure("unix-time-ms".to_owned())),
          "monotonic-time-ms" => Some(PurityFinding::Impure("monotonic-time-ms".to_owned())),
          "secure-random-bytes" | "&secure-random-bytes" => Some(PurityFinding::Impure("secure-random-bytes".to_owned())),
          "read-stdin-text" | "&read-stdin-text" => Some(PurityFinding::Impure("read-stdin-text".to_owned())),
          "reset!" => Some(PurityFinding::Impure("reset!".to_owned())),
          "swap!" => Some(PurityFinding::Impure("swap!".to_owned())),
          "defref" => Some(PurityFinding::Impure("defref".to_owned())),
          "wait-ms" => Some(PurityFinding::Impure("wait-ms".to_owned())),
          "js-get" | "js-set" | "aget" | "aset" | "js-delete" | "call-js" | "js-eval" | "new" | "&js-object" => {
            Some(PurityFinding::Impure(import.def.to_string()))
          }
          "read-file" | "&read-file" => Some(PurityFinding::ReadFile("read-file".to_owned())),
          "fs-path:read-text" | "&fs-read-text" => Some(PurityFinding::ReadFile("fs-path:read-text".to_owned())),
          "fs-path:read-bytes" | "&fs-read-bytes" => Some(PurityFinding::ReadFile("fs-path:read-bytes".to_owned())),
          "fs-path:exists?" | "&fs-exists?" => Some(PurityFinding::ReadFile("fs-path:exists?".to_owned())),
          _ => None,
        }
      } else if import.ns.as_ref() == "calcit.js" {
        Some(PurityFinding::Impure(format!("{}/{}", import.ns, import.def)))
      } else if let Some(ffi) = program::lookup_def_ffi(&import.ns, &import.def)
        && !matches!(
          crate::snapshot::ffi_metadata_value(&ffi, "kind"),
          Some(cirru_edn::Edn::Tag(tag)) if matches!(tag.ref_str(), "external-object" | "external-union")
        )
      {
        Some(PurityFinding::Impure(format!("{}/{}", import.ns, import.def)))
      } else {
        None
      }
    }
    Calcit::Method(name, kind) => {
      if kind.is_host_ffi() {
        Some(PurityFinding::Impure(node.to_string()))
      } else if matches!(kind, MethodKind::Invoke(_)) {
        match name.as_ref() {
          "write-text!" => Some(PurityFinding::Impure("fs-path:write-text!".to_owned())),
          "write-bytes!" => Some(PurityFinding::Impure("fs-path:write-bytes!".to_owned())),
          "create-dir-all!" => Some(PurityFinding::Impure("fs-path:create-dir-all!".to_owned())),
          "remove-file!" => Some(PurityFinding::Impure("fs-path:remove-file!".to_owned())),
          "rename!" => Some(PurityFinding::Impure("fs-path:rename!".to_owned())),
          "read-text" => Some(PurityFinding::ReadFile("fs-path:read-text".to_owned())),
          "read-bytes" => Some(PurityFinding::ReadFile("fs-path:read-bytes".to_owned())),
          "exists?" => Some(PurityFinding::ReadFile("fs-path:exists?".to_owned())),
          _ => None,
        }
      } else {
        None
      }
    }
    Calcit::Registered(alias) => {
      if matches!(alias.as_ref(), "echo" | "println" | "eprintln") {
        None
      } else {
        Some(PurityFinding::Impure(alias.to_string()))
      }
    }
    _ => None,
  }
}

fn is_unquote_head(node: &Calcit) -> bool {
  matches!(
    node,
    Calcit::Syntax(CalcitSyntax::MacroInterpolate | CalcitSyntax::MacroInterpolateSpread, _)
  ) || matches!(node, Calcit::Symbol { sym, .. } if matches!(sym.as_ref(), "~" | "~@"))
}

struct PurityScanner<'a> {
  ns: &'a str,
  def: &'a str,
  fallback_location: &'a NodeLocation,
  call_stack: &'a CallStackList,
}

impl<'a> PurityScanner<'a> {
  fn scan_exec(&mut self, expr: &Calcit) -> Result<(), CalcitErr> {
    match expr {
      Calcit::List(items) => {
        if items.is_empty() {
          return Ok(());
        }
        match items.first() {
          Some(Calcit::Syntax(CalcitSyntax::Quote | CalcitSyntax::HintFn, _)) => return Ok(()),
          Some(Calcit::Syntax(CalcitSyntax::Quasiquote, _)) => {
            for item in items.iter().skip(1) {
              self.scan_quasiquote(item)?;
            }
            return Ok(());
          }
          _ => {}
        }
        let expr_loc = super::derive_list_call_expr_location(items);
        for item in items.iter() {
          if let Some(finding) = classify_node(item) {
            self.record_finding(finding, item.get_location().or_else(|| expr_loc.clone()))?;
          } else {
            self.scan_exec(item)?;
          }
        }
        Ok(())
      }
      Calcit::Recur(items) => {
        for item in items.iter() {
          self.scan_exec(item)?;
        }
        Ok(())
      }
      other => {
        if let Some(finding) = classify_node(other) {
          self.record_finding(finding, other.get_location())?;
        }
        Ok(())
      }
    }
  }

  fn scan_quasiquote(&mut self, expr: &Calcit) -> Result<(), CalcitErr> {
    let Calcit::List(items) = expr else {
      return Ok(());
    };
    if items.is_empty() {
      return Ok(());
    }
    if items.first().is_some_and(is_unquote_head) {
      for item in items.iter().skip(1) {
        self.scan_exec(item)?;
      }
    } else {
      for item in items.iter() {
        self.scan_quasiquote(item)?;
      }
    }
    Ok(())
  }

  fn record_finding(&mut self, finding: PurityFinding, location: Option<NodeLocation>) -> Result<(), CalcitErr> {
    let loc = location.unwrap_or_else(|| self.fallback_location.clone());
    match finding {
      PurityFinding::Impure(op) => {
        let mut error = CalcitErr::use_msg_stack_location_with_code(
          CalcitErrKind::Effect,
          format!(
            "defmacro `{}/{}` cannot use impure effect `{op}` at macro expansion time; macros must remain deterministic AST rewriters",
            self.ns, self.def
          ),
          MACRO_IMPURE_EFFECT_ERROR,
          self.call_stack,
          Some(loc),
        );
        error.hint = Some(
          "Move host IO, clock/env/randomness, global state mutation, or FFI calls into quoted runtime code (`quasiquote ...`) instead of executing them during macro expansion."
            .to_owned()
            .into_boxed_str(),
        );
        Err(error)
      }
      PurityFinding::ReadFile(op) => {
        let mut error = CalcitErr::use_msg_stack_location_with_code(
          CalcitErrKind::Effect,
          format!(
            "defmacro `{}/{}` cannot call `{op}` at macro expansion time; use compile-time `include-text` or `include-bytes` for deterministic asset loading",
            self.ns, self.def
          ),
          MACRO_IMPURE_READ_FILE_ERROR,
          self.call_stack,
          Some(loc),
        );
        error.hint = Some(
          "Migrate compile-time file reads inside macros to `include-text` or `include-bytes` so macro expansion stays pure and deterministic."
            .to_owned()
            .into_boxed_str(),
        );
        Err(error)
      }
    }
  }
}

/// Validate that a `defmacro` body performs only pure AST rewriting at macro
/// expansion time.
///
/// Rejects impure host IO, clock/env/randomness, global state mutation, and
/// JS/Native FFI calls with `E_MACRO_CAPABILITY`, and rejects compile-time
/// file reads (`read-file`, `fs-path:read-text`, `fs-path:read-bytes`) with
/// `E_MACRO_CAPABILITY`.
pub(super) fn check_defmacro_body(
  ns: &str,
  def: &str,
  body: &[Calcit],
  call_stack: &CallStackList,
  fallback_location: &NodeLocation,
) -> Result<(), CalcitErr> {
  if calcit::is_bundled_core_ns(ns) {
    return Ok(());
  }
  let mut scanner = PurityScanner {
    ns,
    def,
    fallback_location,
    call_stack,
  };
  for form in body {
    scanner.scan_exec(form)?;
  }
  Ok(())
}

/// Classification of whether a `defmacro` body is deterministic and eligible
/// for cross-call-site pure-macro expansion caching.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MacroCacheability {
  Pure,
  Bypass(&'static str),
}

fn classify_cacheability_node(node: &Calcit) -> Option<&'static str> {
  match node {
    Calcit::Syntax(CalcitSyntax::Gensym, _) => return Some("uses-gensym"),
    Calcit::Proc(CalcitProc::NativeResetGenSymIndex | CalcitProc::GenerateId) => return Some("uses-gensym"),
    Calcit::Proc(
      CalcitProc::ReadDir
      | CalcitProc::GetArgs
      | CalcitProc::NativeGetOs
      | CalcitProc::NativeGetCalcitBackend
      | CalcitProc::NativeGetCalcitRunningMode
      | CalcitProc::Ref
      | CalcitProc::AtomDeref
      | CalcitProc::NativeBufListNew
      | CalcitProc::NativeBufListPush
      | CalcitProc::NativeBufListConcat
      | CalcitProc::RegisterCalcitBuiltinImpls,
    ) => return Some("impure-body"),
    Calcit::Import(import) if import.ns.as_ref() == calcit::CORE_NS => match import.def.as_ref() {
      "gensym" | "&gensym" | "with-gensyms" | "reset-gensym-index!" | "&reset-gensym-index!" | "generate-id!" => {
        return Some("uses-gensym");
      }
      "println" | "eprintln" | "echo" => return Some("uses-log"),
      "read-dir" | "get-args" | "&get-os" | "&get-calcit-backend" | "&get-calcit-running-mode" | "ref" | "deref" => {
        return Some("impure-body");
      }
      _ => {}
    },
    Calcit::Registered(alias) if matches!(alias.as_ref(), "echo" | "println" | "eprintln") => {
      return Some("uses-log");
    }
    _ => {}
  }
  match classify_node(node) {
    Some(PurityFinding::ReadFile(_)) => Some("uses-read-file"),
    Some(PurityFinding::Impure(_)) => Some("impure-body"),
    None => None,
  }
}

fn scan_cacheability_exec(expr: &Calcit) -> Option<&'static str> {
  match expr {
    Calcit::List(items) => {
      if items.is_empty() {
        return None;
      }
      match items.first() {
        Some(Calcit::Syntax(CalcitSyntax::Quote | CalcitSyntax::HintFn, _)) => return None,
        Some(Calcit::Syntax(CalcitSyntax::Quasiquote, _)) => {
          for item in items.iter().skip(1) {
            if let Some(reason) = scan_cacheability_quasiquote(item) {
              return Some(reason);
            }
          }
          return None;
        }
        _ => {}
      }
      for item in items.iter() {
        if let Some(reason) = classify_cacheability_node(item).or_else(|| scan_cacheability_exec(item)) {
          return Some(reason);
        }
      }
      None
    }
    Calcit::Recur(items) => {
      for item in items.iter() {
        if let Some(reason) = scan_cacheability_exec(item) {
          return Some(reason);
        }
      }
      None
    }
    other => classify_cacheability_node(other),
  }
}

fn scan_cacheability_quasiquote(expr: &Calcit) -> Option<&'static str> {
  let Calcit::List(items) = expr else {
    return None;
  };
  if items.is_empty() {
    return None;
  }
  if items.first().is_some_and(is_unquote_head) {
    for item in items.iter().skip(1) {
      if let Some(reason) = scan_cacheability_exec(item) {
        return Some(reason);
      }
    }
    None
  } else {
    for item in items.iter() {
      if let Some(reason) = scan_cacheability_quasiquote(item) {
        return Some(reason);
      }
    }
    None
  }
}

/// Inspect a preprocessed `defmacro` body to decide whether its compile-time
/// evaluation is pure and deterministic enough for cross-call-site caching.
pub(crate) fn classify_macro_body_cacheability(body: &[Calcit]) -> MacroCacheability {
  for form in body {
    if let Some(reason) = scan_cacheability_exec(form) {
      return MacroCacheability::Bypass(reason);
    }
  }
  MacroCacheability::Pure
}

#[cfg(test)]
mod tests {
  use std::sync::Arc;

  use super::*;

  fn loc() -> NodeLocation {
    NodeLocation::new(Arc::from("app.macros"), Arc::from("demo"), Arc::new(vec![]))
  }

  fn call_list(items: Vec<Calcit>) -> Calcit {
    Calcit::from(items)
  }

  #[test]
  fn rejects_impure_procs_and_mutation_syntax_in_defmacro_body() {
    let stack = CallStackList::default();
    let fallback = loc();
    let impure_forms = vec![
      call_list(vec![
        Calcit::Proc(CalcitProc::WriteFile),
        Calcit::Str("a".into()),
        Calcit::Str("b".into()),
      ]),
      call_list(vec![Calcit::Proc(CalcitProc::GetEnv), Calcit::Str("HOME".into())]),
      call_list(vec![Calcit::Proc(CalcitProc::UnixTimeMs)]),
      call_list(vec![Calcit::Proc(CalcitProc::MonotonicTimeMs)]),
      call_list(vec![Calcit::Proc(CalcitProc::NativeSecureRandomBytes), Calcit::Number(16.0)]),
      call_list(vec![Calcit::Proc(CalcitProc::NativeReadStdinText)]),
      call_list(vec![Calcit::Proc(CalcitProc::Quit), Calcit::Number(1.0)]),
      call_list(vec![
        Calcit::Syntax(CalcitSyntax::Reset, Arc::from("app.macros")),
        Calcit::Number(1.0),
      ]),
      call_list(vec![
        Calcit::Syntax(CalcitSyntax::Defref, Arc::from("app.macros")),
        Calcit::Number(1.0),
      ]),
      call_list(vec![
        Calcit::Method(Arc::from("write-text!"), MethodKind::Invoke(calcit::DYNAMIC_TYPE.clone())),
        Calcit::Str("a".into()),
      ]),
      call_list(vec![
        Calcit::Method(Arc::from("log"), MethodKind::InvokeNative),
        Calcit::Str("hi".into()),
      ]),
    ];

    for form in impure_forms {
      let err = check_defmacro_body("app.macros", "bad", &[form], &stack, &fallback).expect_err("impure macro body must be rejected");
      assert_eq!(err.code(), Some(MACRO_IMPURE_EFFECT_ERROR));
      assert!(err.msg.contains("deterministic AST rewriters"), "{}", err.msg);
    }
  }

  #[test]
  fn allows_impure_calls_inside_quote_and_quasiquote_templates() {
    let stack = CallStackList::default();
    let fallback = loc();
    let quoted = call_list(vec![
      Calcit::Syntax(CalcitSyntax::Quote, Arc::from("app.macros")),
      call_list(vec![
        Calcit::Proc(CalcitProc::WriteFile),
        Calcit::Str("out.txt".into()),
        Calcit::Str("hi".into()),
      ]),
    ]);
    let quasiquoted = call_list(vec![
      Calcit::Syntax(CalcitSyntax::Quasiquote, Arc::from("app.macros")),
      call_list(vec![
        Calcit::Proc(CalcitProc::WriteFile),
        Calcit::Str("out.txt".into()),
        call_list(vec![
          Calcit::Syntax(CalcitSyntax::MacroInterpolate, Arc::from("app.macros")),
          Calcit::Str("safe".into()),
        ]),
      ]),
    ]);

    check_defmacro_body("app.macros", "good", &[quoted, quasiquoted], &stack, &fallback)
      .expect("quoted runtime templates must be allowed");
  }

  #[test]
  fn rejects_impure_call_inside_quasiquote_unquote() {
    let stack = CallStackList::default();
    let fallback = loc();
    let quasiquoted_unquote = call_list(vec![
      Calcit::Syntax(CalcitSyntax::Quasiquote, Arc::from("app.macros")),
      call_list(vec![
        Calcit::Proc(CalcitProc::NativeAdd),
        Calcit::Number(1.0),
        call_list(vec![
          Calcit::Syntax(CalcitSyntax::MacroInterpolate, Arc::from("app.macros")),
          call_list(vec![Calcit::Proc(CalcitProc::GetEnv), Calcit::Str("HOME".into())]),
        ]),
      ]),
    ]);

    let err = check_defmacro_body("app.macros", "bad-unquote", &[quasiquoted_unquote], &stack, &fallback)
      .expect_err("impure unquote inside quasiquote must be rejected");
    assert_eq!(err.code(), Some(MACRO_IMPURE_EFFECT_ERROR));
    assert!(err.msg.contains("get-env"), "{}", err.msg);
  }

  #[test]
  fn rejects_read_file_variants_with_e_macro_impure_read_file() {
    let stack = CallStackList::default();
    let fallback = loc();
    let read_forms = vec![
      call_list(vec![Calcit::Proc(CalcitProc::ReadFile), Calcit::Str("README.md".into())]),
      call_list(vec![Calcit::Proc(CalcitProc::NativeFsReadText), Calcit::Str("README.md".into())]),
      call_list(vec![Calcit::Proc(CalcitProc::NativeFsReadBytes), Calcit::Str("data.bin".into())]),
      call_list(vec![
        Calcit::Method(Arc::from("read-text"), MethodKind::Invoke(calcit::DYNAMIC_TYPE.clone())),
        Calcit::Str("README.md".into()),
      ]),
      call_list(vec![
        Calcit::Method(Arc::from("read-bytes"), MethodKind::Invoke(calcit::DYNAMIC_TYPE.clone())),
        Calcit::Str("data.bin".into()),
      ]),
      call_list(vec![
        Calcit::Syntax(CalcitSyntax::Quasiquote, Arc::from("app.macros")),
        call_list(vec![
          Calcit::Syntax(CalcitSyntax::MacroInterpolate, Arc::from("app.macros")),
          call_list(vec![Calcit::Proc(CalcitProc::ReadFile), Calcit::Str("README.md".into())]),
        ]),
      ]),
    ];

    for form in read_forms {
      let err = check_defmacro_body("app.macros", "load-doc", &[form], &stack, &fallback)
        .expect_err("read-file in defmacro must be rejected with E_MACRO_CAPABILITY");
      assert_eq!(err.code(), Some(MACRO_IMPURE_READ_FILE_ERROR));
      assert!(err.msg.contains("include-text"), "{}", err.msg);
      assert!(err.msg.contains("include-bytes"), "{}", err.msg);
    }
  }

  #[test]
  fn allows_read_file_inside_quote_and_quasiquote_templates() {
    let stack = CallStackList::default();
    let fallback = loc();
    let quoted = call_list(vec![
      Calcit::Syntax(CalcitSyntax::Quote, Arc::from("app.macros")),
      call_list(vec![Calcit::Proc(CalcitProc::ReadFile), Calcit::Str("README.md".into())]),
    ]);
    let quasiquoted = call_list(vec![
      Calcit::Syntax(CalcitSyntax::Quasiquote, Arc::from("app.macros")),
      call_list(vec![
        Calcit::Proc(CalcitProc::NativeFsReadText),
        call_list(vec![
          Calcit::Syntax(CalcitSyntax::MacroInterpolate, Arc::from("app.macros")),
          Calcit::Str("README.md".into()),
        ]),
      ]),
    ]);

    check_defmacro_body("app.macros", "emit-read", &[quoted, quasiquoted], &stack, &fallback)
      .expect("quoted runtime read-file templates must be allowed");
  }
}
