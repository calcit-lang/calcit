//! two kinds of refs
//! - defined with `defref`, a namespaced ref that retains its value after hot swapping
//! - created with `ref`, a piece of local mutable state
//!
//! The compatibility spellings `atom` and `defatom` were removed in 0.31.0.

use std::collections::HashMap;
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, LazyLock, Mutex};

use crate::builtins::meta::type_of;

use crate::calcit::{Calcit, CalcitErr, CalcitErrKind, CalcitImport, CalcitListView, CalcitScope};
use crate::{call_stack::CallStackList, runner};

type RefValues = HashMap<Arc<str>, Arc<Mutex<Calcit>>>;

static REFS_DICT: LazyLock<Mutex<RefValues>> = LazyLock::new(|| Mutex::new(HashMap::new()));

pub(crate) fn modify_ref(locked_cell: Arc<Mutex<Calcit>>, v: Calcit) {
  let mut cell = locked_cell.lock().expect("read ref");
  if *cell == v {
    return;
  }
  v.clone_into(&mut cell);
}

/// syntax to prevent expr re-evaluating
pub fn defref(expr: &CalcitListView<'_>, scope: &CalcitScope, file_ns: &str, call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
  match (expr.first(), expr.get(1)) {
    (Some(Calcit::Symbol { sym, info, .. }), Some(code)) => {
      let mut path: String = (*info.at_ns).to_owned();
      path.push('/');
      path.push_str(sym);

      let path_info: Arc<str> = path.into();

      // println!("defref symbol {:?}", path_info);

      let defined = {
        let dict = REFS_DICT.lock().expect("read refs");
        dict.get(&path_info).map(ToOwned::to_owned)
        // need to release lock before calling `evaluate_expr`
      };

      match defined {
        Some(v) => Ok(Calcit::Ref(path_info, v)),
        None => {
          let v = runner::evaluate_expr(code, scope, file_ns, call_stack)?;
          let cell = Arc::new(Mutex::new(v));
          let mut dict = REFS_DICT.lock().expect("read refs");
          dict.insert(path_info.to_owned(), cell.to_owned());
          Ok(Calcit::Ref(path_info, cell))
        }
      }
    }

    (Some(Calcit::Import(CalcitImport { def, ns, .. })), Some(code)) => {
      let mut path: String = ns.to_string();
      path.push('/');
      path.push_str(def);

      let path_info: Arc<str> = path.into();

      // println!("defref import {:?}", path_info);

      let defined = {
        let dict = REFS_DICT.lock().expect("read refs");
        dict.get(&path_info).map(ToOwned::to_owned)
        // need to release lock before calling `evaluate_expr`
      };

      match defined {
        Some(v) => Ok(Calcit::Ref(path_info, v)),
        None => {
          let v = runner::evaluate_expr(code, scope, file_ns, call_stack)?;
          let cell = Arc::new(Mutex::new(v));
          let mut dict = REFS_DICT.lock().expect("read refs");
          dict.insert(path_info.to_owned(), cell.to_owned());
          Ok(Calcit::Ref(path_info, cell))
        }
      }
    }
    (Some(a), Some(b)) => Err(CalcitErr::use_msg_stack_location(
      CalcitErrKind::Type,
      format!("defref expected a symbol and an expression, but received: {a} , {b}"),
      call_stack,
      a.get_location().or_else(|| b.get_location()),
    )),
    _ => Err(CalcitErr::use_msg_stack(
      CalcitErrKind::Arity,
      "defref expected 2 nodes, but received none",
      call_stack,
    )),
  }
}

/// dead simple counter for ID generator, better use nanoid in business
static ATOM_ID_GEN: AtomicUsize = AtomicUsize::new(0);

/// proc `ref`
pub fn new_ref(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  match xs.first() {
    Some(value) => Ok(quick_build_atom(value.to_owned())),
    _ => {
      let hint = crate::calcit::format_proc_examples_hint(&crate::calcit::CalcitProc::Ref).unwrap_or_default();
      crate::calcit::CalcitErr::err_str_with_hint(
        crate::calcit::CalcitErrKind::Arity,
        "ref requires 1 argument (initial value), but received none".to_string(),
        hint,
      )
    }
  }
}

/// this is a internal helper for `ref`, not exposed to Calcit
pub fn quick_build_atom(v: Calcit) -> Calcit {
  let atom_idx = ATOM_ID_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
  let path: String = format!("atom-{atom_idx}");

  let path_info: Arc<str> = path.into();
  // println!("atom {:?}", path_info);

  let cell = Arc::new(Mutex::new(v));
  Calcit::Ref(path_info, cell)
}

/// previously `deref`, but `deref` now turned into a function calling `&atom:deref`
pub fn atom_deref(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  match xs.first() {
    Some(Calcit::Ref(_path, locked_cell)) => {
      // println!("deref import {:?}", _path);
      let value = (**locked_cell).lock().expect("read ref cell");
      Ok(value.to_owned())
    }
    Some(a) => {
      let msg = format!(
        "&atom:deref requires a ref (atom), but received: {}",
        type_of(std::slice::from_ref(a))?.lisp_str()
      );
      let hint = crate::calcit::format_proc_examples_hint(&crate::calcit::CalcitProc::AtomDeref).unwrap_or_default();
      crate::calcit::CalcitErr::err_str_with_hint(crate::calcit::CalcitErrKind::Type, msg, hint)
    }
    _ => {
      let hint = crate::calcit::format_proc_examples_hint(&crate::calcit::CalcitProc::AtomDeref).unwrap_or_default();
      crate::calcit::CalcitErr::err_str_with_hint(
        crate::calcit::CalcitErrKind::Arity,
        "&atom:deref requires 1 argument (a ref), but received none".to_string(),
        hint,
      )
    }
  }
}

/// need to be syntax since triggering internal functions requires program data
pub fn reset_bang(
  expr: &CalcitListView<'_>,
  scope: &CalcitScope,
  file_ns: &str,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  if expr.len() < 2 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "reset! expected 2 arguments, but received:", &expr.to_vec());
  }
  // println!("reset! {:?}", expr[0]);
  let target = runner::evaluate_expr(&expr[0], scope, file_ns, call_stack)?;
  let new_value = runner::evaluate_expr(&expr[1], scope, file_ns, call_stack)?;
  match (target, &new_value) {
    (Calcit::Ref(_path, locked_cell), v) => {
      modify_ref(locked_cell, v.to_owned());
      Ok(v.to_owned())
    }
    // if reset! called before deref, we need to trigger the thunk
    (Calcit::Thunk(thunk), _) => match &expr[0] {
      Calcit::Symbol { .. } | Calcit::Import(CalcitImport { .. }) => {
        let ret = thunk.evaluated(scope, call_stack)?;
        match (ret, &new_value) {
          (Calcit::Ref(_path, locked_cell), v) => {
            modify_ref(locked_cell, v.to_owned());
            Ok(v.to_owned())
          }
          (a, _) => Err(CalcitErr::use_msg_stack_location(
            CalcitErrKind::Type,
            format!("reset! expected a ref, but received: {a}"),
            call_stack,
            a.get_location(),
          )),
        }
      }
      _ => CalcitErr::err_str(
        CalcitErrKind::Type,
        format!("reset! expected a symbol, but received: {:?}", expr[0]),
      ),
    },
    (a, b) => Err(CalcitErr::use_msg_stack_location(
      CalcitErrKind::Type,
      format!("reset! expected a ref and a value, but received: {a} {b}"),
      call_stack,
      a.get_location().or_else(|| b.get_location()),
    )),
  }
}
