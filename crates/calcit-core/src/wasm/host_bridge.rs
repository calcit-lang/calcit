//! Lightweight global host-bridge hook for invoking `defwasm-import` functions
//! on the Native interpreter without linking `wasmtime` into `calcit`.

use std::sync::{Arc, OnceLock, RwLock};

use crate::calcit::{Calcit, CalcitErr, CalcitErrKind};
use crate::call_stack::CallStackList;

/// Diagnostic error code emitted when a `defwasm-import` function is called on
/// the Native runtime without a registered WASI Component host bridge.
pub const WASM_IMPORT_UNBOUND_ERROR: &str = "E_WASM_IMPORT_UNBOUND";

/// Callback type for bridging `defwasm-import` invocations on the Native runtime.
///
/// Arguments are `(interface, symbol, evaluated_args)`.
pub type WasmImportHostBridge = Arc<dyn Fn(&str, &str, &[Calcit]) -> Result<Calcit, String> + Send + Sync>;

static WASM_IMPORT_HOST_BRIDGE: OnceLock<RwLock<Option<WasmImportHostBridge>>> = OnceLock::new();

fn bridge_slot() -> &'static RwLock<Option<WasmImportHostBridge>> {
  WASM_IMPORT_HOST_BRIDGE.get_or_init(|| RwLock::new(None))
}

/// Register (or replace) the global Native host bridge for `defwasm-import` calls.
/// Returns the previously registered bridge, if any.
pub fn register_wasm_import_host_bridge(bridge: WasmImportHostBridge) -> Option<WasmImportHostBridge> {
  let mut guard = bridge_slot().write().expect("lock wasm import host bridge");
  guard.replace(bridge)
}

/// Clear the global Native host bridge for `defwasm-import` calls.
/// Returns the previously registered bridge, if any.
pub fn clear_wasm_import_host_bridge() -> Option<WasmImportHostBridge> {
  let mut guard = bridge_slot().write().expect("lock wasm import host bridge");
  guard.take()
}

/// RAII guard that installs a `WasmImportHostBridge` for the current scope and
/// restores the previous bridge when dropped.
pub struct WasmImportHostBridgeGuard {
  previous: Option<WasmImportHostBridge>,
}

impl WasmImportHostBridgeGuard {
  /// Install `bridge` as the active host bridge until this guard is dropped.
  pub fn install(bridge: WasmImportHostBridge) -> Self {
    let previous = register_wasm_import_host_bridge(bridge);
    Self { previous }
  }

  /// Clear any active host bridge until this guard is dropped.
  pub fn cleared() -> Self {
    let previous = clear_wasm_import_host_bridge();
    Self { previous }
  }
}

impl Drop for WasmImportHostBridgeGuard {
  fn drop(&mut self) {
    let mut guard = bridge_slot().write().expect("lock wasm import host bridge");
    *guard = self.previous.take();
  }
}

/// Dispatch a `defwasm-import` call on the Native interpreter through the
/// registered host bridge, or fail with `E_WASM_IMPORT_UNBOUND`.
pub(crate) fn invoke_wasm_import_host_bridge(
  interface: &str,
  symbol: &str,
  args: &[Calcit],
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  let bridge = {
    let guard = bridge_slot().read().expect("read wasm import host bridge");
    guard.clone()
  };
  let Some(bridge) = bridge else {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Unexpected,
      format!(
        "{WASM_IMPORT_UNBOUND_ERROR}: `defwasm-import` '{interface}#{symbol}' cannot execute on the Native runtime without a registered WASI Component host plugin (such as `calcit-lang/calcit_wasmtime`), or compile this entry with `calcit wasi`"
      ),
      WASM_IMPORT_UNBOUND_ERROR,
      call_stack,
      None,
    ));
  };
  bridge(interface, symbol, args).map_err(|msg| {
    CalcitErr::use_msg_stack(
      CalcitErrKind::Unexpected,
      format!("WASM import host bridge failed for '{interface}#{symbol}': {msg}"),
      call_stack,
    )
  })
}

#[cfg(test)]
mod tests {
  use std::sync::{Arc, Mutex};

  use super::*;
  use crate::builtins;
  use crate::calcit::{CalcitList, CalcitScope, CalcitSymbolInfo, CalcitSyntax};
  use crate::runner;

  static TEST_BRIDGE_LOCK: Mutex<()> = Mutex::new(());

  fn make_defwasm_import_fn(name: &str, params: &[&str], interface: &str, symbol: &str) -> Calcit {
    let sym = |s: &str| Calcit::Symbol {
      sym: Arc::from(s),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("app.main"),
        at_def: Arc::from(name),
      }),
      location: None,
    };
    let param_vec: Vec<Calcit> = params.iter().map(|p| sym(p)).collect();
    let param_list = Calcit::List(Arc::new(CalcitList::from(param_vec.as_slice())));
    let nodes = CalcitList::from(
      [
        sym(name),
        param_list,
        Calcit::Str(Arc::from(interface)),
        Calcit::Str(Arc::from(symbol)),
      ]
      .as_slice(),
    );
    builtins::handle_syntax(
      &CalcitSyntax::DefWasmImport,
      &nodes.view(),
      &CalcitScope::default(),
      "app.main",
      &CallStackList::default(),
    )
    .expect("defwasm-import should construct a Calcit::Fn")
  }

  #[test]
  fn unbound_defwasm_import_fails_with_e_wasm_import_unbound() {
    let _lock = TEST_BRIDGE_LOCK.lock().expect("lock bridge test");
    let _cleared = WasmImportHostBridgeGuard::cleared();

    let imported_fn = make_defwasm_import_fn("host-add", &["a", "b"], "acme:math/ops@0.1.0", "add");
    let Calcit::Fn { info, .. } = imported_fn else {
      panic!("expected Calcit::Fn");
    };

    let args = vec![Calcit::Number(10.0), Calcit::Number(32.0)];
    let err = runner::run_fn(&args, &info, &CallStackList::default()).expect_err("unbound defwasm-import must fail");
    assert_eq!(err.code.as_deref(), Some(WASM_IMPORT_UNBOUND_ERROR));
    assert!(err.msg.contains(WASM_IMPORT_UNBOUND_ERROR), "unexpected error: {}", err.msg);
    assert!(err.msg.contains("acme:math/ops@0.1.0#add"), "unexpected error: {}", err.msg);
    assert!(err.msg.contains("calcit_wasmtime"), "unexpected error: {}", err.msg);
    assert!(err.msg.contains("calcit wasi"), "unexpected error: {}", err.msg);

    let err_owned = runner::run_fn_owned(args, &info, &CallStackList::default()).expect_err("unbound run_fn_owned must fail");
    assert_eq!(err_owned.code.as_deref(), Some(WASM_IMPORT_UNBOUND_ERROR));
  }

  #[test]
  fn registered_host_bridge_receives_exact_interface_symbol_and_args() {
    let _lock = TEST_BRIDGE_LOCK.lock().expect("lock bridge test");
    type CapturedCall = (String, String, Vec<Calcit>);
    let captured: Arc<Mutex<Vec<CapturedCall>>> = Arc::new(Mutex::new(Vec::new()));
    let captured_ref = Arc::clone(&captured);

    let _guard = WasmImportHostBridgeGuard::install(Arc::new(move |iface, sym, args| {
      captured_ref
        .lock()
        .expect("lock captured")
        .push((iface.to_owned(), sym.to_owned(), args.to_vec()));
      match (iface, sym, args) {
        ("acme:math/ops@0.1.0", "add", [Calcit::Number(a), Calcit::Number(b)]) => Ok(Calcit::Number(a + b)),
        _ => Err(format!("unexpected call {iface}#{sym}")),
      }
    }));

    let imported_fn = make_defwasm_import_fn("host-add", &["a", "b"], "acme:math/ops@0.1.0", "add");
    let Calcit::Fn { info, .. } = imported_fn else {
      panic!("expected Calcit::Fn");
    };

    let result = runner::run_fn(&[Calcit::Number(19.0), Calcit::Number(23.0)], &info, &CallStackList::default())
      .expect("bridged defwasm-import should succeed");
    assert_eq!(result, Calcit::Number(42.0));

    let result_owned = runner::run_fn_owned(vec![Calcit::Number(1.5), Calcit::Number(2.5)], &info, &CallStackList::default())
      .expect("bridged run_fn_owned should succeed");
    assert_eq!(result_owned, Calcit::Number(4.0));

    let calls = captured.lock().expect("lock captured");
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].0, "acme:math/ops@0.1.0");
    assert_eq!(calls[0].1, "add");
    assert_eq!(calls[0].2, vec![Calcit::Number(19.0), Calcit::Number(23.0)]);
    assert_eq!(calls[1].2, vec![Calcit::Number(1.5), Calcit::Number(2.5)]);
  }
}
