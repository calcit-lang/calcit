# WASI HTTP SSR 与表单处理示例

`examples/wasi-http-ssr` 使用 Calcit 的 `--world http` 入口实现零额外宿主依赖的服务端渲染（SSR）笔记应用，编译后可通过 `wasmtime serve` 直接提供 HTML 页面、CSS 静态资源、表单提交（PRG）与 JSON 接口。

## 能力与路由

服务启动时在内存中预置 2 条示例笔记（含英文与 UTF-8 中文内容），并将笔记列表保存在 `defref` 中跨请求持久化：

| 路径 | 支持方法 | 说明 |
| --- | --- | --- |
| `/` | `GET` | 剥离 Query 参数后渲染 HTML 页面，支持 `?flash=`、`?status=`、`?tag=` 过滤与严格 XSS 转义 |
| `/submit` | `POST` | 解析并校验 `application/x-www-form-urlencoded` 表单；成功返回 `303 See Other` 与百分号编码 `Location`，失败返回 `422` 并安全回显已填字段 |
| `/assets/style.css` | `GET` | 返回同一 WASI HTTP 组件内提供的 `text/css; charset=utf-8` 页面样式 |
| `/api/notes` | `GET` | 返回当前全部笔记的 `application/json; charset=utf-8` 列表 |

协议与安全行为：

- **严格 HTML 文本与属性转义**：`escape-html` 与 `escape-html-attr` 单遍转义 `&`、`<`、`>`、`"`、`'` 五类字符，所有 HTML 模板构建器默认对属性值和文本节点转义，阻断脚本标签、属性逃逸与 `<textarea>` 闭合注入。
- **`application/x-www-form-urlencoded` 完整解码**：支持 `+` 转空格、`%2B` 保留为 `+`、多字节 UTF-8 百分号解码（含中文与 Emoji）、多值重复键（`tag=a&tag=b`）以及非法 `%ZZ` / 截断序列检测。
- **Post/Redirect/Get（PRG）与 `422` 回显**：合法提交保存笔记并返回 `303 See Other` 与经 `percent-encode-utf8` 编码的 `Location: /?status=created&id=...&flash=...`；缺少必填字段、字段超长、非法 `Content-Type` 或畸形百分号编码返回 `422 Unprocessable Entity` 并携带错误提示及安全转义后的原始输入。
- **最小 WASI HTTP 组件接口**：仅导入 `wasi:http/types@0.2.12` 与基础 `wasi:io/*@0.2.12`，导出 `wasi:http/incoming-handler@0.2.12`。
- **方法与路由错误处理**：已知路由的非支持方法返回 `405 Method Not Allowed` 与 `Allow` 响应头，未知路径返回经 HTML 转义的 `404 Not Found` 页面。

## 构建、检查与测试

在仓库根目录执行以下命令完成 Static Core 检查、原生单元测试、WASI 组件编译与端到端测试：

```bash
# 运行原生 definition :tests
cargo run --profile ci --bin calcit -- \
  examples/wasi-http-ssr/calcit.cirru test --require-match

# 验证 app.ssr 命名空间满足 Static Core 约束
cargo run --profile ci --bin calcit -- \
  examples/wasi-http-ssr/calcit.cirru --check-only --ns app.ssr --static-core

# 检查并编译 WASI HTTP Component（wasi:http/incoming-handler@0.2.12）
cargo run --profile ci --bin calcit -- \
  examples/wasi-http-ssr/calcit.cirru wasi --world http --check-only
cargo run --profile ci --bin calcit -- \
  examples/wasi-http-ssr/calcit.cirru wasi --world http --emit-path target/wasi-http-ssr

# 运行 Rust 端到端测试（包含真实 wasmtime serve HTTP 回归）
CALCIT_WASI_REQUIRE_LIVE_TOOLS=1 cargo test --profile ci --test wasi_http_ssr_cli
```

## 运行与 `curl` 示例

启动 `wasmtime serve`（使用 `--max-instance-reuse-count 128` 可在请求命中同一 Wasmtime 实例时保留内存状态）：

```bash
wasmtime serve --addr 127.0.0.1:8080 \
  --max-instance-reuse-count 128 \
  --idle-instance-timeout 60s \
  target/wasi-http-ssr/program.wasm
```

使用 `curl` 验证 HTML SSR、样式资源、PRG 重定向与 XSS 转义：

```bash
# 1. 访问 SSR 首页与 CSS / JSON 接口
curl -i http://127.0.0.1:8080/
curl -i http://127.0.0.1:8080/assets/style.css
curl -i http://127.0.0.1:8080/api/notes

# 2. 提交合法表单并跟随 303 重定向
curl -i -L http://127.0.0.1:8080/submit \
  -H 'Content-Type: application/x-www-form-urlencoded' \
  --data-urlencode 'title=WASI SSR 笔记' \
  --data-urlencode 'author=Alice' \
  --data-urlencode 'body=Hello World+1' \
  -d 'tag=wasi&tag=ssr'

# 3. 触发 422 校验失败并检查 XSS 转义回显
curl -i -X POST http://127.0.0.1:8080/submit \
  -H 'Content-Type: application/x-www-form-urlencoded' \
  -d 'title=%3Cscript%3Ealert(1)%3C%2Fscript%3E&author=%22bad%22&body='
```

## 限制

- 笔记数据保存在单个 Wasmtime 实例的进程内 `defref` 内存存储中，实例回收或重启后会恢复为初始预置数据。
- WASIp2 组件同一时间在单个实例内只处理一个请求，并发请求若被调度到不同的活跃 Wasmtime 实例，各实例会独立维护各自的内存笔记列表。
- 单个表单请求体限制为不超过 `16384` UTF-8 字节，`title`、`author` 与 `body` 分别限制为 `120`、`60` 与 `1000` 个字符。
- 标签数量最多支持 `8` 个，单个标签长度不超过 `32` 个字符。
- 路由仅处理示例定义的 `/`、`/submit`、`/assets/style.css` 与 `/api/notes`，不包含静态目录遍历或模板热加载。
