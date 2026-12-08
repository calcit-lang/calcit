use super::*;
use wasm_encoder::Section;

pub(crate) const MODULE: &str = "calcit:realtime@0.1.0";

pub(crate) const REQUIRED_EXPORTS: [&str; 5] = ["export-snapshot", "init-state", "on-connect", "on-disconnect", "on-message"];

/// Scope `defwasm-export` and `defwasm-import` scanning in `--world realtime` to the entry package.
pub(crate) fn same_package(ns: &str, init_ns: &str) -> bool {
  ns.split('.').next() == init_ns.split('.').next()
}

fn validate_realtime_outbound_frame(definition: &str, ty: &ComponentAbiType) -> Result<(), String> {
  let ComponentAbiType::Struct(frame) = ty else {
    return Err(format!(
      "E_WASI_REALTIME_SIGNATURE: `{definition}` must use `OutboundFrame` struct `(sid: UInt32, payload: String)` in declaration order"
    ));
  };
  let [f0, f1] = frame.fields.as_slice() else {
    return Err(format!(
      "E_WASI_REALTIME_SIGNATURE: `{definition}` `OutboundFrame` must declare exactly fields `(sid: UInt32, payload: String)` in order"
    ));
  };
  let matches_fields = f0.name == "sid"
    && matches!(f0.value_type, ComponentAbiType::Numeric(CalcitNumericRefinement::UInt32))
    && f1.name == "payload"
    && matches!(f1.value_type, ComponentAbiType::String);
  if !matches_fields {
    return Err(format!(
      "E_WASI_REALTIME_SIGNATURE: `{definition}` `OutboundFrame` fields must match WIT order `(sid: UInt32, payload: String)`"
    ));
  }
  Ok(())
}

fn validate_realtime_step_result(definition: &str, ty: &ComponentAbiType) -> Result<(), String> {
  let ComponentAbiType::Struct(step) = ty else {
    return Err(format!(
      "E_WASI_REALTIME_SIGNATURE: `{definition}` ok result must be `StepResult` struct `(frames: List OutboundFrame, dirty: Bool, reel-length: UInt32)`"
    ));
  };
  let [f0, f1, f2] = step.fields.as_slice() else {
    return Err(format!(
      "E_WASI_REALTIME_SIGNATURE: `{definition}` `StepResult` must declare exactly fields `(frames, dirty, reel-length)` in order"
    ));
  };
  if f0.name != "frames" || f1.name != "dirty" || f2.name != "reel-length" {
    return Err(format!(
      "E_WASI_REALTIME_SIGNATURE: `{definition}` `StepResult` fields must match WIT declaration order `(frames, dirty, reel-length)`"
    ));
  }
  let ComponentAbiType::List(frame_ty) = &f0.value_type else {
    return Err(format!(
      "E_WASI_REALTIME_SIGNATURE: `{definition}` `StepResult.:frames` must be `List OutboundFrame`"
    ));
  };
  validate_realtime_outbound_frame(definition, frame_ty.as_ref())?;
  if !matches!(f1.value_type, ComponentAbiType::Bool)
    || !matches!(f2.value_type, ComponentAbiType::Numeric(CalcitNumericRefinement::UInt32))
  {
    return Err(format!(
      "E_WASI_REALTIME_SIGNATURE: `{definition}` `StepResult` expects `:dirty Bool` and `:reel-length UInt32`"
    ));
  }
  Ok(())
}

fn validate_realtime_engine_error(definition: &str, ty: &ComponentAbiType) -> Result<(), String> {
  let ComponentAbiType::Enum(err_enum) = ty else {
    return Err(format!(
      "E_WASI_REALTIME_SIGNATURE: `{definition}` error result must be `EngineError` enum"
    ));
  };
  let matches_variants = err_enum.variants.iter().map(|v| (v.tag.as_str(), v.payload.as_slice())).eq([
    ("invalid-wire", &[ComponentAbiType::String][..]),
    ("invalid-snapshot", &[ComponentAbiType::String][..]),
    ("unknown-op", &[ComponentAbiType::String][..]),
  ]);
  if !matches_variants {
    return Err(format!(
      "E_WASI_REALTIME_SIGNATURE: `{definition}` `EngineError` variants must match WIT declaration order `(invalid-wire String, invalid-snapshot String, unknown-op String)`"
    ));
  }
  Ok(())
}

fn validate_realtime_adapter_signature(adapter: &ComponentExportAdapter) -> Result<(), String> {
  use CalcitNumericRefinement::{UInt32, UInt64};
  use ComponentAbiType::*;

  if adapter.invocation != ComponentAbiInvocation::Sync {
    return Err(format!(
      "E_WASI_REALTIME_SIGNATURE: `{}` in `--world realtime` (`{MODULE}`) must be synchronous",
      adapter.definition
    ));
  }
  match adapter.symbol.as_str() {
    "init-state" => {
      if !matches!(adapter.parameters.as_slice(), [String]) {
        return Err(format!(
          "E_WASI_REALTIME_SIGNATURE: `{}` must take `(String)` and return `Result Unit EngineError`",
          adapter.definition
        ));
      }
      let Result(ok_ty, err_ty) = &adapter.result else {
        return Err(format!(
          "E_WASI_REALTIME_SIGNATURE: `{}` must return `Result Unit EngineError`",
          adapter.definition
        ));
      };
      if !matches!(ok_ty.as_ref(), Unit) {
        return Err(format!(
          "E_WASI_REALTIME_SIGNATURE: `{}` ok result must be `Unit`",
          adapter.definition
        ));
      }
      validate_realtime_engine_error(&adapter.definition, err_ty.as_ref())
    }
    "on-connect" | "on-disconnect" => {
      if !matches!(adapter.parameters.as_slice(), [Numeric(UInt32), Numeric(UInt64)]) {
        return Err(format!(
          "E_WASI_REALTIME_SIGNATURE: `{}` must take `(UInt32, UInt64)` and return `Result StepResult EngineError`",
          adapter.definition
        ));
      }
      let Result(ok_ty, err_ty) = &adapter.result else {
        return Err(format!(
          "E_WASI_REALTIME_SIGNATURE: `{}` must return `Result StepResult EngineError`",
          adapter.definition
        ));
      };
      validate_realtime_step_result(&adapter.definition, ok_ty.as_ref())?;
      validate_realtime_engine_error(&adapter.definition, err_ty.as_ref())
    }
    "on-message" => {
      if !matches!(adapter.parameters.as_slice(), [Numeric(UInt32), String, String, Numeric(UInt64)]) {
        return Err(format!(
          "E_WASI_REALTIME_SIGNATURE: `{}` must take `(UInt32, String, String, UInt64)` and return `Result StepResult EngineError`",
          adapter.definition
        ));
      }
      let Result(ok_ty, err_ty) = &adapter.result else {
        return Err(format!(
          "E_WASI_REALTIME_SIGNATURE: `{}` must return `Result StepResult EngineError`",
          adapter.definition
        ));
      };
      validate_realtime_step_result(&adapter.definition, ok_ty.as_ref())?;
      validate_realtime_engine_error(&adapter.definition, err_ty.as_ref())
    }
    "export-snapshot" => {
      if !adapter.parameters.is_empty() || !matches!(adapter.result, String) {
        return Err(format!(
          "E_WASI_REALTIME_SIGNATURE: `{}` must take `()` and return `String`",
          adapter.definition
        ));
      }
      Ok(())
    }
    other => Err(format!(
      "E_WASI_REALTIME_EXPORT: `{}` declares unsupported export `{other}`; `--world realtime` (`{MODULE}`) only exports {}",
      adapter.definition,
      REQUIRED_EXPORTS.join(", ")
    )),
  }
}

/// Validate imports and Canonical ABI exports for `calcit wasi --world realtime`.
pub(super) fn validate_wasi_realtime_component_in_program(
  program_data: &program::CompiledProgram,
  init_ns: &str,
  allow_custom_imports: bool,
  adapters: &[ComponentExportAdapter],
) -> Result<(), String> {
  if !allow_custom_imports {
    for namespace in deterministic_namespace_order(program_data, None) {
      if !same_package(namespace.as_str(), init_ns) {
        continue;
      }
      let file = program_data.get(namespace.as_str()).expect("ordered namespace must exist");
      for (name, compiled) in deterministic_definition_order(file) {
        if is_wasm_import_def(&compiled.preprocessed_code) {
          return Err(format!(
            "E_WASI_REALTIME_IMPORT: `{namespace}/{name}` declares custom WASM import, which is disallowed in `--world realtime` without `--emit-core`"
          ));
        }
      }
    }
  }

  let mut found = HashSet::new();
  for adapter in adapters {
    if !allow_custom_imports && !REQUIRED_EXPORTS.contains(&adapter.symbol.as_str()) {
      return Err(format!(
        "E_WASI_REALTIME_EXPORT: `{}` declares unexpected export `{}`; `--world realtime` (`{MODULE}`) exports {}",
        adapter.definition,
        adapter.symbol,
        REQUIRED_EXPORTS.join(", ")
      ));
    }
    if REQUIRED_EXPORTS.contains(&adapter.symbol.as_str()) {
      if let Some(interface) = &adapter.interface {
        return Err(format!(
          "E_WASI_REALTIME_EXPORT: `{}` declares WIT interface `{interface}`, but `--world realtime` (`{MODULE}`) exports top-level world functions only",
          adapter.definition
        ));
      }
      validate_realtime_adapter_signature(adapter)?;
      found.insert(adapter.symbol.as_str());
    }
  }

  let missing: Vec<&str> = REQUIRED_EXPORTS
    .iter()
    .copied()
    .filter(|required| !found.contains(required))
    .collect();
  if !missing.is_empty() {
    return Err(format!(
      "E_WASI_REALTIME_EXPORT: `--world realtime` (`{MODULE}`) requires `defwasm-export` definitions for {}; missing: {}",
      REQUIRED_EXPORTS.join(", "),
      missing.join(", ")
    ));
  }
  Ok(())
}

/// Package a Canonical ABI core module targeting `calcit:realtime@0.1.0` as a validated WASM Component.
pub(crate) fn package_realtime_component(mut core: Vec<u8>) -> Result<Vec<u8>, String> {
  wasm_encoder::CustomSection {
    name: "component-type".into(),
    data: include_bytes!("realtime-server.section").as_slice().into(),
  }
  .append_to(&mut core);
  let err = |e| format!("E_WASI_REALTIME_PACKAGE: core module does not implement the {MODULE} realtime world Canonical ABI: {e:#}");
  wit_component::ComponentEncoder::default()
    .module(&core)
    .map_err(err)?
    .validate(true)
    .encode()
    .map_err(err)
}
