# WASI HTTP 客户端与服务端

## 有界类型化客户端

Calcit 的首个 WASI HTTP client 以闭合、完整缓冲的 request/response contract 为边界，
面向简单业务调用，不把标准 `wasi:http` 的 resource、stream、pollable 或 transport
对象暴露到表层语言。

首批 contract 包含：

- `HttpMethod`：闭合的常用 HTTP method；
- `HttpHeader`：String 名称与 Buffer 值，避免把非 UTF-8 header 静默改写为文本；
- `HttpBody`：明确区分 empty、UTF-8 text 与任意 bytes；
- `HttpRequest`：method、URL、headers、body 与必填的 `max-response-bytes`；
- `HttpResponse`：`UInt16` status、headers 与 body；
- `HttpError`：capability denied、unsupported runtime、invalid request、transport failure
  与 response-too-large 等闭合错误。

Component 侧通过一个 async `request` import 使用该 contract。它是 Calcit 与宿主 adapter
之间的稳定接缝，不是对标准 `wasi:http` resource API 的重命名。后续由 component adapter
把这个有界调用桥接到标准 outgoing handler、body stream 与 resource 生命周期；JavaScript
adapter 使用同一组 Calcit 类型和错误语义。

响应必须在读取前声明上限。宿主未授予网络 capability、运行时不支持 HTTP、响应超过上限
或协议失败时，adapter 返回对应的 typed error，不能返回伪造的空 response。首批不包含
streaming body、HTTP server、socket/TLS 细节和主动取消；这些能力不会通过增加顶层命令绕过
当前 contract。

可复制路径与版本组合见 [`examples/wasi-http-client/`](../../examples/wasi-http-client/)：
`calcit wasm --boundary component` + `calcit ffi export --boundary component` + `calcit-bindgen 0.1.7`。
此版本组合的宿主 adapter 使用 Wasmtime 47 的 WASI 0.2 `wasi:http/outgoing-handler` 生产传输，
Calcit-facing contract 保持 WASI 0.3 原生 async；这一客户端示例的出站传输使用上述 Preview 2 接口。

`calcit-bindgen generate` 会同时生成 runnable Component 与默认拒绝的 Wasmtime host。host 只读取
一个 Cirru EDN capability 文件：其中显式列出 Component 路径、导出入口、严格类型的 `:arguments`、
允许的 origin、响应上限和 preopen。结果仍以 Cirru EDN 输出；JSON 仅供显式选择的 consumer 使用。
应用无需复制 Canonical ABI 或 include adapter 的 Rust 代码，CI 可用同一组输入执行
`calcit-bindgen check` 检测生成物过期。完整命令、最小配置和成功/拒绝/超限验证见上述示例。
0.1.6 起会把 generated host 内精确的 `Cargo.lock` 与 `target/` 识别为可丢弃运行产物，允许
真实运行后继续 check 或安全再生成；其他未知文件仍会阻止覆盖。
0.1.7 在同一 capability 文件中增加 preopen-backed `:arguments-file` 与 `:result-file`：参数文件保存
完整的严格 Cirru EDN 参数列表，结果文件与 stdout 保持同一规范格式；路径越界、symlink 逃逸、错误权限
和 JSON fallback 都会被拒绝。生成 host 用 `0`、`2`–`6` 区分成功、输入、权限、transport、响应超限与
unsupported，其他内部失败为 `1`。发布版业务闭环由
`scripts/test-published-wasi-http-business.sh` 持续验证。

## 从缓冲服务过渡到流式服务

已有 HTTP 服务继续使用有显式 schema 的 HTTP entry。运行 `calcit wasi calcit.cirru --entry http --world http`，得到实现 `wasi:http/incoming-handler@0.2.12` 的组件。有 SQL/KV 导入时，宿主还须提供并授权相应的数据库接口。服务入口、类型和运行命令见 [WASI HTTP proxy](../run/cli-options.md#wasi-http-proxy---world-http)。

要验证“请求尚未传完，调用方就能读到第一段响应”，可以从仓库根目录运行 `bash profiling/wasi-http-stream/run.sh`。这个开发示例组合 Calcit 的业务组件与 WASI 0.3.2 HTTP 适配器，导出 `wasi:http/handler@0.3.2`。业务可先复用路由和字节转换函数，再接入存储和宿主权限。带数据库的示例用单独的宿主执行，命令与版本要求见[流式服务验收](../../profiling/wasi-http-stream/README.md)。

升级时分别验证状态码、正文内容、首块到达时机和数据库授权。纯 HTTP 示例通过真实客户端验证分块收发，数据库示例核对完整响应与存储副作用。当前稳定 CLI 的 `--world http` 仍生成 Preview 2 组件，Preview 3 路径需按示例单独构建。

### 固定上游的出站请求

服务入口可用 `defwasm-import` 声明 `calcit:http/upstream@0.1.0` 的同步 `send` 函数。完整的类型声明和 handler 见仓库的 `wasm-runtime/http-outgoing/examples/calcit/calcit.cirru`。调用时传入 GET 或 POST、以单个斜线开头的路径、Buffer 正文、超时毫秒数和响应字节上限。返回的 Result 在成功分支保留上游状态码、响应头列表和 Buffer 正文，超时进入错误分支。请求和响应正文各限 4 MiB。

在示例目录执行以下命令即可编译和启动服务。示例 handler 将响应正文限制为 100 字节，超过这个值就返回 HTTP 502。切换上游时，请按业务需要调整传给 `send` 的响应上限，并使用实际的 HTTP 或 HTTPS 来源替换回环地址。

```bash
calcit wasi --entry http --world http --emit-path out
wasmtime serve -Scli=y --env CALCIT_HTTP_UPSTREAM=http://127.0.0.1:8081 out/program.wasm
```

CLI 只为能从入口调用到 `send` 的服务组合出站组件。纯入站入口可照常运行。配置缺失时出站调用返回 capability-denied，无效来源或无效路径返回 invalid-target。
