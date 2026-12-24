//! Compile-time purity checks for `defmacro` definitions and cacheability classification.
//!
//! Macros must remain deterministic AST rewriters: only `:platform-read` and `:log`
//! are allowed compile-time macro capabilities. Host IO, environment/clock reads,
//! mutable state, and JS/Native FFI calls inside a macro's executable compile-time
//! body (or declared on its `Macro` signature) are rejected with `E_MACRO_CAPABILITY`.
//! Quoted template code inside `quote` / `quasiquote` is generated for runtime and
//! is exempt, except for `~` / `~@` unquotes inside `quasiquote` which execute at
//! macro expansion time.

use crate::calcit::{
  self, Calcit, CalcitErr, CalcitErrKind, CalcitSyntax, CalcitTypeAnnotation, MacroCapability, MethodKind, NodeLocation,
};
use crate::call_stack::CallStackList;
use crate::program;
use crate::runner::macro_capability::{CapabilityPolicy, proc_policy, syntax_policy};

pub const MACRO_IMPURE_EFFECT_ERROR: &str = "E_MACRO_CAPABILITY";
pub const MACRO_IMPURE_READ_FILE_ERROR: &str = "E_MACRO_CAPABILITY";

enum PurityFinding {
  Impure(String),
  ReadFile(String),
}

fn classify_core_import(def_name: &str) -> Option<PurityFinding> {
  match def_name {
    "read-file" | "&read-file" | "read-dir" | "fs-path:read-text" | "&fs-read-text" | "fs-path:read-bytes" | "&fs-read-bytes"
    | "fs-path:exists?" | "&fs-exists?" => Some(PurityFinding::ReadFile(def_name.trim_start_matches('&').to_owned())),
    "write-file"
    | "&write-file"
    | "fs-path:write-text"
    | "fs-path:write-text!"
    | "&fs-write-text"
    | "fs-path:write-bytes"
    | "fs-path:write-bytes!"
    | "&fs-write-bytes"
    | "fs-path:create-dir-all"
    | "fs-path:create-dir-all!"
    | "&fs-create-dir-all"
    | "fs-path:remove-file"
    | "fs-path:remove-file!"
    | "&fs-remove-file"
    | "fs-path:rename"
    | "fs-path:rename!"
    | "&fs-rename"
    | "quit!"
    | "get-env"
    | "&get-env"
    | "get-args"
    | "cwd"
    | "&cwd"
    | "env-map"
    | "&env-map"
    | "stdin-tty?"
    | "&stdin-tty?"
    | "stdout-tty?"
    | "&stdout-tty?"
    | "read-stdin-line"
    | "&read-stdin-line"
    | "read-stdin-text"
    | "&read-stdin-text"
    | "unix-time-ms"
    | "monotonic-time-ms"
    | "secure-random-bytes"
    | "&secure-random-bytes"
    | "reset!"
    | "swap!"
    | "defref"
    | "ref"
    | "deref"
    | "wait-ms"
    | "js-get"
    | "js-set"
    | "aget"
    | "aset"
    | "js-delete"
    | "call-js"
    | "js-eval"
    | "new"
    | "&js-object" => Some(PurityFinding::Impure(def_name.trim_start_matches('&').to_owned())),
    _ => None,
  }
}

fn classify_node(node: &Calcit) -> Option<PurityFinding> {
  match node {
    Calcit::Proc(proc) => match proc_policy(*proc) {
      Some(CapabilityPolicy::Forbidden(MacroCapability::FsRead)) => Some(PurityFinding::ReadFile(proc.as_ref().to_owned())),
      Some(CapabilityPolicy::Forbidden(_)) => Some(PurityFinding::Impure(proc.as_ref().to_owned())),
      _ => None,
    },
    Calcit::Syntax(syntax, _) => match syntax_policy(syntax) {
      Some(CapabilityPolicy::Forbidden(_)) => Some(PurityFinding::Impure(syntax.as_ref().to_owned())),
      _ => None,
    },
    Calcit::RawCode(..) => Some(PurityFinding::Impure("&raw-code".to_owned())),
    Calcit::Import(import) => {
      if import.ns.as_ref() == calcit::CORE_NS {
        classify_core_import(import.def.as_ref())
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
          "write-text!" | "write-bytes!" | "create-dir-all!" | "remove-file!" | "rename!" => {
            Some(PurityFinding::Impure(format!("fs-path:{name}")))
          }
          "read-text" | "read-bytes" | "exists?" => Some(PurityFinding::ReadFile(format!("fs-path:{name}"))),
          _ => None,
        }
      } else {
        None
      }
    }
    Calcit::Registered(alias) if !matches!(alias.as_ref(), "echo" | "println" | "eprintln") => {
      Some(PurityFinding::Impure(alias.to_string()))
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

fn visit_exec_nodes<E>(forms: &[Calcit], visit: &mut impl FnMut(&Calcit, Option<NodeLocation>) -> Result<(), E>) -> Result<(), E> {
  fn walk_exec<E>(expr: &Calcit, visit: &mut impl FnMut(&Calcit, Option<NodeLocation>) -> Result<(), E>) -> Result<(), E> {
    match expr {
      Calcit::List(items) => {
        if items.is_empty() {
          return Ok(());
        }
        match items.first() {
          Some(Calcit::Syntax(CalcitSyntax::Quote | CalcitSyntax::HintFn, _)) => return Ok(()),
          Some(Calcit::Syntax(CalcitSyntax::Quasiquote, _)) => {
            for item in items.iter().skip(1) {
              walk_quasiquote(item, visit)?;
            }
            return Ok(());
          }
          _ => {}
        }
        let expr_loc = super::derive_list_call_expr_location(items);
        for item in items.iter() {
          visit(item, item.get_location().or_else(|| expr_loc.clone()))?;
          walk_exec(item, visit)?;
        }
        Ok(())
      }
      Calcit::Recur(items) => {
        for item in items.iter() {
          walk_exec(item, visit)?;
        }
        Ok(())
      }
      other => visit(other, other.get_location()),
    }
  }

  fn walk_quasiquote<E>(expr: &Calcit, visit: &mut impl FnMut(&Calcit, Option<NodeLocation>) -> Result<(), E>) -> Result<(), E> {
    let Calcit::List(items) = expr else {
      return Ok(());
    };
    if items.is_empty() {
      return Ok(());
    }
    if items.first().is_some_and(is_unquote_head) {
      for item in items.iter().skip(1) {
        walk_exec(item, visit)?;
      }
    } else {
      for item in items.iter() {
        walk_quasiquote(item, visit)?;
      }
    }
    Ok(())
  }

  for form in forms {
    walk_exec(form, visit)?;
  }
  Ok(())
}

fn emit_purity_error(
  ns: &str,
  def: &str,
  finding: PurityFinding,
  location: NodeLocation,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  match finding {
    PurityFinding::Impure(op) => {
      let mut error = CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Effect,
        format!(
          "defmacro `{ns}/{def}` cannot use impure effect `{op}` at macro expansion time; macros must remain deterministic AST rewriters"
        ),
        MACRO_IMPURE_EFFECT_ERROR,
        call_stack,
        Some(location),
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
          "defmacro `{ns}/{def}` cannot call `{op}` at macro expansion time; use compile-time `include-text` or `include-bytes` for deterministic asset loading"
        ),
        MACRO_IMPURE_READ_FILE_ERROR,
        call_stack,
        Some(location),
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

/// Validate that a `defmacro` body and its declared `Macro` capabilities perform
/// only allowed compile-time operations.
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
  visit_exec_nodes(body, &mut |node, loc| {
    if let Some(finding) = classify_node(node) {
      emit_purity_error(ns, def, finding, loc.unwrap_or_else(|| fallback_location.clone()), call_stack)?;
    }
    Ok::<(), CalcitErr>(())
  })?;
  if let CalcitTypeAnnotation::Macro(signature) = program::lookup_def_schema(ns, def).as_ref() {
    let mut disallowed: Vec<MacroCapability> = signature.capabilities.iter().copied().filter(|c| !c.is_allowed()).collect();
    disallowed.sort_unstable();
    if let Some(cap) = disallowed.first().copied() {
      let (msg, hint) = if cap == MacroCapability::FsRead {
        (
          format!(
            "defmacro `{ns}/{def}` declares disallowed capability `:fs-read`; use compile-time `include-text` or `include-bytes` for deterministic asset loading"
          ),
          "Remove `:fs-read` from `:capabilities` and migrate compile-time file reads to `include-text` or `include-bytes`.".to_owned(),
        )
      } else {
        (
          format!(
            "defmacro `{ns}/{def}` declares disallowed capability `:{}`; macros must remain deterministic AST rewriters (only `:platform-read` and `:log` are allowed)",
            cap.as_str()
          ),
          format!(
            "Remove `:{}` from `:capabilities` and move host IO, env/clock reads, or mutable state into generated runtime code.",
            cap.as_str()
          ),
        )
      };
      let mut error = CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Effect,
        msg,
        MACRO_IMPURE_EFFECT_ERROR,
        call_stack,
        Some(fallback_location.clone()),
      );
      error.hint = Some(hint.into_boxed_str());
      return Err(error);
    }
  }
  Ok(())
}

/// Returns `Some(reason)` when `body` contains operations that must bypass call-site
/// expansion caching (logging, platform reads, or forbidden host/state operations).
/// Note: `gensym` is allowed in the call-site cache because `macro_cache` verifies
/// `gensym_start` and replays `gensym_delta`.
pub(crate) fn classify_body_cache_bypass(body: &[Calcit]) -> Option<&'static str> {
  let mut reason: Option<&'static str> = None;
  let _ = visit_exec_nodes(body, &mut |node, _| {
    let hit = match node {
      Calcit::Registered(alias) if matches!(alias.as_ref(), "echo" | "println" | "eprintln") => Some("uses-log"),
      Calcit::Import(import) if import.ns.as_ref() == calcit::CORE_NS => match import.def.as_ref() {
        "println" | "eprintln" | "echo" => Some("uses-log"),
        "&get-os" | "&get-calcit-backend" | "&get-calcit-running-mode" => Some("impure-body"),
        def => match classify_core_import(def) {
          Some(PurityFinding::ReadFile(_)) => Some("uses-read-file"),
          Some(PurityFinding::Impure(_)) => Some("impure-body"),
          None => None,
        },
      },
      Calcit::Proc(proc) if matches!(proc_policy(*proc), Some(CapabilityPolicy::Requires(_))) => Some("impure-body"),
      other => match classify_node(other) {
        Some(PurityFinding::ReadFile(_)) => Some("uses-read-file"),
        Some(PurityFinding::Impure(_)) => Some("impure-body"),
        None => None,
      },
    };
    if let Some(r) = hit {
      reason = Some(r);
      return Err(());
    }
    Ok(())
  });
  reason
}

#[cfg(test)]
mod tests {
  use std::sync::Arc;

  use super::*;
  use crate::calcit::CalcitProc;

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
      call_list(vec![Calcit::Proc(CalcitProc::GetArgs)]),
      call_list(vec![Calcit::Proc(CalcitProc::UnixTimeMs)]),
      call_list(vec![Calcit::Proc(CalcitProc::MonotonicTimeMs)]),
      call_list(vec![Calcit::Proc(CalcitProc::NativeSecureRandomBytes), Calcit::Number(16.0)]),
      call_list(vec![Calcit::Proc(CalcitProc::NativeReadStdinText)]),
      call_list(vec![Calcit::Proc(CalcitProc::Quit), Calcit::Number(1.0)]),
      call_list(vec![Calcit::Proc(CalcitProc::Ref), Calcit::Number(0.0)]),
      call_list(vec![Calcit::Proc(CalcitProc::NativeBufListNew)]),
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
  fn rejects_read_file_and_read_dir_variants_with_include_text_guidance() {
    let stack = CallStackList::default();
    let fallback = loc();
    let read_forms = vec![
      call_list(vec![Calcit::Proc(CalcitProc::ReadFile), Calcit::Str("README.md".into())]),
      call_list(vec![Calcit::Proc(CalcitProc::ReadDir), Calcit::Str(".".into())]),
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
        .expect_err("read-file/read-dir in defmacro must be rejected with E_MACRO_CAPABILITY");
      assert_eq!(err.code(), Some(MACRO_IMPURE_READ_FILE_ERROR));
      assert!(err.msg.contains("include-text") && err.msg.contains("include-bytes"), "{}", err.msg);
    }
  }
}
