---
title: "Rust bindings"
summary: "Calcit Native 动态库 C-safe FFI 协议规范：同步 Buffer、异步 Task/Response 与阻塞回调"
scope: "core"
kind: "reference"
category: "installation"
aliases:
  - "ffi"
  - "rust bindings"
  - "native bindings"
  - "dylib"
id: core/ffi
---

# Rust Native FFI 绑定规范

Native 动态库扩展仅通过**版本化 C-safe ABI** 与 Calcit 运行时通信，严禁跨越 `cdylib` 边界直接传递 Rust `Vec`、`String`、`Result`、`Arc<dyn Fn>` 等编译器相关布局。新增能力前请先参考 [核心、库与宿主能力边界](host-capability-boundary.md)，跨端静态接口描述见 [FFI Interface IR](ffi-interface-ir.md)。

## 1. 四类受支持 C-safe 协议

| 协议族 | 导出符号约定 | Calcit 调用入口 | 适用场景 |
| --- | --- | --- | --- |
| **同步字节缓冲 v1** | `calcit_ffi_buffer_version` + `<fn>_calcit_ffi_v1` | `&call-dylib-edn` | 无状态计算、同步文件/编解码调用 |
| **不透明资源句柄 v1** | 基于 Buffer v1 保留资源令牌 | `&call-dylib-edn`（返回 `AnyRef`） | 编译好的正则、连接句柄等复用原生对象（见 [资源协议](ffi-resource-protocol.md)） |
| **异步任务回调 v1** | `calcit_ffi_async_version` + `<fn>_calcit_ffi_async_v1` | `&call-dylib-edn-fn` + `ffi:task` / `ffi:response` | 定时器、HTTP/WS 服务端监听、后台 I/O（见 [异步协议](ffi-async-protocol.md)） |
| **宿主线程阻塞回调 v1** | `<fn>_calcit_ffi_blocking_v1` | `&blocking-dylib-edn-fn` | 在当前宿主线程同步多次回调 Calcit 闭包 |

Rust 扩展模块统一依赖共享 crate [`calcit_native_ffi`](https://crates.io/crates/calcit_native_ffi)（提供描述符常量、缓冲所有权、Cirru EDN 编解码、背压队列与导出宏），无需手写底层传输胶水。

## 2. 同步 Buffer v1 Rust 侧与 Calcit 侧示例

动态库分配返回缓冲，Calcit 拷贝 UTF-8 Cirru EDN 结果后精确调用一次同一动态库的 `calcit_ffi_buffer_free`（跨 `extern "C"` 必须捕获 panic，返回 `0` 表示成功 EDN，非 `0` 表示 UTF-8 错误消息）：

```rust
#[repr(C)]
pub struct CalcitFfiBuffer {
  pub ptr: *mut u8,
  pub len: usize,
  pub cap: usize,
}

#[unsafe(no_mangle)]
pub extern "C" fn calcit_ffi_buffer_version() -> u32 { 1 }

#[unsafe(no_mangle)]
pub unsafe extern "C" fn calcit_ffi_buffer_free(buf: CalcitFfiBuffer) {
  if !buf.ptr.is_null() {
    drop(Vec::from_raw_parts(buf.ptr, buf.len, buf.cap));
  }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn sha256_hex_calcit_ffi_v1(
  req_ptr: *const u8,
  req_len: usize,
  out: *mut CalcitFfiBuffer,
) -> i32 {
  // 示意片段：解析 UTF-8 Cirru EDN 请求列表（如 [&str]），并把有效 Cirru EDN 返回值写入 *out
  if out.is_null() {
    return 1;
  }
  let req_bytes = if req_ptr.is_null() { &[] } else { unsafe { std::slice::from_raw_parts(req_ptr, req_len) } };
  let digest_edn = format!("|{}", compute_sha256_hex_stub(req_bytes)); // 实际实现应返回 EDN 字符串字面量
  let mut bytes = std::mem::ManuallyDrop::new(digest_edn.into_bytes());
  unsafe {
    *out = CalcitFfiBuffer {
      ptr: bytes.as_mut_ptr(),
      len: bytes.len(),
      cap: bytes.capacity(),
    };
  }
  0
}
```

> 注：以上 Rust 函数为示意骨架（`compute_sha256_hex_stub` 需替换为真实的 Cirru EDN 参数解析与 SHA-256 摘要实现），成功返回 `0` 时必须向 `*out` 写入可通过 `calcit_ffi_buffer_free` 释放的有效 UTF-8 Cirru EDN 字节缓冲；完整宿主编解码实现可参考仓库 [`crates/calcit-core/src/wasm/ffi_abi.rs`](../../crates/calcit-core/src/wasm/ffi_abi.rs) 或使用 `calcit_native_ffi` crate。

Calcit 侧调用（动态库实例按路径自动缓存）：

```cirru.no-check
; :schema -> quote $ Fn String (-> String) (:features :ffi)
defn hash-text (payload)
  let
      raw $ &call-dylib-edn (get-dylib-path |/dylibs/libcrypto_ext) |sha256_hex payload
    if (string? raw) raw $ raise |invalid-dylib-response
```

## 3. 异步任务生命周期（`FfiTask`）与单次响应（`FfiResponse`）

异步插件工作线程仅向宿主安全队列 `enqueue` 字节载荷，回调始终在 Calcit 宿主线程执行；`Ctrl-C` 或 `once` 模式退出前会自动排空并取消活动任务。

```cirru.no-check
; 1. "单次决断的服务端请求响应句柄（FfiResponse，防止重复发送或与" Task "混用）"

defn on-http-req (method path raw-resp)
  let
      resp $ ffi:response raw-resp
    if (= path |/health)
      resp .resolve! $ {} (:status 200) (:body |ok)
      resp .reject! $ {} (:status 404) (:body |not-found)

; 2. "可取消后台服务句柄（FfiTask）"

defn start-and-stop! (lib-path)
  let
      task $ ffi:task $ &call-dylib-edn-fn lib-path |serve on-http-req
    task .cancel-with! :graceful-shutdown
```

## 4. 已迁移官方 Native 扩展

- 网络与服务：[`calcit-http`](https://github.com/calcit-lang/calcit-http)、[`calcit-wss`](https://github.com/calcit-lang/calcit-wss)、[`calcit-fetch`](https://github.com/calcit-lang/calcit-fetch)
- 系统与工具：[`calcit.std`](https://github.com/calcit-lang/calcit.std)、[`calcit-regex`](https://github.com/calcit-lang/calcit-regex/)、[`calcit-fswatch`](https://github.com/calcit-lang/calcit-fswatch)、[`calcit_wasmtime`](https://github.com/calcit-lang/calcit_wasmtime)
- 模板工程：[`dylib-workflow`](https://github.com/calcit-lang/dylib-workflow)

## 限制

- Native dylib 协议与 `FfiTask` / `FfiResponse` 仅在 Native（Rust）宿主可用；JavaScript 目标请使用 [JS Interop](../../docs/features/js-interop.md)，WASI 目标请使用 [WASI Component / WIT 边界](wasm-component-boundary.md)。
