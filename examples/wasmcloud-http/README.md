# wasmCloud WASI HTTP 示例

`examples/wasmcloud-http` 展示一个面向 wasmCloud 与 wadm 的无状态 Calcit Static Core WASI HTTP Component。入口配置了 `:feature-policy (:global-state :error) (:dynamic :error)`，不依赖全局可变状态（`defref`/`defatom`）与动态类型（`Dynamic`），可直接编译为导出 `wasi:http/incoming-handler@0.2.12` 的组件产物。

## 路由与行为

| 路径 | 支持方法 | 响应 |
| --- | --- | --- |
| `/` | `GET` | `200 text/plain; charset=utf-8`，返回问候文本 |
| `/health` | `GET` | `200 application/json; charset=utf-8`，返回 `{"ok":true,"service":"wasmcloud-http","stateless":true}` |
| 其他路径 | 任意 | `404 text/plain; charset=utf-8` |

对 `/` 或 `/health` 发送非 `GET` 请求会返回 `405 Method Not Allowed` 与 `Allow: GET` 响应头。

## 静态检查、单元测试与编译

在示例目录（`examples/wasmcloud-http`）下执行：

```bash
# 1. Static Core 静态检查（校验无全局状态与无 Dynamic）
calcit calcit.cirru --check-only --static-core

# 2. 运行原生 :unit 测试
calcit calcit.cirru test --tag unit --require-match

# 3. 编译 WASI HTTP Component 到 build/component.wasm
calcit calcit.cirru wasi --world http --output build/component.wasm
```

## 使用 wasmCloud（`wash` + `wadm`）构建与部署

通过 `wasmcloud.toml` 调用 Calcit 构建组件，并通过 `wadm.yaml` 将 `ghcr.io/wasmcloud/http-server:0.24.0` 的 `wasi:http/incoming-handler` 能力链接到该组件：

```bash
# 使用 wash 执行 wasmcloud.toml 中的自定义构建命令
wash build

# 校验 wadm 应用清单
wash app validate wadm.yaml

# 启动本地 wasmCloud 主机并部署应用
wash up -d
wash app deploy wadm.yaml
```

部署完成后可通过 `curl` 验证：

```bash
curl -i http://127.0.0.1:8080/
curl -i http://127.0.0.1:8080/health
```

也可以直接使用 `wasmtime serve` 进行本地快速烟雾验证：

```bash
wasmtime serve --addr 127.0.0.1:8080 build/component.wasm
```

## 限制

- `wadm.yaml` 使用 `file://./build/component.wasm` 引用本地构建产物，跨主机或集群部署时需先将组件推送至 OCI 仓库并替换为镜像地址。
- 示例完全无状态，不持久化跨请求数据，也不挂载文件系统或外部数据库连接。
- 示例依赖 `wasi:http/incoming-handler@0.2.12` 同步请求处理模型，不包含流式响应或出站 HTTP 调用。
