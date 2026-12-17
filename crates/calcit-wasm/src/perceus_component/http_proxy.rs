//! WASI HTTP `wasi:http/proxy@0.2.12` zero-leak incoming handler & streaming helpers.

use cirru_edn::EdnTag;
use wasm_encoder::{BlockType, Function, Ieee64, Instruction, ValType};

use crate::perceus_codegen::{
  CompileEnv, DESC_BUFFER, DESC_LIST_HEAP, DESC_STRING, FN_ALLOC, FN_FREE, FN_LIST_PREPARE_APPEND, FN_RC_DROP, FN_STR_FROM_RODATA,
  FREE_LIST_MAX_BYTES, LARGE_BLOCK_SIZE_TAG, mem_f64, mem_i32, mem_u8,
};

use super::cabi_types::struct_field_byte_offset;
use super::{
  ComponentModulePlan, HTTP_READ_CHUNK_BYTES, HTTP_RETPTR_BYTES, HTTP_STATIC_BAD_REQUEST_MSG, HTTP_STATIC_BODY_TOO_LARGE_MSG,
  HTTP_STATIC_CONTENT_TYPE_KEY, HTTP_STATIC_CONTENT_TYPE_TEXT_PLAIN, HTTP_STATIC_INTERNAL_ERROR_MSG, HTTP_WRITE_CHUNK_BYTES,
  MAX_HTTP_BODY_BYTES, RawFnBuilder,
};

// ---------------------------------------------------------------------------
// WASI HTTP `wasi:http/proxy@0.2.12` Zero-Leak Handler & Helpers
// ---------------------------------------------------------------------------

impl ComponentModulePlan {
  /// Write `len` bytes from `ptr` to WASI 0.2 `output-stream` in `<= 4096`-byte chunks.
  pub(super) fn build_http_write_all_fn(&self) -> Function {
    let io_s = self.wasi_version.interface("wasi:io/streams");
    let io_e = self.wasi_version.interface("wasi:io/error");
    let blocking_write = self.imp(&io_s, "[method]output-stream.blocking-write-and-flush");
    let error_drop = self.imp(&io_e, "[resource-drop]error");

    // params: 0 = stream, 1 = ptr, 2 = len, 3 = retptr
    let mut b = RawFnBuilder::new(4);
    let offset = b.i32();
    let remaining = b.i32();
    let chunk = b.i32();

    b.extend([
      Instruction::LocalGet(1),
      Instruction::LocalSet(offset),
      Instruction::LocalGet(2),
      Instruction::LocalSet(remaining),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(remaining),
      Instruction::I32Eqz,
      Instruction::BrIf(1),
      Instruction::LocalGet(remaining),
      Instruction::I32Const(HTTP_WRITE_CHUNK_BYTES),
      Instruction::I32GtU,
      Instruction::If(BlockType::Result(ValType::I32)),
      Instruction::I32Const(HTTP_WRITE_CHUNK_BYTES),
      Instruction::Else,
      Instruction::LocalGet(remaining),
      Instruction::End,
      Instruction::LocalSet(chunk),
      Instruction::LocalGet(0),
      Instruction::LocalGet(offset),
      Instruction::LocalGet(chunk),
      Instruction::LocalGet(3),
      Instruction::Call(blocking_write),
      Instruction::LocalGet(3),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(3),
      Instruction::I32Load8U(mem_u8(4)),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(3),
      Instruction::I32Load(mem_i32(8)),
      Instruction::Call(error_drop),
      Instruction::End,
      Instruction::I32Const(1),
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(offset),
      Instruction::LocalGet(chunk),
      Instruction::I32Add,
      Instruction::LocalSet(offset),
      Instruction::LocalGet(remaining),
      Instruction::LocalGet(chunk),
      Instruction::I32Sub,
      Instruction::LocalSet(remaining),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::I32Const(0),
    ]);
    b.finish()
  }

  fn emit_http_finish_cleanup(&self, b: &mut RawFnBuilder, retptr: u32) {
    let free = self.fn_cabi_free.expect("cabi_free");
    let error_case = b.i32();
    // Canonical memory layout of wasi:http/types@0.2.12 result<(), error-code>.
    // Both variants are aligned to 8 because error-code can carry an option<u64>.
    b.extend([
      Instruction::LocalGet(retptr),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::I32Const(1),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(retptr),
      Instruction::I32Load8U(mem_u8(8)),
      Instruction::LocalSet(error_case),
    ]);
    for (cases, option_offset, wrapped) in [
      // DNS rcode, trailer/header field names, transfer/content coding, or internal-error.
      ([1, 24, 27, 30, 31, 32, 38].as_slice(), 16, false),
      // TLS alert message follows option<u8>; request header size wraps the field payload.
      ([14].as_slice(), 20, false),
      ([22].as_slice(), 20, true),
    ] {
      b.extend([Instruction::I32Const(0)]);
      for &case in cases {
        b.extend([
          Instruction::LocalGet(error_case),
          Instruction::I32Const(case),
          Instruction::I32Eq,
          Instruction::I32Or,
        ]);
      }
      b.extend([Instruction::If(BlockType::Empty)]);
      if wrapped {
        b.extend([
          Instruction::LocalGet(retptr),
          Instruction::I32Load8U(mem_u8(16)),
          Instruction::If(BlockType::Empty),
        ]);
      }
      b.extend([
        Instruction::LocalGet(retptr),
        Instruction::I32Load8U(mem_u8(option_offset)),
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(retptr),
        Instruction::I32Load(mem_i32(option_offset + 4)),
        Instruction::LocalGet(retptr),
        Instruction::I32Load(mem_i32(option_offset + 8)),
        Instruction::Call(free),
        Instruction::End,
      ]);
      if wrapped {
        b.extend([Instruction::End]);
      }
      b.extend([Instruction::End]);
    }
    b.extend([Instruction::End]);
  }

  /// Send a plain-text HTTP status + message via `response-outparam`.
  pub(super) fn build_http_send_plain_fn(&self, env: &CompileEnv<'_>) -> Function {
    let ht_s = self.wasi_version.interface("wasi:http/types");
    let ht = ht_s.as_str();
    let fields_new = self.imp(ht, "[constructor]fields");
    let fields_drop = self.imp(ht, "[resource-drop]fields");
    let fields_append = self.imp(ht, "[method]fields.append");
    let resp_new = self.imp(ht, "[constructor]outgoing-response");
    let resp_drop = self.imp(ht, "[resource-drop]outgoing-response");
    let resp_set_status = self.imp(ht, "[method]outgoing-response.set-status-code");
    let resp_body = self.imp(ht, "[method]outgoing-response.body");
    let body_drop = self.imp(ht, "[resource-drop]outgoing-body");
    let body_write = self.imp(ht, "[method]outgoing-body.write");
    let body_finish = self.imp(ht, "[static]outgoing-body.finish");
    let outparam_set = self.imp(ht, "[static]response-outparam.set");
    let io_s = self.wasi_version.interface("wasi:io/streams");
    let stream_drop = self.imp(&io_s, "[resource-drop]output-stream");
    let write_all = self.fn_http_write_all.expect("http_write_all");

    let (ct_k_ptr, ct_k_len) = env.registry.lookup_string(HTTP_STATIC_CONTENT_TYPE_KEY);
    let (ct_v_ptr, ct_v_len) = env.registry.lookup_string(HTTP_STATIC_CONTENT_TYPE_TEXT_PLAIN);

    // params: 0 = response_out, 1 = status, 2 = msg_ptr, 3 = msg_len, 4 = retptr
    let mut b = RawFnBuilder::new(5);
    let fields = b.i32();
    let resp = b.i32();
    let body = b.i32();
    let stream = b.i32();
    let write_err = b.i32();

    b.extend([
      Instruction::Call(fields_new),
      Instruction::LocalTee(fields),
      Instruction::I32Const(ct_k_ptr),
      Instruction::I32Const(ct_k_len),
      Instruction::I32Const(ct_v_ptr),
      Instruction::I32Const(ct_v_len),
      Instruction::LocalGet(4),
      Instruction::Call(fields_append),
      Instruction::LocalGet(4),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(fields),
      Instruction::Call(fields_drop),
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(fields),
      Instruction::Call(resp_new),
      Instruction::LocalTee(resp),
      Instruction::LocalGet(1),
      Instruction::Call(resp_set_status),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(resp),
      Instruction::Call(resp_drop),
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(resp),
      Instruction::LocalGet(4),
      Instruction::Call(resp_body),
      Instruction::LocalGet(4),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(resp),
      Instruction::Call(resp_drop),
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(4),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalSet(body),
      Instruction::LocalGet(body),
      Instruction::LocalGet(4),
      Instruction::Call(body_write),
      Instruction::LocalGet(4),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(body),
      Instruction::Call(body_drop),
      Instruction::LocalGet(resp),
      Instruction::Call(resp_drop),
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(4),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalSet(stream),
      Instruction::LocalGet(0),
      Instruction::I32Const(0),
      Instruction::LocalGet(resp),
      Instruction::I32Const(0),
      Instruction::I64Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::Call(outparam_set),
      Instruction::LocalGet(stream),
      Instruction::LocalGet(2),
      Instruction::LocalGet(3),
      Instruction::LocalGet(4),
      Instruction::Call(write_all),
      Instruction::LocalSet(write_err),
      Instruction::LocalGet(stream),
      Instruction::Call(stream_drop),
      Instruction::LocalGet(write_err),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(body),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::LocalGet(4),
      Instruction::Call(body_finish),
    ]);
    self.emit_http_finish_cleanup(&mut b, 4);
    b.extend([
      Instruction::Else,
      Instruction::LocalGet(body),
      Instruction::Call(body_drop),
      Instruction::End,
    ]);
    b.finish()
  }

  /// Exported `"wasi:http/incoming-handler@0.2.12#handle" (req_handle: i32, resp_outparam: i32) -> ()`.
  ///
  /// Every host resource (`incoming-request`, `fields`, `incoming-body`, `input-stream`,
  /// `outgoing-response`, `outgoing-body`, `output-stream`, `io-error`), every CABI buffer,
  /// and both `HttpRequest` (consumed by `entry_fn`) and `Result<HttpResponse, String>`
  /// (`FN_RC_DROP`ped after zero-copy response streaming) are released before returning,
  /// guaranteeing `__perceus_live_allocs() == 0` across arbitrary request loops.
  pub(super) fn build_http_incoming_handler_fn(&self, env: &CompileEnv<'_>, entry_func_idx: u32) -> Function {
    let ht_s = self.wasi_version.interface("wasi:http/types");
    let io_s_s = self.wasi_version.interface("wasi:io/streams");
    let io_e_s = self.wasi_version.interface("wasi:io/error");
    let ht = ht_s.as_str();
    let io_s = io_s_s.as_str();
    let req_drop = self.imp(ht, "[resource-drop]incoming-request");
    let req_method = self.imp(ht, "[method]incoming-request.method");
    let req_path = self.imp(ht, "[method]incoming-request.path-with-query");
    let req_headers = self.imp(ht, "[method]incoming-request.headers");
    let req_consume = self.imp(ht, "[method]incoming-request.consume");
    let in_body_drop = self.imp(ht, "[resource-drop]incoming-body");
    let in_body_stream = self.imp(ht, "[method]incoming-body.stream");
    let fields_new = self.imp(ht, "[constructor]fields");
    let fields_drop = self.imp(ht, "[resource-drop]fields");
    let fields_entries = self.imp(ht, "[method]fields.entries");
    let fields_append = self.imp(ht, "[method]fields.append");
    let resp_new = self.imp(ht, "[constructor]outgoing-response");
    let resp_drop = self.imp(ht, "[resource-drop]outgoing-response");
    let resp_set_status = self.imp(ht, "[method]outgoing-response.set-status-code");
    let resp_body = self.imp(ht, "[method]outgoing-response.body");
    let out_body_drop = self.imp(ht, "[resource-drop]outgoing-body");
    let out_body_write = self.imp(ht, "[method]outgoing-body.write");
    let out_body_finish = self.imp(ht, "[static]outgoing-body.finish");
    let outparam_set = self.imp(ht, "[static]response-outparam.set");
    let in_stream_read = self.imp(io_s, "[method]input-stream.blocking-read");
    let in_stream_drop = self.imp(io_s, "[resource-drop]input-stream");
    let out_stream_drop = self.imp(io_s, "[resource-drop]output-stream");
    let error_drop = self.imp(&io_e_s, "[resource-drop]error");

    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");
    let utf8_idx = self.fn_utf8_valid.expect("utf8_valid");
    let str_copy_idx = self.fn_str_from_cabi.expect("str_from_cabi");
    let write_all_idx = self.fn_http_write_all.expect("http_write_all");
    let send_plain_idx = self.fn_http_send_plain.expect("http_send_plain");

    let (slash_ro_addr, slash_ro_len) = env.registry.lookup_string(b"/");
    let (bad_req_addr, bad_req_len) = env.registry.lookup_string(HTTP_STATIC_BAD_REQUEST_MSG);
    let (too_large_addr, too_large_len) = env.registry.lookup_string(HTTP_STATIC_BODY_TOO_LARGE_MSG);
    let (internal_addr, internal_len) = env.registry.lookup_string(HTTP_STATIC_INTERNAL_ERROR_MSG);

    let entry_borrowed_params: Vec<bool> = env
      .user_fns
      .values()
      .find(|info| info.func_idx == entry_func_idx)
      .map(|info| info.borrowed_heap_params.clone())
      .unwrap_or_default();

    let hdr_layout = self.http_header_layout.as_ref().expect("HttpHeader");
    let req_layout = self.http_request_layout.as_ref().expect("HttpRequest");
    let resp_layout = self.http_response_layout.as_ref().expect("HttpResponse");
    let method_layout = self.http_method_layout.as_ref().expect("HttpMethod");
    let body_layout = self.http_body_layout.as_ref().expect("HttpBody");
    let res_layout = self.res_http_response_layout.as_ref().expect("Result<HttpResponse, String>");

    let hdr_name_off = struct_field_byte_offset(hdr_layout, "name");
    let hdr_val_off = struct_field_byte_offset(hdr_layout, "value");
    let hdr_hdr_word = hdr_layout.kind_and_size;

    let req_method_off = struct_field_byte_offset(req_layout, "method");
    let req_path_off = struct_field_byte_offset(req_layout, "path");
    let req_headers_off = struct_field_byte_offset(req_layout, "headers");
    let req_body_off = struct_field_byte_offset(req_layout, "body");
    let req_hdr_word = req_layout.kind_and_size;

    let resp_status_off = struct_field_byte_offset(resp_layout, "status");
    let resp_headers_off = struct_field_byte_offset(resp_layout, "headers");
    let resp_body_off = struct_field_byte_offset(resp_layout, "body");

    let method_idx_of = |name: &str| -> i32 {
      method_layout
        .resolve_variant_index(&EdnTag::new(name), None)
        .expect("method variant") as i32
    };
    let wasi_method_to_perceus = [
      method_idx_of("get"),     // 0
      method_idx_of("head"),    // 1
      method_idx_of("post"),    // 2
      method_idx_of("put"),     // 3
      method_idx_of("delete"),  // 4
      method_idx_of("connect"), // 5
      method_idx_of("options"), // 6
      method_idx_of("trace"),   // 7
      method_idx_of("patch"),   // 8
    ];
    let method_other_idx = method_idx_of("other");
    let method_other_off = 16u64;
    let method_hdr_word = method_layout.kind_and_size;

    let body_empty_idx = body_layout.resolve_variant_index(&EdnTag::new("empty"), None).expect("empty") as i32;
    let body_text_idx = body_layout.resolve_variant_index(&EdnTag::new("text"), None).expect("text") as i32;
    let body_bytes_idx = body_layout.resolve_variant_index(&EdnTag::new("bytes"), None).expect("bytes") as i32;
    let body_text_off = 16u64;
    let body_bytes_off = 16u64;
    let body_hdr_word = body_layout.kind_and_size;

    let _res_ok_idx = res_layout.resolve_variant_index(&EdnTag::new("ok"), None).unwrap_or(0) as i32;
    let res_err_idx = res_layout.resolve_variant_index(&EdnTag::new("err"), None).unwrap_or(1) as i32;
    let res_ok_off = 16u64;
    let res_err_off = 16u64;

    // params: 0 = req_handle, 1 = resp_outparam
    let mut b = RawFnBuilder::new(2);
    let retptr = b.i32();
    let wasi_disc = b.i32();
    let is_head_req = b.i32();
    let suppress_body = b.i32();
    let m_ptr = b.i32();
    let m_len = b.i32();
    let m_str = b.i32();
    let method_enum = b.i32();
    let path_str = b.i32();
    let hdrs_handle = b.i32();
    let entries_ptr = b.i32();
    let entries_len = b.i32();
    let hdrs_list = b.i32();
    let idx = b.i32();
    let entry = b.i32();
    let n_ptr = b.i32();
    let n_len = b.i32();
    let v_ptr = b.i32();
    let v_len = b.i32();
    let hdr_bad = b.i32();
    let hdr_obj = b.i32();
    let n_str = b.i32();
    let v_str = b.i32();
    let in_body = b.i32();
    let in_stream = b.i32();
    let body_buf = b.i32();
    let body_cap = b.i32();
    let body_len = b.i32();
    let new_cap = b.i32();
    let chunk_ptr = b.i32();
    let chunk_len = b.i32();
    let read_err = b.i32();
    let body_too_large = b.i32();
    let body_enum = b.i32();
    let body_payload = b.i32();
    let req_obj = b.i32();
    let res_obj = b.i32();
    let resp_obj = b.i32();
    let status_f64 = b.f64();
    let status_i32 = b.i32();
    let out_fields = b.i32();
    let out_hdrs_list = b.i32();
    let out_hdrs_count = b.i32();
    let out_body_enum = b.i32();
    let out_body_ptr = b.i32();
    let out_body_len = b.i32();
    let expected_cl = b.i64();
    let parsed_cl = b.i64();
    let is_cl_name = b.i32();
    let out_resp = b.i32();
    let out_body = b.i32();
    let out_stream = b.i32();
    let write_err = b.i32();

    // Allocate 64-byte `retptr`.
    if let Some(init_idx) = env.init_globals_func_idx {
      b.emit(Instruction::Call(init_idx));
    }
    b.extend([
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(8),
      Instruction::I32Const(HTTP_RETPTR_BYTES),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(retptr),
    ]);

    // 1. Lift HTTP method.
    b.extend([
      Instruction::LocalGet(0),
      Instruction::LocalGet(retptr),
      Instruction::Call(req_method),
      Instruction::LocalGet(retptr),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::LocalTee(wasi_disc),
      Instruction::I32Const(1),
      Instruction::I32Eq,
      Instruction::LocalSet(is_head_req),
      Instruction::I32Const(method_layout.total_bytes),
      Instruction::Call(env.import_offset + FN_ALLOC),
      Instruction::LocalTee(method_enum),
      Instruction::I32Const(1),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(method_enum),
      Instruction::I32Const(method_hdr_word),
      Instruction::I32Store(mem_i32(4)),
    ]);

    b.extend([
      Instruction::LocalGet(wasi_disc),
      Instruction::I32Const(9),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(retptr),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalSet(m_ptr),
      Instruction::LocalGet(retptr),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalSet(m_len),
      Instruction::LocalGet(m_ptr),
      Instruction::LocalGet(m_len),
      Instruction::Call(utf8_idx),
      Instruction::I32Eqz,
      Instruction::LocalGet(m_len),
      Instruction::I32Eqz,
      Instruction::I32Or,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(m_ptr),
      Instruction::LocalGet(m_len),
      Instruction::Call(free_idx),
      Instruction::LocalGet(method_enum),
      Instruction::Call(env.import_offset + FN_FREE),
      Instruction::LocalGet(0),
      Instruction::Call(req_drop),
      Instruction::LocalGet(1),
      Instruction::I32Const(400),
      Instruction::I32Const(bad_req_addr),
      Instruction::I32Const(bad_req_len),
      Instruction::LocalGet(retptr),
      Instruction::Call(send_plain_idx),
      Instruction::LocalGet(retptr),
      Instruction::I32Const(HTTP_RETPTR_BYTES),
      Instruction::Call(free_idx),
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(m_ptr),
      Instruction::LocalGet(m_len),
      Instruction::Call(str_copy_idx),
      Instruction::LocalSet(m_str),
      Instruction::LocalGet(m_ptr),
      Instruction::LocalGet(m_len),
      Instruction::Call(free_idx),
      Instruction::LocalGet(method_enum),
      Instruction::I32Const(method_other_idx),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(method_enum),
      Instruction::LocalGet(m_str),
      Instruction::I32Store(mem_i32(method_other_off)),
      Instruction::Else,
    ]);
    for (wd, &pd) in wasi_method_to_perceus.iter().enumerate() {
      b.extend([
        Instruction::LocalGet(wasi_disc),
        Instruction::I32Const(wd as i32),
        Instruction::I32Eq,
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(method_enum),
        Instruction::I32Const(pd),
        Instruction::I32Store(mem_i32(8)),
        Instruction::End,
      ]);
    }
    b.emit(Instruction::End);

    // 2. Lift path-with-query.
    b.extend([
      Instruction::LocalGet(0),
      Instruction::LocalGet(retptr),
      Instruction::Call(req_path),
      Instruction::LocalGet(retptr),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(retptr),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalSet(m_ptr),
      Instruction::LocalGet(retptr),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalSet(m_len),
      Instruction::LocalGet(m_ptr),
      Instruction::LocalGet(m_len),
      Instruction::Call(utf8_idx),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(m_ptr),
      Instruction::LocalGet(m_len),
      Instruction::Call(free_idx),
      Instruction::LocalGet(method_enum),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(0),
      Instruction::Call(req_drop),
      Instruction::LocalGet(1),
      Instruction::I32Const(400),
      Instruction::I32Const(bad_req_addr),
      Instruction::I32Const(bad_req_len),
      Instruction::LocalGet(retptr),
      Instruction::Call(send_plain_idx),
      Instruction::LocalGet(retptr),
      Instruction::I32Const(HTTP_RETPTR_BYTES),
      Instruction::Call(free_idx),
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(m_ptr),
      Instruction::LocalGet(m_len),
      Instruction::Call(str_copy_idx),
      Instruction::LocalSet(path_str),
      Instruction::LocalGet(m_ptr),
      Instruction::LocalGet(m_len),
      Instruction::Call(free_idx),
      Instruction::Else,
      Instruction::I32Const(slash_ro_addr),
      Instruction::I32Const(slash_ro_len),
      Instruction::Call(env.import_offset + FN_STR_FROM_RODATA),
      Instruction::LocalSet(path_str),
      Instruction::End,
    ]);

    // 3. Lift request headers -> List<HttpHeader>, freeing every CABI name/val + entries buffer and dropping `fields`.
    b.extend([
      Instruction::LocalGet(0),
      Instruction::Call(req_headers),
      Instruction::LocalTee(hdrs_handle),
      Instruction::LocalGet(retptr),
      Instruction::Call(fields_entries),
      Instruction::LocalGet(hdrs_handle),
      Instruction::Call(fields_drop),
      Instruction::LocalGet(retptr),
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalSet(entries_ptr),
      Instruction::LocalGet(retptr),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalSet(entries_len),
      Instruction::I32Const(16),
      Instruction::Call(env.import_offset + FN_ALLOC),
      Instruction::LocalTee(hdrs_list),
      Instruction::I32Const(1),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(hdrs_list),
      Instruction::I32Const((16 << 16) | DESC_LIST_HEAP),
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(hdrs_list),
      Instruction::I32Const(0),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(hdrs_list),
      Instruction::I32Const(0),
      Instruction::I32Store(mem_i32(12)),
      Instruction::I32Const(0),
      Instruction::LocalSet(hdr_bad),
      Instruction::I32Const(0),
      Instruction::LocalSet(idx),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(idx),
      Instruction::LocalGet(entries_len),
      Instruction::I32GeU,
      Instruction::BrIf(1),
      Instruction::LocalGet(entries_ptr),
      Instruction::LocalGet(idx),
      Instruction::I32Const(16),
      Instruction::I32Mul,
      Instruction::I32Add,
      Instruction::LocalSet(entry),
      Instruction::LocalGet(entry),
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalSet(n_ptr),
      Instruction::LocalGet(entry),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalSet(n_len),
      Instruction::LocalGet(entry),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalSet(v_ptr),
      Instruction::LocalGet(entry),
      Instruction::I32Load(mem_i32(12)),
      Instruction::LocalSet(v_len),
      Instruction::LocalGet(hdr_bad),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(n_ptr),
      Instruction::LocalGet(n_len),
      Instruction::Call(utf8_idx),
      Instruction::LocalGet(v_ptr),
      Instruction::LocalGet(v_len),
      Instruction::Call(utf8_idx),
      Instruction::I32And,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(n_ptr),
      Instruction::LocalGet(n_len),
      Instruction::Call(str_copy_idx),
      Instruction::LocalSet(n_str),
      Instruction::LocalGet(v_ptr),
      Instruction::LocalGet(v_len),
      Instruction::Call(str_copy_idx),
      Instruction::LocalSet(v_str),
      Instruction::I32Const(hdr_layout.total_bytes),
      Instruction::Call(env.import_offset + FN_ALLOC),
      Instruction::LocalTee(hdr_obj),
      Instruction::I32Const(1),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(hdr_obj),
      Instruction::I32Const(hdr_hdr_word),
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(hdr_obj),
      Instruction::LocalGet(n_str),
      Instruction::I32Store(mem_i32(hdr_name_off)),
      Instruction::LocalGet(hdr_obj),
      Instruction::LocalGet(v_str),
      Instruction::I32Store(mem_i32(hdr_val_off)),
      Instruction::LocalGet(hdrs_list),
      Instruction::I32Const(DESC_LIST_HEAP),
      Instruction::Call(env.import_offset + FN_LIST_PREPARE_APPEND),
      Instruction::LocalTee(hdrs_list),
      Instruction::LocalGet(hdrs_list),
      Instruction::I32Load(mem_i32(8)),
      Instruction::I32Const(1),
      Instruction::I32Sub,
      Instruction::I32Const(3),
      Instruction::I32Shl,
      Instruction::I32Add,
      Instruction::LocalGet(hdr_obj),
      Instruction::I32Store(mem_i32(16)),
      Instruction::Else,
      Instruction::I32Const(1),
      Instruction::LocalSet(hdr_bad),
      Instruction::End,
      Instruction::End,
    ]);
    if !self.is_http_streaming {
      emit_check_is_content_length(&mut b, n_ptr, n_len, is_cl_name);
      b.extend([Instruction::LocalGet(is_cl_name), Instruction::If(BlockType::Empty)]);
      emit_parse_content_length(&mut b, v_ptr, v_len, parsed_cl);
      b.extend([
        Instruction::LocalGet(parsed_cl),
        Instruction::I64Const(i64::from(MAX_HTTP_BODY_BYTES)),
        Instruction::I64GtS,
        Instruction::If(BlockType::Empty),
        Instruction::I32Const(1),
        Instruction::LocalSet(body_too_large),
        Instruction::End,
        Instruction::End,
      ]);
    }
    b.extend([
      Instruction::LocalGet(n_ptr),
      Instruction::LocalGet(n_len),
      Instruction::Call(free_idx),
      Instruction::LocalGet(v_ptr),
      Instruction::LocalGet(v_len),
      Instruction::Call(free_idx),
      Instruction::LocalGet(idx),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalSet(idx),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(entries_ptr),
      Instruction::I32Const(0),
      Instruction::I32Ne,
      Instruction::LocalGet(entries_len),
      Instruction::I32Const(0),
      Instruction::I32GtU,
      Instruction::I32And,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(entries_ptr),
      Instruction::LocalGet(entries_len),
      Instruction::I32Const(16),
      Instruction::I32Mul,
      Instruction::Call(free_idx),
      Instruction::End,
      Instruction::LocalGet(hdr_bad),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(hdrs_list),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(path_str),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(method_enum),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(0),
      Instruction::Call(req_drop),
      Instruction::LocalGet(1),
      Instruction::I32Const(400),
      Instruction::I32Const(bad_req_addr),
      Instruction::I32Const(bad_req_len),
      Instruction::LocalGet(retptr),
      Instruction::Call(send_plain_idx),
      Instruction::LocalGet(retptr),
      Instruction::I32Const(HTTP_RETPTR_BYTES),
      Instruction::Call(free_idx),
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(body_too_large),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(hdrs_list),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(path_str),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(method_enum),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(0),
      Instruction::Call(req_drop),
      Instruction::LocalGet(1),
      Instruction::I32Const(413),
      Instruction::I32Const(too_large_addr),
      Instruction::I32Const(too_large_len),
      Instruction::LocalGet(retptr),
      Instruction::Call(send_plain_idx),
      Instruction::LocalGet(retptr),
      Instruction::I32Const(HTTP_RETPTR_BYTES),
      Instruction::Call(free_idx),
      Instruction::Return,
      Instruction::End,
    ]);

    // 4. Consume incoming-request body stream (up to 4 MiB) and drop `incoming-request`, `input-stream`, `incoming-body`.
    b.extend([
      Instruction::LocalGet(0),
      Instruction::LocalGet(retptr),
      Instruction::Call(req_consume),
      Instruction::LocalGet(0),
      Instruction::Call(req_drop),
      Instruction::LocalGet(retptr),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(hdrs_list),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(path_str),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(method_enum),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(1),
      Instruction::I32Const(400),
      Instruction::I32Const(bad_req_addr),
      Instruction::I32Const(bad_req_len),
      Instruction::LocalGet(retptr),
      Instruction::Call(send_plain_idx),
      Instruction::LocalGet(retptr),
      Instruction::I32Const(HTTP_RETPTR_BYTES),
      Instruction::Call(free_idx),
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(retptr),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalTee(in_body),
      Instruction::LocalGet(retptr),
      Instruction::Call(in_body_stream),
      Instruction::LocalGet(retptr),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(in_body),
      Instruction::Call(in_body_drop),
      Instruction::LocalGet(hdrs_list),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(path_str),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(method_enum),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(1),
      Instruction::I32Const(400),
      Instruction::I32Const(bad_req_addr),
      Instruction::I32Const(bad_req_len),
      Instruction::LocalGet(retptr),
      Instruction::Call(send_plain_idx),
      Instruction::LocalGet(retptr),
      Instruction::I32Const(HTTP_RETPTR_BYTES),
      Instruction::Call(free_idx),
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(retptr),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalSet(in_stream),
    ]);

    if let Some(sg) = self.http_stream_globals {
      let rbs_layout = self.readable_byte_stream_layout.as_ref().expect("ReadableByteStream layout");
      let stream_obj = b.i32();
      b.extend([
        // Build `HttpBody :empty` (`rc = 1`) without buffering the incoming body stream.
        Instruction::I32Const(body_layout.total_bytes),
        Instruction::Call(env.import_offset + FN_ALLOC),
        Instruction::LocalTee(body_enum),
        Instruction::I32Const(1),
        Instruction::I32Store(mem_i32(0)),
        Instruction::LocalGet(body_enum),
        Instruction::I32Const(body_hdr_word),
        Instruction::I32Store(mem_i32(4)),
        Instruction::LocalGet(body_enum),
        Instruction::I32Const(body_empty_idx),
        Instruction::I32Store(mem_i32(8)),
        // Allocate `ReadableByteStream` (`rc = 1`) and bind active request stream globals.
        Instruction::I32Const(rbs_layout.total_bytes),
        Instruction::Call(env.import_offset + FN_ALLOC),
        Instruction::LocalTee(stream_obj),
        Instruction::I32Const(1),
        Instruction::I32Store(mem_i32(0)),
        Instruction::LocalGet(stream_obj),
        Instruction::I32Const(rbs_layout.kind_and_size),
        Instruction::I32Store(mem_i32(4)),
        Instruction::LocalGet(stream_obj),
        Instruction::GlobalSet(sg.stream_obj),
        Instruction::LocalGet(in_stream),
        Instruction::GlobalSet(sg.in_stream),
        Instruction::LocalGet(in_body),
        Instruction::GlobalSet(sg.in_body),
        Instruction::I32Const(1),
        Instruction::GlobalSet(sg.active),
        // Construct Perceus `HttpRequest` (`rc = 1`) and invoke 2-arg streaming `entry_func_idx(req_obj, stream_obj)`.
        Instruction::I32Const(req_layout.total_bytes),
        Instruction::Call(env.import_offset + FN_ALLOC),
        Instruction::LocalTee(req_obj),
        Instruction::I32Const(1),
        Instruction::I32Store(mem_i32(0)),
        Instruction::LocalGet(req_obj),
        Instruction::I32Const(req_hdr_word),
        Instruction::I32Store(mem_i32(4)),
        Instruction::LocalGet(req_obj),
        Instruction::LocalGet(method_enum),
        Instruction::I32Store(mem_i32(req_method_off)),
        Instruction::LocalGet(req_obj),
        Instruction::LocalGet(path_str),
        Instruction::I32Store(mem_i32(req_path_off)),
        Instruction::LocalGet(req_obj),
        Instruction::LocalGet(hdrs_list),
        Instruction::I32Store(mem_i32(req_headers_off)),
        Instruction::LocalGet(req_obj),
        Instruction::LocalGet(body_enum),
        Instruction::I32Store(mem_i32(req_body_off)),
        Instruction::LocalGet(req_obj),
        Instruction::LocalGet(stream_obj),
        Instruction::Call(entry_func_idx),
        Instruction::LocalSet(res_obj),
      ]);
      if entry_borrowed_params.first().copied().unwrap_or(false) {
        b.extend([Instruction::LocalGet(req_obj), Instruction::Call(env.import_offset + FN_RC_DROP)]);
      }
      if entry_borrowed_params.get(1).copied().unwrap_or(false) {
        b.extend([Instruction::LocalGet(stream_obj), Instruction::Call(env.import_offset + FN_RC_DROP)]);
      }
      b.extend([
        // Clear active token and ensure child `input-stream` drops before parent `incoming-body` if unconsumed.
        Instruction::I32Const(0),
        Instruction::GlobalSet(sg.stream_obj),
        Instruction::GlobalGet(sg.active),
        Instruction::If(BlockType::Empty),
        Instruction::I32Const(0),
        Instruction::GlobalSet(sg.active),
        Instruction::GlobalGet(sg.in_stream),
        Instruction::Call(in_stream_drop),
        Instruction::GlobalGet(sg.in_body),
        Instruction::Call(in_body_drop),
        Instruction::End,
      ]);
    } else {
      b.extend([
        Instruction::I32Const(0),
        Instruction::LocalSet(body_buf),
        Instruction::I32Const(0),
        Instruction::LocalSet(body_cap),
        Instruction::I32Const(0),
        Instruction::LocalSet(body_len),
        Instruction::I32Const(0),
        Instruction::LocalSet(read_err),
        Instruction::I32Const(0),
        Instruction::LocalSet(body_too_large),
        Instruction::Block(BlockType::Empty),
        Instruction::Loop(BlockType::Empty),
        Instruction::LocalGet(in_stream),
        Instruction::I64Const(HTTP_READ_CHUNK_BYTES),
        Instruction::LocalGet(retptr),
        Instruction::Call(in_stream_read),
        Instruction::LocalGet(retptr),
        Instruction::I32Load8U(mem_u8(0)),
        Instruction::If(BlockType::Empty),
        // Stream error variant: 0 = last-operation-failed(error), 1 = closed (EOF).
        Instruction::LocalGet(retptr),
        Instruction::I32Load8U(mem_u8(4)),
        Instruction::I32Eqz,
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(retptr),
        Instruction::I32Load(mem_i32(8)),
        Instruction::Call(error_drop),
        Instruction::I32Const(1),
        Instruction::LocalSet(read_err),
        Instruction::End,
        Instruction::Br(2),
        Instruction::End,
        Instruction::LocalGet(retptr),
        Instruction::I32Load(mem_i32(4)),
        Instruction::LocalSet(chunk_ptr),
        Instruction::LocalGet(retptr),
        Instruction::I32Load(mem_i32(8)),
        Instruction::LocalTee(chunk_len),
        Instruction::I32Eqz,
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(chunk_ptr),
        Instruction::LocalGet(chunk_len),
        Instruction::Call(free_idx),
        Instruction::Br(2),
        Instruction::End,
        Instruction::LocalGet(body_len),
        Instruction::LocalGet(chunk_len),
        Instruction::I32Add,
        Instruction::I32Const(MAX_HTTP_BODY_BYTES),
        Instruction::I32GtU,
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(chunk_ptr),
        Instruction::LocalGet(chunk_len),
        Instruction::Call(free_idx),
        Instruction::I32Const(1),
        Instruction::LocalSet(body_too_large),
        Instruction::Br(2),
        Instruction::End,
        // Grow `body_buf` (a Perceus String/Buffer cell with 12-byte header) if needed.
        // Capping growth at MAX_HTTP_BODY_BYTES and adopting `body_buf` directly as the
        // HttpBody payload avoids a second 4 MiB copy under Wasmtime's 8 MiB memory cap.
        Instruction::LocalGet(body_len),
        Instruction::LocalGet(chunk_len),
        Instruction::I32Add,
        Instruction::LocalGet(body_cap),
        Instruction::I32GtU,
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(body_cap),
        Instruction::I32Const(4096),
        Instruction::I32LtU,
        Instruction::If(BlockType::Result(ValType::I32)),
        Instruction::I32Const(4096),
        Instruction::Else,
        Instruction::LocalGet(body_cap),
        Instruction::I32Const(2),
        Instruction::I32Shl,
        Instruction::End,
        Instruction::LocalSet(new_cap),
        Instruction::LocalGet(new_cap),
        Instruction::LocalGet(body_len),
        Instruction::LocalGet(chunk_len),
        Instruction::I32Add,
        Instruction::I32LtU,
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(body_len),
        Instruction::LocalGet(chunk_len),
        Instruction::I32Add,
        Instruction::LocalSet(new_cap),
        Instruction::End,
        Instruction::LocalGet(new_cap),
        Instruction::I32Const(MAX_HTTP_BODY_BYTES),
        Instruction::I32GtU,
        Instruction::If(BlockType::Empty),
        Instruction::I32Const(MAX_HTTP_BODY_BYTES),
        Instruction::LocalSet(new_cap),
        Instruction::End,
        // alloc_bytes (reusing `body_enum`) = ((12 + new_cap) + 7) & !7
        Instruction::LocalGet(new_cap),
        Instruction::I32Const(19),
        Instruction::I32Add,
        Instruction::I32Const(-8),
        Instruction::I32And,
        Instruction::LocalTee(body_enum),
        Instruction::Call(env.import_offset + FN_ALLOC),
        Instruction::LocalTee(body_payload),
        Instruction::I32Const(1),
        Instruction::I32Store(mem_i32(0)),
        Instruction::LocalGet(body_payload),
        Instruction::LocalGet(body_enum),
        Instruction::I32Const(LARGE_BLOCK_SIZE_TAG),
        Instruction::LocalGet(body_enum),
        Instruction::I32Const(FREE_LIST_MAX_BYTES),
        Instruction::I32LtU,
        Instruction::Select,
        Instruction::I32Const(16),
        Instruction::I32Shl,
        Instruction::I32Const(DESC_BUFFER),
        Instruction::I32Or,
        Instruction::I32Store(mem_i32(4)),
        Instruction::LocalGet(body_buf),
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(body_payload),
        Instruction::I32Const(12),
        Instruction::I32Add,
        Instruction::LocalGet(body_buf),
        Instruction::I32Const(12),
        Instruction::I32Add,
        Instruction::LocalGet(body_len),
        Instruction::MemoryCopy { src_mem: 0, dst_mem: 0 },
        Instruction::LocalGet(body_buf),
        Instruction::Call(env.import_offset + FN_FREE),
        Instruction::End,
        Instruction::LocalGet(body_payload),
        Instruction::LocalSet(body_buf),
        Instruction::LocalGet(new_cap),
        Instruction::LocalSet(body_cap),
        Instruction::End,
        Instruction::LocalGet(body_buf),
        Instruction::I32Const(12),
        Instruction::I32Add,
        Instruction::LocalGet(body_len),
        Instruction::I32Add,
        Instruction::LocalGet(chunk_ptr),
        Instruction::LocalGet(chunk_len),
        Instruction::MemoryCopy { src_mem: 0, dst_mem: 0 },
        Instruction::LocalGet(body_len),
        Instruction::LocalGet(chunk_len),
        Instruction::I32Add,
        Instruction::LocalSet(body_len),
        Instruction::LocalGet(chunk_ptr),
        Instruction::LocalGet(chunk_len),
        Instruction::Call(free_idx),
        Instruction::Br(0),
        Instruction::End,
        Instruction::End,
        Instruction::LocalGet(in_stream),
        Instruction::Call(in_stream_drop),
        Instruction::LocalGet(in_body),
        Instruction::Call(in_body_drop),
      ]);

      // Handle body read error or >4 MiB limit cleanly with zero leaks.
      b.extend([
        Instruction::LocalGet(read_err),
        Instruction::LocalGet(body_too_large),
        Instruction::I32Or,
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(body_buf),
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(body_buf),
        Instruction::Call(env.import_offset + FN_FREE),
        Instruction::End,
        Instruction::LocalGet(hdrs_list),
        Instruction::Call(env.import_offset + FN_RC_DROP),
        Instruction::LocalGet(path_str),
        Instruction::Call(env.import_offset + FN_RC_DROP),
        Instruction::LocalGet(method_enum),
        Instruction::Call(env.import_offset + FN_RC_DROP),
        Instruction::LocalGet(body_too_large),
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(1),
        Instruction::I32Const(413),
        Instruction::I32Const(too_large_addr),
        Instruction::I32Const(too_large_len),
        Instruction::LocalGet(retptr),
        Instruction::Call(send_plain_idx),
        Instruction::Else,
        Instruction::LocalGet(1),
        Instruction::I32Const(400),
        Instruction::I32Const(bad_req_addr),
        Instruction::I32Const(bad_req_len),
        Instruction::LocalGet(retptr),
        Instruction::Call(send_plain_idx),
        Instruction::End,
        Instruction::LocalGet(retptr),
        Instruction::I32Const(HTTP_RETPTR_BYTES),
        Instruction::Call(free_idx),
        Instruction::Return,
        Instruction::End,
      ]);

      // Build HttpBody (:empty / :text String / :bytes Buffer) adopting `body_buf` zero-copy.
      b.extend([
        Instruction::I32Const(body_layout.total_bytes),
        Instruction::Call(env.import_offset + FN_ALLOC),
        Instruction::LocalTee(body_enum),
        Instruction::I32Const(1),
        Instruction::I32Store(mem_i32(0)),
        Instruction::LocalGet(body_enum),
        Instruction::I32Const(body_hdr_word),
        Instruction::I32Store(mem_i32(4)),
        Instruction::LocalGet(body_len),
        Instruction::I32Eqz,
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(body_buf),
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(body_buf),
        Instruction::Call(env.import_offset + FN_FREE),
        Instruction::End,
        Instruction::LocalGet(body_enum),
        Instruction::I32Const(body_empty_idx),
        Instruction::I32Store(mem_i32(8)),
        Instruction::Else,
        Instruction::LocalGet(body_buf),
        Instruction::LocalGet(body_len),
        Instruction::I32Store(mem_i32(8)),
        Instruction::LocalGet(body_buf),
        Instruction::I32Const(12),
        Instruction::I32Add,
        Instruction::LocalGet(body_len),
        Instruction::Call(utf8_idx),
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(body_buf),
        Instruction::LocalGet(body_buf),
        Instruction::I32Load(mem_i32(4)),
        Instruction::I32Const(!0xFFFF),
        Instruction::I32And,
        Instruction::I32Const(DESC_STRING),
        Instruction::I32Or,
        Instruction::I32Store(mem_i32(4)),
        Instruction::LocalGet(body_enum),
        Instruction::I32Const(body_text_idx),
        Instruction::I32Store(mem_i32(8)),
        Instruction::LocalGet(body_enum),
        Instruction::LocalGet(body_buf),
        Instruction::I32Store(mem_i32(body_text_off)),
        Instruction::Else,
        Instruction::LocalGet(body_enum),
        Instruction::I32Const(body_bytes_idx),
        Instruction::I32Store(mem_i32(8)),
        Instruction::LocalGet(body_enum),
        Instruction::LocalGet(body_buf),
        Instruction::I32Store(mem_i32(body_bytes_off)),
        Instruction::End,
        Instruction::End,
      ]);

      // 5. Construct Perceus `HttpRequest` (`rc = 1`) and invoke `entry_func_idx` (consumes `req_obj`!).
      b.extend([
        Instruction::I32Const(req_layout.total_bytes),
        Instruction::Call(env.import_offset + FN_ALLOC),
        Instruction::LocalTee(req_obj),
        Instruction::I32Const(1),
        Instruction::I32Store(mem_i32(0)),
        Instruction::LocalGet(req_obj),
        Instruction::I32Const(req_hdr_word),
        Instruction::I32Store(mem_i32(4)),
        Instruction::LocalGet(req_obj),
        Instruction::LocalGet(method_enum),
        Instruction::I32Store(mem_i32(req_method_off)),
        Instruction::LocalGet(req_obj),
        Instruction::LocalGet(path_str),
        Instruction::I32Store(mem_i32(req_path_off)),
        Instruction::LocalGet(req_obj),
        Instruction::LocalGet(hdrs_list),
        Instruction::I32Store(mem_i32(req_headers_off)),
        Instruction::LocalGet(req_obj),
        Instruction::LocalGet(body_enum),
        Instruction::I32Store(mem_i32(req_body_off)),
        Instruction::LocalGet(req_obj),
        Instruction::Call(entry_func_idx),
        Instruction::LocalSet(res_obj),
      ]);
      if entry_borrowed_params.first().copied().unwrap_or(false) {
        b.extend([Instruction::LocalGet(req_obj), Instruction::Call(env.import_offset + FN_RC_DROP)]);
      }
    }

    // 6. Inspect `Result<HttpResponse, String>`.
    b.extend([
      Instruction::LocalGet(res_obj),
      Instruction::I32Load(mem_i32(8)),
      Instruction::I32Const(res_err_idx),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(res_obj),
      Instruction::I32Load(mem_i32(res_err_off)),
      Instruction::LocalSet(m_str),
      Instruction::LocalGet(1),
      Instruction::I32Const(500),
      Instruction::LocalGet(m_str),
      Instruction::I32Const(12),
      Instruction::I32Add,
      Instruction::LocalGet(m_str),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalGet(retptr),
      Instruction::Call(send_plain_idx),
      Instruction::LocalGet(res_obj),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(retptr),
      Instruction::I32Const(HTTP_RETPTR_BYTES),
      Instruction::Call(free_idx),
      Instruction::Return,
      Instruction::End,
    ]);

    // `:ok(resp_obj)`: validate status in 200..=599 (finite integer).
    b.extend([
      Instruction::LocalGet(res_obj),
      Instruction::I32Load(mem_i32(res_ok_off)),
      Instruction::LocalTee(resp_obj),
      Instruction::F64Load(mem_f64(resp_status_off)),
      Instruction::LocalTee(status_f64),
      Instruction::LocalGet(status_f64),
      Instruction::F64Floor,
      Instruction::F64Ne,
      Instruction::LocalGet(status_f64),
      Instruction::F64Const(Ieee64::from(200.0)),
      Instruction::F64Lt,
      Instruction::I32Or,
      Instruction::LocalGet(status_f64),
      Instruction::F64Const(Ieee64::from(599.0)),
      Instruction::F64Gt,
      Instruction::I32Or,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(1),
      Instruction::I32Const(500),
      Instruction::I32Const(internal_addr),
      Instruction::I32Const(internal_len),
      Instruction::LocalGet(retptr),
      Instruction::Call(send_plain_idx),
      Instruction::LocalGet(res_obj),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(retptr),
      Instruction::I32Const(HTTP_RETPTR_BYTES),
      Instruction::Call(free_idx),
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(status_f64),
      Instruction::I32TruncF64U,
      Instruction::LocalSet(status_i32),
      Instruction::LocalGet(is_head_req),
      Instruction::LocalGet(status_i32),
      Instruction::I32Const(304),
      Instruction::I32Eq,
      Instruction::I32Or,
      Instruction::LocalSet(suppress_body),
    ]);

    // Extract zero-copy response body `(out_body_ptr, out_body_len)` from `HttpBody` (`DESC_STRING` or `DESC_BUFFER`).
    b.extend([
      Instruction::LocalGet(resp_obj),
      Instruction::I32Load(mem_i32(resp_body_off)),
      Instruction::LocalTee(out_body_enum),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalTee(wasi_disc),
      Instruction::I32Const(body_empty_idx),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(out_body_ptr),
      Instruction::I32Const(0),
      Instruction::LocalSet(out_body_len),
      Instruction::Else,
      Instruction::LocalGet(wasi_disc),
      Instruction::I32Const(body_text_idx),
      Instruction::I32Eq,
      Instruction::If(BlockType::Result(ValType::I32)),
      Instruction::LocalGet(out_body_enum),
      Instruction::I32Load(mem_i32(body_text_off)),
      Instruction::Else,
      Instruction::LocalGet(out_body_enum),
      Instruction::I32Load(mem_i32(body_bytes_off)),
      Instruction::End,
      Instruction::LocalTee(body_payload),
      Instruction::I32Const(12),
      Instruction::I32Add,
      Instruction::LocalSet(out_body_ptr),
      Instruction::LocalGet(body_payload),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalSet(out_body_len),
      Instruction::End,
    ]);

    // Build outgoing `fields` zero-copy from `(hdr_name + 12, name_len)` & `(hdr_val + 12, val_len)`,
    // validating any explicit `Content-Length` header against `out_body_len`.
    b.extend([
      Instruction::Call(fields_new),
      Instruction::LocalSet(out_fields),
      Instruction::LocalGet(resp_obj),
      Instruction::I32Load(mem_i32(resp_headers_off)),
      Instruction::LocalTee(out_hdrs_list),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalSet(out_hdrs_count),
      Instruction::I64Const(-1),
      Instruction::LocalSet(expected_cl),
      Instruction::I32Const(0),
      Instruction::LocalSet(idx),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(idx),
      Instruction::LocalGet(out_hdrs_count),
      Instruction::I32GeU,
      Instruction::BrIf(1),
      Instruction::LocalGet(out_hdrs_list),
      Instruction::LocalGet(idx),
      Instruction::I32Const(3),
      Instruction::I32Shl,
      Instruction::I32Add,
      Instruction::I32Load(mem_i32(16)),
      Instruction::LocalSet(hdr_obj),
      Instruction::LocalGet(hdr_obj),
      Instruction::I32Load(mem_i32(hdr_name_off)),
      Instruction::LocalTee(n_str),
      Instruction::I32Const(12),
      Instruction::I32Add,
      Instruction::LocalSet(n_ptr),
      Instruction::LocalGet(n_str),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalSet(n_len),
      Instruction::LocalGet(hdr_obj),
      Instruction::I32Load(mem_i32(hdr_val_off)),
      Instruction::LocalTee(v_str),
      Instruction::I32Const(12),
      Instruction::I32Add,
      Instruction::LocalSet(v_ptr),
      Instruction::LocalGet(v_str),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalSet(v_len),
    ]);
    emit_check_is_content_length(&mut b, n_ptr, n_len, is_cl_name);
    b.extend([Instruction::LocalGet(is_cl_name), Instruction::If(BlockType::Empty)]);
    emit_parse_content_length(&mut b, v_ptr, v_len, parsed_cl);
    b.extend([
      Instruction::LocalGet(parsed_cl),
      Instruction::I64Const(0),
      Instruction::I64LtS,
      Instruction::LocalGet(expected_cl),
      Instruction::I64Const(0),
      Instruction::I64GeS,
      Instruction::LocalGet(expected_cl),
      Instruction::LocalGet(parsed_cl),
      Instruction::I64Ne,
      Instruction::I32And,
      Instruction::I32Or,
      // HEAD and 304 may describe the length of the selected representation.
      Instruction::LocalGet(suppress_body),
      Instruction::I32Eqz,
      Instruction::LocalGet(parsed_cl),
      Instruction::LocalGet(out_body_len),
      Instruction::I64ExtendI32U,
      Instruction::I64Ne,
      Instruction::I32And,
      Instruction::I32Or,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(out_fields),
      Instruction::Call(fields_drop),
      Instruction::LocalGet(1),
      Instruction::I32Const(500),
      Instruction::I32Const(internal_addr),
      Instruction::I32Const(internal_len),
      Instruction::LocalGet(retptr),
      Instruction::Call(send_plain_idx),
      Instruction::LocalGet(res_obj),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(retptr),
      Instruction::I32Const(HTTP_RETPTR_BYTES),
      Instruction::Call(free_idx),
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(parsed_cl),
      Instruction::LocalSet(expected_cl),
      Instruction::End,
      Instruction::LocalGet(out_fields),
      Instruction::LocalGet(n_ptr),
      Instruction::LocalGet(n_len),
      Instruction::LocalGet(v_ptr),
      Instruction::LocalGet(v_len),
      Instruction::LocalGet(retptr),
      Instruction::Call(fields_append),
      Instruction::LocalGet(retptr),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(out_fields),
      Instruction::Call(fields_drop),
      Instruction::LocalGet(1),
      Instruction::I32Const(500),
      Instruction::I32Const(internal_addr),
      Instruction::I32Const(internal_len),
      Instruction::LocalGet(retptr),
      Instruction::Call(send_plain_idx),
      Instruction::LocalGet(res_obj),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(retptr),
      Instruction::I32Const(HTTP_RETPTR_BYTES),
      Instruction::Call(free_idx),
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(idx),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalSet(idx),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
    ]);

    let commit_response = |b: &mut RawFnBuilder| {
      b.extend([
        Instruction::LocalGet(1),
        Instruction::I32Const(0),
        Instruction::LocalGet(out_resp),
        Instruction::I32Const(0),
        Instruction::I64Const(0),
        Instruction::I32Const(0),
        Instruction::I32Const(0),
        Instruction::I32Const(0),
        Instruction::I32Const(0),
        Instruction::Call(outparam_set),
      ]);
    };

    // Construct `outgoing-response`, set status, acquire `outgoing-body` + `output-stream`,
    // commit `response-outparam.set`, stream zero-copy body bytes, drop handles, and `$rc_drop(res_obj)`!
    b.extend([
      Instruction::LocalGet(out_fields),
      Instruction::Call(resp_new),
      Instruction::LocalTee(out_resp),
      Instruction::LocalGet(status_i32),
      Instruction::Call(resp_set_status),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(out_resp),
      Instruction::Call(resp_drop),
      Instruction::LocalGet(1),
      Instruction::I32Const(500),
      Instruction::I32Const(internal_addr),
      Instruction::I32Const(internal_len),
      Instruction::LocalGet(retptr),
      Instruction::Call(send_plain_idx),
      Instruction::LocalGet(res_obj),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(retptr),
      Instruction::I32Const(HTTP_RETPTR_BYTES),
      Instruction::Call(free_idx),
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(suppress_body),
      Instruction::If(BlockType::Empty),
    ]);
    commit_response(&mut b);
    b.extend([
      Instruction::LocalGet(res_obj),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(retptr),
      Instruction::I32Const(HTTP_RETPTR_BYTES),
      Instruction::Call(free_idx),
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(out_resp),
      Instruction::LocalGet(retptr),
      Instruction::Call(resp_body),
      Instruction::LocalGet(retptr),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(out_resp),
      Instruction::Call(resp_drop),
      Instruction::LocalGet(res_obj),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(retptr),
      Instruction::I32Const(HTTP_RETPTR_BYTES),
      Instruction::Call(free_idx),
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(retptr),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalTee(out_body),
      Instruction::LocalGet(retptr),
      Instruction::Call(out_body_write),
      Instruction::LocalGet(retptr),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(out_body),
      Instruction::Call(out_body_drop),
      Instruction::LocalGet(out_resp),
      Instruction::Call(resp_drop),
      Instruction::LocalGet(res_obj),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(retptr),
      Instruction::I32Const(HTTP_RETPTR_BYTES),
      Instruction::Call(free_idx),
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(retptr),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalSet(out_stream),
    ]);
    commit_response(&mut b);
    b.extend([
      Instruction::I32Const(0),
      Instruction::LocalSet(write_err),
      Instruction::LocalGet(out_body_len),
      Instruction::I32Const(0),
      Instruction::I32GtU,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(out_stream),
      Instruction::LocalGet(out_body_ptr),
      Instruction::LocalGet(out_body_len),
      Instruction::LocalGet(retptr),
      Instruction::Call(write_all_idx),
      Instruction::LocalSet(write_err),
      Instruction::End,
      Instruction::LocalGet(out_stream),
      Instruction::Call(out_stream_drop),
      Instruction::LocalGet(write_err),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(out_body),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::LocalGet(retptr),
      Instruction::Call(out_body_finish),
    ]);
    self.emit_http_finish_cleanup(&mut b, retptr);
    b.extend([
      Instruction::Else,
      Instruction::LocalGet(out_body),
      Instruction::Call(out_body_drop),
      Instruction::End,
      // Release Perceus Result<HttpResponse, String> and 64-byte retptr!
      Instruction::LocalGet(res_obj),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(retptr),
      Instruction::I32Const(HTTP_RETPTR_BYTES),
      Instruction::Call(free_idx),
    ]);
    b.finish()
  }
}

fn emit_check_is_content_length(b: &mut RawFnBuilder, ptr_local: u32, len_local: u32, out_bool: u32) {
  const TARGET: &[u8; 14] = b"content-length";
  b.extend([
    Instruction::I32Const(0),
    Instruction::LocalSet(out_bool),
    Instruction::LocalGet(len_local),
    Instruction::I32Const(TARGET.len() as i32),
    Instruction::I32Eq,
    Instruction::If(BlockType::Empty),
  ]);
  for (i, &ch) in TARGET.iter().enumerate() {
    b.emit(Instruction::LocalGet(ptr_local));
    b.emit(Instruction::I32Load8U(mem_u8(i as u64)));
    if ch == b'-' {
      b.emit(Instruction::I32Const(i32::from(ch)));
    } else {
      b.emit(Instruction::I32Const(0x20));
      b.emit(Instruction::I32Or);
      b.emit(Instruction::I32Const(i32::from(ch)));
    }
    b.emit(Instruction::I32Eq);
    if i > 0 {
      b.emit(Instruction::I32And);
    }
  }
  b.extend([Instruction::LocalSet(out_bool), Instruction::End]);
}

fn emit_parse_content_length(b: &mut RawFnBuilder, ptr_local: u32, len_local: u32, out_i64: u32) {
  let start = b.i32();
  let end = b.i32();
  let idx = b.i32();
  let ch = b.i32();
  let invalid = b.i32();
  let acc = b.i64();

  b.extend([
    Instruction::I64Const(-1),
    Instruction::LocalSet(out_i64),
    Instruction::I32Const(0),
    Instruction::LocalSet(start),
    Instruction::LocalGet(len_local),
    Instruction::LocalSet(end),
    // Trim leading space / tab.
    Instruction::Block(BlockType::Empty),
    Instruction::Loop(BlockType::Empty),
    Instruction::LocalGet(start),
    Instruction::LocalGet(end),
    Instruction::I32GeU,
    Instruction::BrIf(1),
    Instruction::LocalGet(ptr_local),
    Instruction::LocalGet(start),
    Instruction::I32Add,
    Instruction::I32Load8U(mem_u8(0)),
    Instruction::LocalTee(ch),
    Instruction::I32Const(b' ' as i32),
    Instruction::I32Ne,
    Instruction::LocalGet(ch),
    Instruction::I32Const(b'\t' as i32),
    Instruction::I32Ne,
    Instruction::I32And,
    Instruction::BrIf(1),
    Instruction::LocalGet(start),
    Instruction::I32Const(1),
    Instruction::I32Add,
    Instruction::LocalSet(start),
    Instruction::Br(0),
    Instruction::End,
    Instruction::End,
    // Trim trailing space / tab.
    Instruction::Block(BlockType::Empty),
    Instruction::Loop(BlockType::Empty),
    Instruction::LocalGet(end),
    Instruction::LocalGet(start),
    Instruction::I32LeU,
    Instruction::BrIf(1),
    Instruction::LocalGet(ptr_local),
    Instruction::LocalGet(end),
    Instruction::I32Add,
    Instruction::I32Const(1),
    Instruction::I32Sub,
    Instruction::I32Load8U(mem_u8(0)),
    Instruction::LocalTee(ch),
    Instruction::I32Const(b' ' as i32),
    Instruction::I32Ne,
    Instruction::LocalGet(ch),
    Instruction::I32Const(b'\t' as i32),
    Instruction::I32Ne,
    Instruction::I32And,
    Instruction::BrIf(1),
    Instruction::LocalGet(end),
    Instruction::I32Const(1),
    Instruction::I32Sub,
    Instruction::LocalSet(end),
    Instruction::Br(0),
    Instruction::End,
    Instruction::End,
    Instruction::LocalGet(start),
    Instruction::LocalGet(end),
    Instruction::I32GeU,
    Instruction::If(BlockType::Empty),
    Instruction::Else,
    Instruction::I64Const(0),
    Instruction::LocalSet(acc),
    Instruction::I32Const(0),
    Instruction::LocalSet(invalid),
    Instruction::LocalGet(start),
    Instruction::LocalSet(idx),
    Instruction::Block(BlockType::Empty),
    Instruction::Loop(BlockType::Empty),
    Instruction::LocalGet(idx),
    Instruction::LocalGet(end),
    Instruction::I32GeU,
    Instruction::BrIf(1),
    Instruction::LocalGet(ptr_local),
    Instruction::LocalGet(idx),
    Instruction::I32Add,
    Instruction::I32Load8U(mem_u8(0)),
    Instruction::LocalTee(ch),
    Instruction::I32Const(b'0' as i32),
    Instruction::I32LtU,
    Instruction::LocalGet(ch),
    Instruction::I32Const(b'9' as i32),
    Instruction::I32GtU,
    Instruction::I32Or,
    Instruction::LocalGet(acc),
    Instruction::I64Const(i64::MAX),
    Instruction::LocalGet(ch),
    Instruction::I32Const(b'0' as i32),
    Instruction::I32Sub,
    Instruction::I64ExtendI32U,
    Instruction::I64Sub,
    Instruction::I64Const(10),
    Instruction::I64DivU,
    Instruction::I64GtU,
    Instruction::I32Or,
    Instruction::If(BlockType::Empty),
    Instruction::I32Const(1),
    Instruction::LocalSet(invalid),
    Instruction::Br(2),
    Instruction::End,
    Instruction::LocalGet(acc),
    Instruction::I64Const(10),
    Instruction::I64Mul,
    Instruction::LocalGet(ch),
    Instruction::I32Const(b'0' as i32),
    Instruction::I32Sub,
    Instruction::I64ExtendI32U,
    Instruction::I64Add,
    Instruction::LocalSet(acc),
    Instruction::LocalGet(idx),
    Instruction::I32Const(1),
    Instruction::I32Add,
    Instruction::LocalSet(idx),
    Instruction::Br(0),
    Instruction::End,
    Instruction::End,
    Instruction::LocalGet(invalid),
    Instruction::I32Eqz,
    Instruction::If(BlockType::Empty),
    Instruction::LocalGet(acc),
    Instruction::LocalSet(out_i64),
    Instruction::End,
    Instruction::End,
  ]);
}
