# WASI HTTP REST Web API 示例

`examples/wasi-http-web-api` 使用 Calcit 的 `--world http` 入口实现零额外宿主依赖的任务管理（Task）REST JSON API，编译后可直接通过 `wasmtime serve` 启动并处理真实 HTTP 请求。

## 能力与路由

服务启动时在内存中预置 2 条示例任务（含英文与中文标题），并将请求状态保存在单个 `WebStore` `defref` 中跨请求持久化：

| 路径 | 支持方法 | 说明 |
| --- | --- | --- |
| `/health` | `GET`、`OPTIONS` | 返回服务状态、当前任务总数与仓库 revision |
| `/api/tasks` | `GET`、`POST`、`OPTIONS` | 查询任务列表（过滤、分页）或创建任务（需鉴权） |
| `/api/tasks/:id` | `GET`、`PATCH`、`DELETE`、`OPTIONS` | 按整数 ID 读取（支持 `ETag`/`If-None-Match` 304）、部分更新或删除任务 |
| `/api/session` | `POST`、`OPTIONS` | 校验演示账号并在响应中下发多条 `Set-Cookie` |
| `/api/me` | `GET`、`OPTIONS` | 解析 `Cookie` 与鉴权头，返回当前会话身份与请求 Cookie |

协议与中间件行为：

- **Query 解析与完整 UTF-8 percent-decoding**：支持 `+` 转空格、多字节 `%XX` UTF-8 解码、重复键（`?tag=a&tag=b`）、`done` 布尔过滤以及 `page`（`>= 1`，默认 `1`）/ `limit`（`1..=100`，默认 `20`）分页校验；非法 `%` 序列或越界分页返回 `400`。
- **请求体大小守卫与强类型校验**：应用层限制 JSON 请求体不超过 `16384` 字节（超限返回 `413`），`wasi:http` 适配器另有 `4 MiB` 硬上限；请求体通过 `json:parse` 与 `let?` 管道校验并输出统一的 `400` / `401` / `404` / `405` / `413` / `422` JSON 错误封套。
- **大小写无关 Header 与 CORS**：查找 `Authorization`、`Content-Type`、`If-None-Match`、`Cookie`、`Origin` 时忽略 Header 名称大小写；`OPTIONS` 预检返回 `204` 与 `Access-Control-Allow-*` 响应头，常规响应携带 `Access-Control-Allow-Origin` 与 `Vary: Origin`。
- **多种鉴权方式**：写操作与 `/api/me` 支持 `Authorization: Bearer <token>`（内置演示令牌 `calcit-demo-token` 或登录会话令牌）、`Authorization: Basic <base64>`（演示账号 `alice:calcit-secret` 或 `demo:calcit-secret`）以及 `Cookie: sid=<token>`；未授权返回 `401` 与 `WWW-Authenticate`。
- **多条同名响应头与条件缓存**：`POST /api/session` 同时下发 `sid`、`csrf_token` 与 `api_role` 三条独立的 `Set-Cookie` 响应头；`GET /api/tasks/:id` 返回强 `ETag`，并在 `If-None-Match` 命中（含 `W/` 弱前缀、逗号分隔列表或 `*`）时返回 `304 Not Modified`，`PATCH` 后自动递增 revision 与 `ETag`。
- **随机追踪 ID 与结构化访问日志**：通过 `wasi:random`（`secure-random-bytes`）为每个响应生成 32 位十六进制 `X-Request-Id` 与会话令牌，结合 `monotonic-time-ms` 与 `eprintln` 向 stderr 输出 JSON 访问日志（含 `method`、`path`、`status`、`latency_ms`、`request_id`）。

## 构建、检查与测试

在仓库根目录执行以下命令进行静态检查、原生单元测试和 WASI Component 编译：

```bash
# 运行纯业务逻辑与入口的原生 :unit 测试
cargo run --profile ci --bin calcit -- \
  examples/wasi-http-web-api/calcit.cirru test --tag unit --require-match

# 验证 app.web 命名空间满足 Static Core 约束
cargo run --profile ci --bin calcit -- \
  examples/wasi-http-web-api/calcit.cirru --check-only --ns app.web --static-core

# 检查并编译 WASI HTTP Component（wasi:http/incoming-handler@0.2.12）
cargo run --profile ci --bin calcit -- \
  examples/wasi-http-web-api/calcit.cirru wasi --world http --check-only
cargo run --profile ci --bin calcit -- \
  examples/wasi-http-web-api/calcit.cirru wasi --world http --emit-path target/wasi-http-web-api

# 运行端到端集成测试（包含真实 wasmtime serve HTTP 请求回归）
cargo nextest run --cargo-profile ci --test wasi_http_web_api_cli
```

## 运行与 `curl` 示例

启动 `wasmtime serve`：

```bash
wasmtime serve --addr 127.0.0.1:8080 target/wasi-http-web-api/program.wasm
```

使用 `curl` 验证核心请求流程：

```bash
# 1. 健康检查
curl -i http://127.0.0.1:8080/health

# 2. CORS 预检
curl -i -X OPTIONS -H 'Origin: https://app.example.test' http://127.0.0.1:8080/api/tasks

# 3. UTF-8 Query 解码与重复 tag 过滤
curl -i 'http://127.0.0.1:8080/api/tasks?q=%E4%B8%AD%E6%96%87&tag=utf8&tag=http&done=false&page=1&limit=5'

# 4. Bearer 鉴权创建任务
curl -i -X POST http://127.0.0.1:8080/api/tasks \
  -H 'Authorization: Bearer calcit-demo-token' \
  -H 'Content-Type: application/json' \
  -d '{"title":"发布 REST 示例","tags":["wasi","http"]}'

# 5. 条件缓存（ETag / If-None-Match -> 304）与 PATCH 更新
curl -i http://127.0.0.1:8080/api/tasks/1
curl -i -H 'If-None-Match: "task-1-v1"' http://127.0.0.1:8080/api/tasks/1
curl -i -X PATCH http://127.0.0.1:8080/api/tasks/1 \
  -u alice:calcit-secret \
  -H 'Content-Type: application/json' \
  -d '{"done":true}'

# 6. 405 Method Not Allowed（返回 Allow 头）
curl -i -X PUT http://127.0.0.1:8080/api/tasks

# 7. 创建会话（多条 Set-Cookie）并通过 Cookie 访问 /api/me
curl -i -c /tmp/cookies.txt -X POST http://127.0.0.1:8080/api/session \
  -H 'Content-Type: application/json' \
  -d '{"username":"alice","password":"calcit-secret","role":"admin"}'
curl -i -b /tmp/cookies.txt http://127.0.0.1:8080/api/me
```

## 限制

- 任务与会话数据保存在进程内 `defref` 内存存储中，仅在单个热实例复用周期内保留，实例回收或重启后会恢复为初始预置数据。
- 示例内鉴权令牌与演示账号（`calcit-demo-token`、`alice:calcit-secret`、`demo:calcit-secret`）为固定演示配置，不用于生产身份认证。
- `PATCH /api/tasks/:id` 使用整项更新语义替换提供的字段，不支持 JSON Patch（RFC 6902）指令列表。
- 应用层限制单个 JSON 请求体不超过 `16384` UTF-8 字节，超过限制时返回 `413` 错误响应。
