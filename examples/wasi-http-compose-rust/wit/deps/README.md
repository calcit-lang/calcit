# 依赖 WIT 来源说明

`wit/deps/{cli,clocks,filesystem,http,io,random,sockets}` 复用 [WebAssembly/WASI v0.2.12](https://github.com/WebAssembly/WASI/releases/tag/v0.2.12) 接口定义（与 `calcit-bindgen 0.1.12` 内置 WASI 0.2.12 WIT 一致），用于在离线环境下配合 `wasm-tools component embed` 为核心模块写入 WIT 接口元数据。`component embed` 仅嵌入元数据，不会链接外部组件或生成可运行组件；后续 `wasm-tools component new` 与 `wasm-tools compose` 的完整组合步骤请见[示例 README](../README.md)。

`wit/deps/crypto/crypto.wit` 为本示例自定义的加密签名组件契约。

## 上游 `http.wit` 注释勘误（保持原文件未改）

为保证 vendored `wit/deps/http/http.wit` 与上游 WASI v0.2.12 完全一致，此处记录 4 处上游注释偏差：

1. `fields.clone`（约第 232–234 行）：接受 `entries()` 返回值以构造可变 `fields` 的操作是 `fields.from-list`，而不是无参的 `fields` 构造函数。
2. `outgoing-response.headers`（约第 532–534 行）：返回的 `headers` 是 `outgoing-response` 的子资源（而非 `outgoing-request`），必须在释放 `outgoing-response` 或通过 `response-outparam.set` 转移其所有权之前先 drop 该子资源（不应参考请求侧的 `outgoing-handler.handle`）。
3. `outgoing-body` 完成方法（约第 577 行）：不存在 `outgoing-body.finalize` 方法；在 drop 输出流后必须调用 `outgoing-body.finish` 完成响应体，直接 drop `outgoing-body` 会被视作响应体未完成。
4. `future-incoming-response.get`（约第 613 行）：`incoming-body.stream` 返回的是 `input-stream`（而非 `output-stream`），读取响应体时的流错误由 `input-stream` 报告。
