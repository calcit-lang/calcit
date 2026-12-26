//! Capability, world, HTTP/DB, realtime, and export symbol validation for Perceus components.

use std::collections::{HashMap, HashSet};

use calcit_core::calcit::{CalcitNumericRefinement, CalcitTypeAnnotation};
use calcit_core::perceus_rc::{PerceusDefKind, PerceusExpr, PerceusExprKind, PerceusFn, PerceusProgram};
use calcit_core::typed_ir::TypedExportKind;

use crate::perceus_codegen::{PerceusCodegenError, PerceusWasmOptions, extract_applied_type_args, unwrap_schema_alias};
use crate::{WasiWorld, WasmBoundary};

use super::cabi_types::{CabiExportAdapter, CabiImportAdapter, CabiType};
use super::plan::is_nominal_core_type;

pub(super) fn require_wasi_component_capability(
  owner: &str,
  op: &str,
  options: &PerceusWasmOptions,
  allow_in_http: bool,
) -> Result<(), PerceusCodegenError> {
  if !options.wasi {
    return Err(PerceusCodegenError::new(
      owner,
      format!("E_WASM_CAPABILITY: `{op}` requires `calcit wasi` and is unavailable on freestanding `calcit wasm`"),
    ));
  }
  if options.boundary != WasmBoundary::Component {
    return Err(PerceusCodegenError::new(
      owner,
      format!("`{op}` requires `--boundary component` on `calcit wasi` (WASI 0.3.1 Component Model)"),
    ));
  }
  if options.world == WasiWorld::Http && !allow_in_http {
    return Err(PerceusCodegenError::new(
      owner,
      format!(
        "E_WASI_HTTP: `{op}` is not supported in `--world http` (`wasi:http/proxy@{}`)",
        options.wasi_version
      ),
    ));
  }
  if options.world == WasiWorld::Realtime {
    return Err(PerceusCodegenError::new(
      owner,
      format!(
        "E_WASI_REALTIME: `{op}` is not supported in `--world realtime` (`{}`)",
        crate::realtime_server::MODULE
      ),
    ));
  }
  if options.world == WasiWorld::Component {
    return Err(PerceusCodegenError::new(
      owner,
      format!(
        "E_WASM_CAPABILITY: `{op}` is not supported in `--world component`; import a capability interface via `defwasm-import` instead"
      ),
    ));
  }
  Ok(())
}

pub(super) fn require_wasi_wait_capability(owner: &str, op: &str, options: &PerceusWasmOptions) -> Result<(), PerceusCodegenError> {
  if !options.wasi {
    return Err(PerceusCodegenError::new(
      owner,
      format!("E_WASM_CAPABILITY: `{op}` requires `calcit wasi` and is unavailable on freestanding `calcit wasm`"),
    ));
  }
  if options.world == WasiWorld::Http {
    return Err(PerceusCodegenError::new(
      owner,
      format!(
        "E_WASI_HTTP: `{op}` is not supported in `--world http` (`wasi:http/proxy@{}`)",
        options.wasi_version
      ),
    ));
  }
  if options.world == WasiWorld::Realtime {
    return Err(PerceusCodegenError::new(
      owner,
      format!(
        "E_WASI_REALTIME: `{op}` is not supported in `--world realtime` (`{}`)",
        crate::realtime_server::MODULE
      ),
    ));
  }
  if options.world == WasiWorld::Component {
    return Err(PerceusCodegenError::new(
      owner,
      format!(
        "E_WASM_CAPABILITY: `{op}` is not supported in `--world component`; import a capability interface via `defwasm-import` instead"
      ),
    ));
  }
  Ok(())
}

const PERCEUS_WASI_DB_SQL_MODULE: &str = "calcit:db/sql@0.1.0";
const PERCEUS_WASI_DB_KV_MODULE: &str = "calcit:db/kv@0.1.0";

pub(super) fn is_perceus_reserved_wasi_command_module(module: &str) -> bool {
  [
    "wasi:cli/",
    "[export]wasi:cli/",
    "wasi:clocks/",
    "wasi:filesystem/",
    "wasi:random/",
    "wasi:sockets/",
  ]
  .iter()
  .any(|prefix| module.starts_with(prefix))
}

pub(super) fn validate_perceus_command_imports(
  emit_core: bool,
  import_adapters: &HashMap<String, CabiImportAdapter>,
) -> Result<(), PerceusCodegenError> {
  let mut owners: Vec<&String> = import_adapters.keys().collect();
  owners.sort();
  for owner in owners {
    let adapter = &import_adapters[owner];
    if is_perceus_reserved_wasi_command_module(&adapter.module) {
      return Err(PerceusCodegenError::new(
        owner,
        format!(
          "E_WASI_COMMAND: `{owner}` declares reserved WASI command import `{}`; compiler-managed WASI interfaces cannot be overridden",
          adapter.module
        ),
      ));
    }
    if emit_core {
      continue;
    }
    if adapter.is_async {
      return Err(PerceusCodegenError::new(
        owner,
        format!(
          "E_WASM_CAPABILITY: async `defwasm-import` `{owner}` is not supported by automatic WIT world assembly in `--world command` (pass `--emit-core` to embed an external WIT world)"
        ),
      ));
    }
    if let Err(err) = crate::wit_world::parse_wit_interface_path(&adapter.module) {
      return Err(PerceusCodegenError::new(
        owner,
        format!(
          "E_WASM_CAPABILITY: `{owner}` declares non-WIT WASM import `{}` ({err}); `calcit wasi --world command` automatically assembles valid WIT interfaces `<namespace>:<package>/<interface>[@<semver>]` (pass `--emit-core` to emit a composable core module)",
          adapter.module
        ),
      ));
    }
    crate::wit_world::validate_custom_wit_import(owner, adapter)
      .map_err(|e| PerceusCodegenError::new(owner, format!("E_COMPONENT_IR_CONTRACT: {e}")))?;
  }
  Ok(())
}

pub(super) fn is_perceus_reserved_wasi_http_module(module: &str) -> bool {
  ["wasi:http/", "wasi:io/", "wasi:clocks/", "wasi:cli/", "wasi:random/"]
    .iter()
    .any(|prefix| module.starts_with(prefix))
}

fn is_valid_cabi_http_header_struct(ty: &CabiType) -> bool {
  let CabiType::Struct { wit_fields, .. } = ty else {
    return false;
  };
  matches!(
    wit_fields.as_slice(),
    [(n0, CabiType::String), (n1, CabiType::Buffer)] if n0.ref_str() == "name" && n1.ref_str() == "value"
  )
}

fn validate_perceus_http_upstream_import(owner: &str, adapter: &CabiImportAdapter) -> Result<(), PerceusCodegenError> {
  use CalcitNumericRefinement::{UInt16, UInt32};
  let module = crate::http_outgoing::MODULE;
  let err = || {
    PerceusCodegenError::new(
      owner,
      format!(
        "E_WASI_HTTP: {owner} must match synchronous {module}.send (method, path, body, timeout-ms, max-response-bytes), {module}.send-with-headers (method, path, headers, body, timeout-ms, max-response-bytes), or {module}.send-to (upstream, method, path, headers, body, timeout-ms, max-response-bytes) -> Result<Response,Failure>"
      ),
    )
  };
  if adapter.is_async {
    return Err(err());
  }
  let params: Vec<&CabiType> = adapter.params.iter().map(|(t, _)| t).collect();
  let method_variants = match (adapter.symbol.as_str(), params.as_slice()) {
    (
      "send",
      [
        CabiType::Enum {
          wit_variants: method_vars, ..
        },
        CabiType::String,
        CabiType::Buffer,
        CabiType::Numeric(UInt32),
        CabiType::Numeric(UInt32),
      ],
    ) => method_vars,
    (
      "send-with-headers",
      [
        CabiType::Enum {
          wit_variants: method_vars, ..
        },
        CabiType::String,
        CabiType::List(req_hdr),
        CabiType::Buffer,
        CabiType::Numeric(UInt32),
        CabiType::Numeric(UInt32),
      ],
    ) if is_valid_cabi_http_header_struct(req_hdr.as_ref()) => method_vars,
    (
      "send-to",
      [
        CabiType::String,
        CabiType::Enum {
          wit_variants: method_vars, ..
        },
        CabiType::String,
        CabiType::List(req_hdr),
        CabiType::Buffer,
        CabiType::Numeric(UInt32),
        CabiType::Numeric(UInt32),
      ],
    ) if is_valid_cabi_http_header_struct(req_hdr.as_ref()) => method_vars,
    _ => return Err(err()),
  };
  let CabiType::Result(ok_ty, fail_ty) = &adapter.result.0 else {
    return Err(err());
  };
  let (
    CabiType::Struct {
      wit_fields: resp_fields, ..
    },
    CabiType::Enum {
      wit_variants: fail_variants,
      ..
    },
  ) = (ok_ty.as_ref(), fail_ty.as_ref())
  else {
    return Err(err());
  };
  let [
    (f0, CabiType::Buffer),
    (f1, CabiType::List(hdr_item)),
    (f2, CabiType::Numeric(UInt16)),
  ] = resp_fields.as_slice()
  else {
    return Err(err());
  };
  if [f0.ref_str(), f1.ref_str(), f2.ref_str()] != ["body", "headers", "status"] || !is_valid_cabi_http_header_struct(hdr_item.as_ref())
  {
    return Err(err());
  }
  let is_legacy_two_method = method_variants
    .iter()
    .map(|(t, p)| (t.ref_str(), p.as_slice()))
    .eq([("get", &[][..]), ("post", &[][..])]);
  let is_full_rest_method = method_variants.iter().map(|(t, p)| (t.ref_str(), p.as_slice())).eq([
    ("get", &[][..]),
    ("post", &[][..]),
    ("put", &[][..]),
    ("delete", &[][..]),
    ("patch", &[][..]),
    ("head", &[][..]),
    ("options", &[][..]),
  ]);
  let method_ok = is_legacy_two_method || is_full_rest_method;
  let failure_ok = fail_variants.iter().map(|(t, p)| (t.ref_str(), p.as_slice())).eq([
    ("capability-denied", &[][..]),
    ("deadline", &[][..]),
    ("invalid-limit", &[][..]),
    ("invalid-target", &[][..]),
    ("request-too-large", &[][..]),
    ("response-too-large", &[][..]),
    ("transport", &[CabiType::String][..]),
  ]);
  if !method_ok || !failure_ok {
    return Err(err());
  }
  Ok(())
}

fn pin_perceus_db_nominal_id<'a>(
  owner: &str,
  slot: &mut Option<&'a str>,
  id: &'a str,
  label: &str,
  context: &str,
) -> Result<(), PerceusCodegenError> {
  if let Some(expected) = *slot
    && expected != id
  {
    return Err(PerceusCodegenError::new(
      owner,
      format!("E_WASI_HTTP: `{context}` must reuse the shared `{label}` nominal type `{expected}`, got `{id}`"),
    ));
  }
  *slot = Some(id);
  Ok(())
}

fn validate_perceus_db_error_type<'a>(
  owner: &str,
  ty: &'a CabiType,
  slot: &mut Option<&'a str>,
  context: &str,
) -> Result<(), PerceusCodegenError> {
  const EXPECTED: [&str; 8] = [
    "backend",
    "capability-denied",
    "constraint-violation",
    "decode-error",
    "invalid-query",
    "timeout",
    "tx-error",
    "unsupported",
  ];
  let CabiType::Enum {
    base_key, wit_variants, ..
  } = ty
  else {
    return Err(PerceusCodegenError::new(
      owner,
      format!("E_WASI_HTTP: `{context}` error type must be nominal enum `DbError`"),
    ));
  };
  let ok = wit_variants.len() == EXPECTED.len()
    && wit_variants
      .iter()
      .zip(EXPECTED.iter())
      .all(|((tag, payload), exp)| tag.ref_str() == *exp && matches!(payload.as_slice(), [CabiType::String]));
  if !ok {
    return Err(PerceusCodegenError::new(
      owner,
      format!(
        "E_WASI_HTTP: `{context}` `DbError` enum `{base_key}` must define alphabetical variants `{}` each carrying `String`",
        EXPECTED.join(", ")
      ),
    ));
  }
  pin_perceus_db_nominal_id(owner, slot, base_key.as_str(), "DbError", context)
}

fn validate_perceus_db_param_list<'a>(
  owner: &str,
  ty: &'a CabiType,
  slot: &mut Option<&'a str>,
  context: &str,
) -> Result<(), PerceusCodegenError> {
  let CabiType::List(item) = ty else {
    return Err(PerceusCodegenError::new(
      owner,
      format!("E_WASI_HTTP: `{context}` SQL params argument must be `List DbParam`"),
    ));
  };
  let CabiType::Enum {
    base_key, wit_variants: v, ..
  } = item.as_ref()
  else {
    return Err(PerceusCodegenError::new(
      owner,
      format!("E_WASI_HTTP: `{context}` SQL params item type must be nominal enum `DbParam`"),
    ));
  };
  let ok = v.len() == 6
    && v[0].0.ref_str() == "bool-value"
    && matches!(v[0].1.as_slice(), [CabiType::Bool])
    && v[1].0.ref_str() == "bytes-value"
    && matches!(v[1].1.as_slice(), [CabiType::Buffer])
    && v[2].0.ref_str() == "float-value"
    && matches!(v[2].1.as_slice(), [CabiType::Numeric(CalcitNumericRefinement::Float64)])
    && v[3].0.ref_str() == "int-value"
    && matches!(v[3].1.as_slice(), [CabiType::Numeric(CalcitNumericRefinement::Int64)])
    && v[4].0.ref_str() == "null-value"
    && v[4].1.is_empty()
    && v[5].0.ref_str() == "text-value"
    && matches!(v[5].1.as_slice(), [CabiType::String]);
  if !ok {
    return Err(PerceusCodegenError::new(
      owner,
      format!(
        "E_WASI_HTTP: `{context}` `DbParam` enum `{base_key}` must define exact alphabetical variants `:bool-value Bool`, `:bytes-value Buffer`, `:float-value Float64`, `:int-value Int64`, `:null-value`, `:text-value String`"
      ),
    ));
  }
  pin_perceus_db_nominal_id(owner, slot, base_key.as_str(), "DbParam", context)
}

fn validate_perceus_db_exec_result<'a>(
  owner: &str,
  ty: &'a CabiType,
  slot: &mut Option<&'a str>,
  context: &str,
) -> Result<(), PerceusCodegenError> {
  let CabiType::Struct { base_key, wit_fields, .. } = ty else {
    return Err(PerceusCodegenError::new(
      owner,
      format!("E_WASI_HTTP: `{context}` ok result must be nominal struct `DbExecResult`"),
    ));
  };
  let ok = matches!(
    wit_fields.as_slice(),
    [(f0, CabiType::Option(inner)), (f1, CabiType::Numeric(CalcitNumericRefinement::UInt64))]
      if f0.ref_str() == "last-insert-id"
        && matches!(inner.as_ref(), CabiType::Numeric(CalcitNumericRefinement::Int64))
        && f1.ref_str() == "rows-affected"
  );
  if !ok {
    return Err(PerceusCodegenError::new(
      owner,
      format!(
        "E_WASI_HTTP: `{context}` `DbExecResult` struct `{base_key}` must define `(:last-insert-id (Option Int64)) (:rows-affected UInt64)`"
      ),
    ));
  }
  pin_perceus_db_nominal_id(owner, slot, base_key.as_str(), "DbExecResult", context)
}

fn validate_perceus_db_query_result<'a>(
  owner: &str,
  ty: &'a CabiType,
  slot: &mut Option<&'a str>,
  context: &str,
) -> Result<(), PerceusCodegenError> {
  let CabiType::Struct { base_key, wit_fields, .. } = ty else {
    return Err(PerceusCodegenError::new(
      owner,
      format!("E_WASI_HTTP: `{context}` ok result must be nominal struct `DbQueryResult`"),
    ));
  };
  let ok = matches!(
    wit_fields.as_slice(),
    [(f0, CabiType::List(col)), (f1, CabiType::String)]
      if f0.ref_str() == "columns" && matches!(col.as_ref(), CabiType::String) && f1.ref_str() == "rows-json"
  );
  if !ok {
    return Err(PerceusCodegenError::new(
      owner,
      format!(
        "E_WASI_HTTP: `{context}` `DbQueryResult` struct `{base_key}` must define `(:columns (List String)) (:rows-json String)`"
      ),
    ));
  }
  pin_perceus_db_nominal_id(owner, slot, base_key.as_str(), "DbQueryResult", context)
}

pub(super) fn validate_perceus_http_imports(
  allow_custom_imports: bool,
  import_adapters: &HashMap<String, CabiImportAdapter>,
) -> Result<(), PerceusCodegenError> {
  let mut owners: Vec<&String> = import_adapters.keys().collect();
  owners.sort();

  let mut db_error_id: Option<&str> = None;
  let mut db_param_id: Option<&str> = None;
  let mut db_exec_result_id: Option<&str> = None;
  let mut db_query_result_id: Option<&str> = None;

  for owner_key in owners {
    let owner = owner_key.as_str();
    let adapter = &import_adapters[owner_key];
    if adapter.module == crate::http_outgoing::MODULE {
      validate_perceus_http_upstream_import(owner, adapter)?;
      continue;
    }
    if !matches!(adapter.module.as_str(), PERCEUS_WASI_DB_SQL_MODULE | PERCEUS_WASI_DB_KV_MODULE) {
      if is_perceus_reserved_wasi_http_module(&adapter.module) {
        return Err(PerceusCodegenError::new(
          owner,
          format!(
            "E_WASI_HTTP: `{owner}` declares reserved WASI HTTP import `{}`; compiler-managed WASI interfaces cannot be overridden",
            adapter.module
          ),
        ));
      }
      if adapter.is_async {
        return Err(PerceusCodegenError::new(
          owner,
          format!("E_WASI_HTTP: async `defwasm-import` `{owner}` is not supported in synchronous Preview 2 `--world http`"),
        ));
      }
      if !allow_custom_imports {
        if let Err(err) = crate::wit_world::parse_wit_interface_path(&adapter.module) {
          return Err(PerceusCodegenError::new(
            owner,
            format!(
              "E_WASM_CAPABILITY: `{owner}` declares non-WIT WASM import `{}` ({err}); `calcit wasi --world http` automatically assembles valid WIT interfaces `<namespace>:<package>/<interface>[@<semver>]` (pass `--emit-core` to emit a composable core module)",
              adapter.module
            ),
          ));
        }
        crate::wit_world::validate_custom_wit_import(owner, adapter)
          .map_err(|e| PerceusCodegenError::new(owner, format!("E_COMPONENT_IR_CONTRACT: {e}")))?;
      }
      continue;
    }

    let context = format!("{owner} ({}.{})", adapter.module, adapter.symbol);
    if adapter.is_async {
      return Err(PerceusCodegenError::new(
        owner,
        format!("E_WASI_HTTP: `{context}` must be a synchronous import; async Task imports are not supported on `calcit:db@0.1.0`"),
      ));
    }
    let CabiType::Result(ok_type, err_type) = &adapter.result.0 else {
      return Err(PerceusCodegenError::new(
        owner,
        format!("E_WASI_HTTP: `{context}` return schema must be `Result <Ok> DbError`"),
      ));
    };
    validate_perceus_db_error_type(owner, err_type.as_ref(), &mut db_error_id, &context)?;

    let params: Vec<&CabiType> = adapter.params.iter().map(|(t, _)| t).collect();
    match (adapter.module.as_str(), adapter.symbol.as_str()) {
      (PERCEUS_WASI_DB_SQL_MODULE, sym @ ("query" | "exec")) => {
        let [sql, sql_params] = params.as_slice() else {
          return Err(PerceusCodegenError::new(
            owner,
            format!("E_WASI_HTTP: `{context}` expects `(String, List DbParam)` parameters"),
          ));
        };
        if !matches!(sql, CabiType::String) {
          return Err(PerceusCodegenError::new(
            owner,
            format!("E_WASI_HTTP: `{context}` first parameter must be `String`"),
          ));
        }
        validate_perceus_db_param_list(owner, sql_params, &mut db_param_id, &context)?;
        if sym == "query" {
          validate_perceus_db_query_result(owner, ok_type.as_ref(), &mut db_query_result_id, &context)?;
        } else {
          validate_perceus_db_exec_result(owner, ok_type.as_ref(), &mut db_exec_result_id, &context)?;
        }
      }
      (PERCEUS_WASI_DB_SQL_MODULE, "tx-begin") => {
        if !params.is_empty() {
          return Err(PerceusCodegenError::new(
            owner,
            format!("E_WASI_HTTP: `{context}` expects 0 parameters"),
          ));
        }
        if !matches!(ok_type.as_ref(), CabiType::Numeric(CalcitNumericRefinement::UInt64)) {
          return Err(PerceusCodegenError::new(
            owner,
            format!("E_WASI_HTTP: `{context}` ok result must be `UInt64`"),
          ));
        }
      }
      (PERCEUS_WASI_DB_SQL_MODULE, sym @ ("tx-query" | "tx-exec")) => {
        let [tx_id, sql, sql_params] = params.as_slice() else {
          return Err(PerceusCodegenError::new(
            owner,
            format!("E_WASI_HTTP: `{context}` expects `(UInt64, String, List DbParam)` parameters"),
          ));
        };
        if !matches!(tx_id, CabiType::Numeric(CalcitNumericRefinement::UInt64)) || !matches!(sql, CabiType::String) {
          return Err(PerceusCodegenError::new(
            owner,
            format!("E_WASI_HTTP: `{context}` expects `(UInt64, String, List DbParam)` parameters"),
          ));
        }
        validate_perceus_db_param_list(owner, sql_params, &mut db_param_id, &context)?;
        if sym == "tx-query" {
          validate_perceus_db_query_result(owner, ok_type.as_ref(), &mut db_query_result_id, &context)?;
        } else {
          validate_perceus_db_exec_result(owner, ok_type.as_ref(), &mut db_exec_result_id, &context)?;
        }
      }
      (PERCEUS_WASI_DB_SQL_MODULE, "tx-commit" | "tx-rollback") => {
        let [tx_id] = params.as_slice() else {
          return Err(PerceusCodegenError::new(
            owner,
            format!("E_WASI_HTTP: `{context}` expects `(UInt64)` parameter"),
          ));
        };
        if !matches!(tx_id, CabiType::Numeric(CalcitNumericRefinement::UInt64)) {
          return Err(PerceusCodegenError::new(
            owner,
            format!("E_WASI_HTTP: `{context}` parameter must be `UInt64`"),
          ));
        }
        if !matches!(ok_type.as_ref(), CabiType::Unit) {
          return Err(PerceusCodegenError::new(
            owner,
            format!("E_WASI_HTTP: `{context}` ok result must be `Unit`"),
          ));
        }
      }
      (PERCEUS_WASI_DB_KV_MODULE, "get") => {
        let [key] = params.as_slice() else {
          return Err(PerceusCodegenError::new(
            owner,
            format!("E_WASI_HTTP: `{context}` expects `(String)` parameter"),
          ));
        };
        if !matches!(key, CabiType::String) {
          return Err(PerceusCodegenError::new(
            owner,
            format!("E_WASI_HTTP: `{context}` parameter must be `String`"),
          ));
        }
        if !matches!(ok_type.as_ref(), CabiType::Option(inner) if matches!(inner.as_ref(), CabiType::Buffer)) {
          return Err(PerceusCodegenError::new(
            owner,
            format!("E_WASI_HTTP: `{context}` ok result must be `Option Buffer`"),
          ));
        }
      }
      (PERCEUS_WASI_DB_KV_MODULE, "set") => {
        let [key, value, ttl_ms] = params.as_slice() else {
          return Err(PerceusCodegenError::new(
            owner,
            format!("E_WASI_HTTP: `{context}` expects `(String, Buffer, Option UInt64)` parameters"),
          ));
        };
        let ttl_ok = matches!(
          ttl_ms,
          CabiType::Option(inner) if matches!(inner.as_ref(), CabiType::Numeric(CalcitNumericRefinement::UInt64))
        );
        if !matches!(key, CabiType::String) || !matches!(value, CabiType::Buffer) || !ttl_ok {
          return Err(PerceusCodegenError::new(
            owner,
            format!("E_WASI_HTTP: `{context}` expects `(String, Buffer, Option UInt64)` parameters"),
          ));
        }
        if !matches!(ok_type.as_ref(), CabiType::Unit) {
          return Err(PerceusCodegenError::new(
            owner,
            format!("E_WASI_HTTP: `{context}` ok result must be `Unit`"),
          ));
        }
      }
      (PERCEUS_WASI_DB_KV_MODULE, "delete") => {
        let [key] = params.as_slice() else {
          return Err(PerceusCodegenError::new(
            owner,
            format!("E_WASI_HTTP: `{context}` expects `(String)` parameter"),
          ));
        };
        if !matches!(key, CabiType::String) {
          return Err(PerceusCodegenError::new(
            owner,
            format!("E_WASI_HTTP: `{context}` parameter must be `String`"),
          ));
        }
        if !matches!(ok_type.as_ref(), CabiType::Bool) {
          return Err(PerceusCodegenError::new(
            owner,
            format!("E_WASI_HTTP: `{context}` ok result must be `Bool`"),
          ));
        }
      }
      _ => {
        return Err(PerceusCodegenError::new(
          owner,
          format!("E_WASI_HTTP: `{context}` is not part of the pinned `calcit:db@0.1.0` contract"),
        ));
      }
    }
  }
  Ok(())
}

fn collect_referenced_expr_defs(expr: &PerceusExpr, out: &mut HashSet<String>) {
  match &expr.kind {
    PerceusExprKind::Dup { body, .. } | PerceusExprKind::Drop { body, .. } | PerceusExprKind::DropReuse { body, .. } => {
      collect_referenced_expr_defs(body, out);
    }
    PerceusExprKind::Let { init, body, .. } => {
      collect_referenced_expr_defs(init, out);
      for b in body {
        collect_referenced_expr_defs(b, out);
      }
    }
    PerceusExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      collect_referenced_expr_defs(cond, out);
      collect_referenced_expr_defs(then_branch, out);
      collect_referenced_expr_defs(else_branch, out);
    }
    PerceusExprKind::Do(items)
    | PerceusExprKind::Recur(items)
    | PerceusExprKind::ListLiteral { elements: items, .. }
    | PerceusExprKind::SetLiteral { elements: items, .. } => {
      for item in items {
        collect_referenced_expr_defs(item, out);
      }
    }
    PerceusExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        collect_referenced_expr_defs(k, out);
        collect_referenced_expr_defs(v, out);
      }
    }
    PerceusExprKind::Lambda { func, .. } => {
      for b in &func.body {
        collect_referenced_expr_defs(b, out);
      }
    }
    PerceusExprKind::CallDynamic { callee, args } => {
      collect_referenced_expr_defs(callee, out);
      for a in args {
        collect_referenced_expr_defs(a, out);
      }
    }
    PerceusExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      out.insert(format!("{callee_ns}/{callee_def}"));
      for a in args {
        collect_referenced_expr_defs(a, out);
      }
    }
    PerceusExprKind::GlobalRef { ns, def, .. } => {
      out.insert(format!("{ns}/{def}"));
    }
    PerceusExprKind::CallProc { args, .. } | PerceusExprKind::EnumConstruct { payloads: args, .. } => {
      for a in args {
        collect_referenced_expr_defs(a, out);
      }
    }
    PerceusExprKind::CallMethod { receiver, args, .. } => {
      collect_referenced_expr_defs(receiver, out);
      for a in args {
        collect_referenced_expr_defs(a, out);
      }
    }
    PerceusExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      collect_referenced_expr_defs(trait_ref, out);
      collect_referenced_expr_defs(receiver, out);
      for a in args {
        collect_referenced_expr_defs(a, out);
      }
    }
    PerceusExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        collect_referenced_expr_defs(v, out);
      }
    }
    PerceusExprKind::StructFieldGet { target, .. }
    | PerceusExprKind::AnyBox { value: target, .. }
    | PerceusExprKind::AnyDowncast { boxed: target, .. }
    | PerceusExprKind::DynBox { value: target, .. } => {
      collect_referenced_expr_defs(target, out);
    }
    PerceusExprKind::StructFieldUpdate { target, updates } => {
      collect_referenced_expr_defs(target, out);
      for u in updates {
        collect_referenced_expr_defs(&u.value, out);
      }
    }
    PerceusExprKind::ReuseAlloc { kind, .. } => match kind {
      calcit_core::perceus_rc::ReuseAllocKind::StructUpdate { updates } => {
        for u in updates {
          collect_referenced_expr_defs(&u.value, out);
        }
      }
      calcit_core::perceus_rc::ReuseAllocKind::StructConstruct { fields, .. } => {
        for (_, v) in fields {
          collect_referenced_expr_defs(v, out);
        }
      }
      calcit_core::perceus_rc::ReuseAllocKind::EnumConstruct { payloads, .. } => {
        for p in payloads {
          collect_referenced_expr_defs(p, out);
        }
      }
    },
    PerceusExprKind::Match { scrutinee, arms, .. } => {
      collect_referenced_expr_defs(scrutinee, out);
      for arm in arms {
        collect_referenced_expr_defs(&arm.body, out);
      }
    }
    PerceusExprKind::ResetRef { target, value } => {
      collect_referenced_expr_defs(target, out);
      collect_referenced_expr_defs(value, out);
    }
    _ => {}
  }
}

pub(super) fn collect_referenced_program_defs(program: &PerceusProgram) -> HashSet<String> {
  let mut out = HashSet::new();
  for module in program.modules.values() {
    for def in module.defs.values() {
      match &def.kind {
        PerceusDefKind::Function(pf) => {
          if !matches!(pf.export_kind, TypedExportKind::WasmImport { .. }) {
            for e in &pf.body {
              collect_referenced_expr_defs(e, &mut out);
            }
          }
        }
        PerceusDefKind::GlobalRef { init, .. } => {
          collect_referenced_expr_defs(init, &mut out);
        }
        PerceusDefKind::Const(init) => {
          collect_referenced_expr_defs(init, &mut out);
        }
        PerceusDefKind::ImplDef(impl_block) => {
          for (_, m) in &impl_block.methods {
            collect_referenced_expr_defs(m, &mut out);
          }
        }
        _ => {}
      }
    }
  }
  out
}

fn validate_perceus_realtime_outbound_frame(definition: &str, ty: &CabiType) -> Result<(), PerceusCodegenError> {
  let CabiType::Struct { wit_fields, .. } = ty else {
    return Err(PerceusCodegenError::new(
      definition,
      format!("E_WASI_REALTIME: `{definition}` must use `OutboundFrame` struct `(sid: UInt32, payload: String)` in declaration order"),
    ));
  };
  let [(t0, f0), (t1, f1)] = wit_fields.as_slice() else {
    return Err(PerceusCodegenError::new(
      definition,
      format!("E_WASI_REALTIME: `{definition}` `OutboundFrame` must declare exactly fields `(sid: UInt32, payload: String)` in order"),
    ));
  };
  let matches_fields = t0.ref_str() == "sid"
    && matches!(f0, CabiType::Numeric(CalcitNumericRefinement::UInt32))
    && t1.ref_str() == "payload"
    && matches!(f1, CabiType::String);
  if !matches_fields {
    return Err(PerceusCodegenError::new(
      definition,
      format!("E_WASI_REALTIME: `{definition}` `OutboundFrame` fields must match WIT order `(sid: UInt32, payload: String)`"),
    ));
  }
  Ok(())
}

fn validate_perceus_realtime_step_result(definition: &str, ty: &CabiType) -> Result<(), PerceusCodegenError> {
  let CabiType::Struct { wit_fields, .. } = ty else {
    return Err(PerceusCodegenError::new(
      definition,
      format!(
        "E_WASI_REALTIME: `{definition}` ok result must be `StepResult` struct `(frames: List OutboundFrame, dirty: Bool, reel-length: UInt32)`"
      ),
    ));
  };
  let [(t0, f0), (t1, f1), (t2, f2)] = wit_fields.as_slice() else {
    return Err(PerceusCodegenError::new(
      definition,
      format!("E_WASI_REALTIME: `{definition}` `StepResult` must declare exactly fields `(frames, dirty, reel-length)` in order"),
    ));
  };
  if t0.ref_str() != "frames" || t1.ref_str() != "dirty" || t2.ref_str() != "reel-length" {
    return Err(PerceusCodegenError::new(
      definition,
      format!("E_WASI_REALTIME: `{definition}` `StepResult` fields must match WIT declaration order `(frames, dirty, reel-length)`"),
    ));
  }
  let CabiType::List(frame_ty) = f0 else {
    return Err(PerceusCodegenError::new(
      definition,
      format!("E_WASI_REALTIME: `{definition}` `StepResult.:frames` must be `List OutboundFrame`"),
    ));
  };
  validate_perceus_realtime_outbound_frame(definition, frame_ty.as_ref())?;
  if !matches!(f1, CabiType::Bool) || !matches!(f2, CabiType::Numeric(CalcitNumericRefinement::UInt32)) {
    return Err(PerceusCodegenError::new(
      definition,
      format!("E_WASI_REALTIME: `{definition}` `StepResult` expects `:dirty Bool` and `:reel-length UInt32`"),
    ));
  }
  Ok(())
}

fn validate_perceus_realtime_engine_error(definition: &str, ty: &CabiType) -> Result<(), PerceusCodegenError> {
  let CabiType::Enum { wit_variants, .. } = ty else {
    return Err(PerceusCodegenError::new(
      definition,
      format!("E_WASI_REALTIME: `{definition}` error result must be `EngineError` enum"),
    ));
  };
  let matches_variants = wit_variants.iter().map(|(tag, payload)| (tag.ref_str(), payload.as_slice())).eq([
    ("invalid-wire", &[CabiType::String][..]),
    ("invalid-snapshot", &[CabiType::String][..]),
    ("unknown-op", &[CabiType::String][..]),
  ]);
  if !matches_variants {
    return Err(PerceusCodegenError::new(
      definition,
      format!(
        "E_WASI_REALTIME: `{definition}` `EngineError` variants must match WIT declaration order `(invalid-wire String, invalid-snapshot String, unknown-op String)`"
      ),
    ));
  }
  Ok(())
}

fn validate_perceus_realtime_adapter_signature(adapter: &CabiExportAdapter) -> Result<(), PerceusCodegenError> {
  use crate::realtime_server::{MODULE, REQUIRED_EXPORTS};
  use CalcitNumericRefinement::{UInt32, UInt64};

  let param_types: Vec<&CabiType> = adapter.params.iter().map(|(t, _)| t).collect();
  let res_ty = &adapter.result.0;
  let def = &adapter.owner;

  match adapter.raw_symbol.as_str() {
    "init-state" => {
      if !matches!(param_types.as_slice(), [CabiType::String]) {
        return Err(PerceusCodegenError::new(
          def,
          format!("E_WASI_REALTIME: `{def}` must take `(String)` and return `Result Unit EngineError`"),
        ));
      }
      let CabiType::Result(ok_ty, err_ty) = res_ty else {
        return Err(PerceusCodegenError::new(
          def,
          format!("E_WASI_REALTIME: `{def}` must return `Result Unit EngineError`"),
        ));
      };
      if !matches!(ok_ty.as_ref(), CabiType::Unit) {
        return Err(PerceusCodegenError::new(
          def,
          format!("E_WASI_REALTIME: `{def}` ok result must be `Unit`"),
        ));
      }
      validate_perceus_realtime_engine_error(def, err_ty.as_ref())
    }
    "on-connect" | "on-disconnect" => {
      if !matches!(param_types.as_slice(), [CabiType::Numeric(UInt32), CabiType::Numeric(UInt64)]) {
        return Err(PerceusCodegenError::new(
          def,
          format!("E_WASI_REALTIME: `{def}` must take `(UInt32, UInt64)` and return `Result StepResult EngineError`"),
        ));
      }
      let CabiType::Result(ok_ty, err_ty) = res_ty else {
        return Err(PerceusCodegenError::new(
          def,
          format!("E_WASI_REALTIME: `{def}` must return `Result StepResult EngineError`"),
        ));
      };
      validate_perceus_realtime_step_result(def, ok_ty.as_ref())?;
      validate_perceus_realtime_engine_error(def, err_ty.as_ref())
    }
    "on-message" => {
      if !matches!(
        param_types.as_slice(),
        [
          CabiType::Numeric(UInt32),
          CabiType::String,
          CabiType::String,
          CabiType::Numeric(UInt64)
        ]
      ) {
        return Err(PerceusCodegenError::new(
          def,
          format!("E_WASI_REALTIME: `{def}` must take `(UInt32, String, String, UInt64)` and return `Result StepResult EngineError`"),
        ));
      }
      let CabiType::Result(ok_ty, err_ty) = res_ty else {
        return Err(PerceusCodegenError::new(
          def,
          format!("E_WASI_REALTIME: `{def}` must return `Result StepResult EngineError`"),
        ));
      };
      validate_perceus_realtime_step_result(def, ok_ty.as_ref())?;
      validate_perceus_realtime_engine_error(def, err_ty.as_ref())
    }
    "export-snapshot" => {
      if !param_types.is_empty() || !matches!(res_ty, CabiType::String) {
        return Err(PerceusCodegenError::new(
          def,
          format!("E_WASI_REALTIME: `{def}` must take `()` and return `String`"),
        ));
      }
      Ok(())
    }
    other => Err(PerceusCodegenError::new(
      def,
      format!(
        "E_WASI_REALTIME: `{def}` declares unsupported export `{other}`; `--world realtime` (`{MODULE}`) only exports {}",
        REQUIRED_EXPORTS.join(", ")
      ),
    )),
  }
}

pub(super) fn validate_component_export_symbols(export_adapters: &[CabiExportAdapter]) -> Result<(), PerceusCodegenError> {
  let mut claimed_symbols: HashMap<&str, &str> = HashMap::new();
  for adapter in export_adapters {
    if matches!(adapter.emitted_symbol.as_str(), "memory" | "cabi_realloc") {
      return Err(PerceusCodegenError::new(
        &adapter.owner,
        format!(
          "E_COMPONENT_IR_CONTRACT: `{}` exports reserved Component ABI symbol `{}`",
          adapter.owner, adapter.emitted_symbol
        ),
      ));
    }
    if let Some(prev_owner) = claimed_symbols.insert(adapter.emitted_symbol.as_str(), adapter.owner.as_str()) {
      return Err(PerceusCodegenError::new(
        &adapter.owner,
        format!(
          "E_COMPONENT_IR_CONTRACT: Component export symbol `{}` collides between `{prev_owner}` and `{}`",
          adapter.emitted_symbol, adapter.owner
        ),
      ));
    }
    if let Some(post_sym) = adapter.post_return_symbol.as_deref()
      && let Some(prev_owner) = claimed_symbols.insert(post_sym, adapter.owner.as_str())
    {
      return Err(PerceusCodegenError::new(
        &adapter.owner,
        format!(
          "E_COMPONENT_IR_CONTRACT: Component post-return symbol `{post_sym}` collides between `{prev_owner}` and `{}`",
          adapter.owner
        ),
      ));
    }
    if let Some(sc) = adapter.stream_consumer.as_ref()
      && let Some(prev_owner) = claimed_symbols.insert(sc.callback_symbol.as_str(), adapter.owner.as_str())
    {
      return Err(PerceusCodegenError::new(
        &adapter.owner,
        format!(
          "E_COMPONENT_IR_CONTRACT: Component callback symbol `{}` collides between `{prev_owner}` and `{}`",
          sc.callback_symbol, adapter.owner
        ),
      ));
    }
  }
  Ok(())
}

pub(super) fn validate_perceus_realtime_component(
  allow_custom_imports: bool,
  import_adapters: &HashMap<String, CabiImportAdapter>,
  export_adapters: &[CabiExportAdapter],
) -> Result<(), PerceusCodegenError> {
  use crate::realtime_server::{MODULE, REQUIRED_EXPORTS};

  if !allow_custom_imports && !import_adapters.is_empty() {
    let mut owners: Vec<&String> = import_adapters.keys().collect();
    owners.sort();
    let owner = owners[0];
    return Err(PerceusCodegenError::new(
      owner,
      format!(
        "E_WASI_REALTIME: `{owner}` declares custom WASM import, which is disallowed in `--world realtime` without `--emit-core`"
      ),
    ));
  }

  let mut found: HashMap<&str, &str> = HashMap::new();
  let mut claimed_symbols: HashMap<&str, &str> = HashMap::new();
  for adapter in export_adapters {
    if let Some(prev_owner) = claimed_symbols.insert(adapter.emitted_symbol.as_str(), adapter.owner.as_str()) {
      return Err(PerceusCodegenError::new(
        &adapter.owner,
        format!(
          "E_WASI_REALTIME: `--world realtime` (`{MODULE}`) export symbol `{}` collides between `{prev_owner}` and `{}`",
          adapter.emitted_symbol, adapter.owner
        ),
      ));
    }
    if let Some(post_sym) = adapter.post_return_symbol.as_deref()
      && let Some(prev_owner) = claimed_symbols.insert(post_sym, adapter.owner.as_str())
    {
      return Err(PerceusCodegenError::new(
        &adapter.owner,
        format!(
          "E_WASI_REALTIME: `--world realtime` (`{MODULE}`) export symbol `{post_sym}` collides between `{prev_owner}` and `{}`",
          adapter.owner
        ),
      ));
    }
    if !allow_custom_imports && !REQUIRED_EXPORTS.contains(&adapter.raw_symbol.as_str()) {
      return Err(PerceusCodegenError::new(
        &adapter.owner,
        format!(
          "E_WASI_REALTIME: `{}` declares unexpected export `{}`; `--world realtime` (`{MODULE}`) exports {}",
          adapter.owner,
          adapter.raw_symbol,
          REQUIRED_EXPORTS.join(", ")
        ),
      ));
    }
    if REQUIRED_EXPORTS.contains(&adapter.raw_symbol.as_str()) {
      if let Some(interface) = &adapter.interface {
        return Err(PerceusCodegenError::new(
          &adapter.owner,
          format!(
            "E_WASI_REALTIME: `{}` declares WIT interface `{interface}`, but `--world realtime` (`{MODULE}`) exports top-level world functions only",
            adapter.owner
          ),
        ));
      }
      validate_perceus_realtime_adapter_signature(adapter)?;
      if let Some(prev_owner) = found.insert(adapter.raw_symbol.as_str(), adapter.owner.as_str()) {
        return Err(PerceusCodegenError::new(
          &adapter.owner,
          format!(
            "E_WASI_REALTIME: duplicate `--world realtime` (`{MODULE}`) export `{}` declared by both `{prev_owner}` and `{}`",
            adapter.raw_symbol, adapter.owner
          ),
        ));
      }
    }
  }

  let missing: Vec<&str> = REQUIRED_EXPORTS
    .iter()
    .copied()
    .filter(|required| !found.contains_key(required))
    .collect();
  if !missing.is_empty() {
    return Err(PerceusCodegenError::new(
      "wasi_realtime",
      format!(
        "E_WASI_REALTIME: `--world realtime` (`{MODULE}`) requires `defwasm-export` definitions for {}; missing: {}",
        REQUIRED_EXPORTS.join(", "),
        missing.join(", ")
      ),
    ));
  }
  Ok(())
}

pub(super) fn validate_perceus_http_exports(
  emit_core: bool,
  import_adapters: &HashMap<String, CabiImportAdapter>,
  export_adapters: &[CabiExportAdapter],
) -> Result<(), PerceusCodegenError> {
  if emit_core || export_adapters.is_empty() {
    return Ok(());
  }
  let imported_ifaces: HashSet<&str> = import_adapters.values().map(|a| a.module.as_str()).collect();
  for adapter in export_adapters {
    crate::wit_world::validate_custom_wit_export(&adapter.owner, adapter)
      .map_err(|e| PerceusCodegenError::new(&adapter.owner, format!("E_COMPONENT_IR_CONTRACT: {e}")))?;
    if let Some(iface) = adapter.interface.as_deref()
      && imported_ifaces.contains(iface)
    {
      return Err(PerceusCodegenError::new(
        &adapter.owner,
        format!(
          "E_COMPONENT_IR_CONTRACT: `{}` exports WIT interface `{iface}`, which is also imported in the same component world",
          adapter.owner
        ),
      ));
    }
  }
  Ok(())
}

pub(super) fn validate_perceus_component_world(
  emit_core: bool,
  import_adapters: &HashMap<String, CabiImportAdapter>,
  export_adapters: &[CabiExportAdapter],
) -> Result<(), PerceusCodegenError> {
  if export_adapters.is_empty() {
    return Err(PerceusCodegenError::new(
      "wasi_component",
      "E_COMPONENT_IR_CONTRACT: `calcit wasi --world component` requires at least one `defwasm-export` definition",
    ));
  }
  validate_component_export_symbols(export_adapters)?;
  if emit_core {
    return Ok(());
  }

  let mut owners: Vec<&String> = import_adapters.keys().collect();
  owners.sort();
  let mut imported_ifaces: HashSet<&str> = HashSet::new();
  for owner in owners {
    let adapter = &import_adapters[owner];
    if adapter.is_async {
      return Err(PerceusCodegenError::new(
        owner,
        format!(
          "E_COMPONENT_IR_CONTRACT: async `defwasm-import` `{owner}` is not supported by automatic WIT world assembly in `--world component` (pass `--emit-core` to embed an external WIT world)"
        ),
      ));
    }
    if let Err(err) = crate::wit_world::parse_wit_interface_path(&adapter.module) {
      return Err(PerceusCodegenError::new(
        owner,
        format!(
          "E_WASM_CAPABILITY: `{owner}` declares non-WIT WASM import `{}` ({err}); `calcit wasi --world component` automatically assembles valid WIT interfaces `<namespace>:<package>/<interface>[@<semver>]` (pass `--emit-core` to emit a composable core module)",
          adapter.module
        ),
      ));
    }
    crate::wit_world::validate_custom_wit_import(owner, adapter)
      .map_err(|e| PerceusCodegenError::new(owner, format!("E_COMPONENT_IR_CONTRACT: {e}")))?;
    imported_ifaces.insert(adapter.module.as_str());
  }

  for adapter in export_adapters {
    crate::wit_world::validate_custom_wit_export(&adapter.owner, adapter)
      .map_err(|e| PerceusCodegenError::new(&adapter.owner, format!("E_COMPONENT_IR_CONTRACT: {e}")))?;
    if let Some(iface) = adapter.interface.as_deref()
      && imported_ifaces.contains(iface)
    {
      return Err(PerceusCodegenError::new(
        &adapter.owner,
        format!(
          "E_COMPONENT_IR_CONTRACT: `{}` exports WIT interface `{iface}`, which is also imported in the same component world",
          adapter.owner
        ),
      ));
    }
  }
  Ok(())
}

pub(super) fn validate_http_entry_signature(owner: &str, pf: &PerceusFn) -> Result<bool, PerceusCodegenError> {
  let is_streaming = if pf.rest_param.is_none()
    && pf.params.len() == 1
    && is_nominal_core_type(pf.params[0].ty.as_ref(), "calcit.core/HttpRequest")
  {
    false
  } else if pf.rest_param.is_none()
    && pf.params.len() == 2
    && is_nominal_core_type(pf.params[0].ty.as_ref(), "calcit.core/HttpRequest")
    && is_nominal_core_type(pf.params[1].ty.as_ref(), "calcit.core/ReadableByteStream")
  {
    true
  } else {
    return Err(PerceusCodegenError::new(
      owner,
      format!(
        "E_WASI_HTTP: `{owner}` parameter schema must be `HttpRequest` or `(HttpRequest, ReadableByteStream)` returning `Result HttpResponse String`"
      ),
    ));
  };
  let ret_clean = unwrap_schema_alias(pf.return_ty.as_ref()).unwrap_or_else(|| pf.return_ty.clone());
  let args = extract_applied_type_args(ret_clean.as_ref());
  let is_res = is_nominal_core_type(ret_clean.as_ref(), "calcit.core/Result")
    && args.len() == 2
    && is_nominal_core_type(args[0].as_ref(), "calcit.core/HttpResponse")
    && matches!(
      unwrap_schema_alias(args[1].as_ref()).as_deref().unwrap_or_else(|| args[1].as_ref()),
      CalcitTypeAnnotation::String
    );
  if !is_res {
    return Err(PerceusCodegenError::new(
      owner,
      format!("E_WASI_HTTP: `{owner}` return schema must be `Result HttpResponse String`"),
    ));
  }
  Ok(is_streaming)
}
