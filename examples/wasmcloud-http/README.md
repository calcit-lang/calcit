# wasmCloud v2 / Kubernetes WASI HTTP 示例

`examples/wasmcloud-http` 展示一个面向 wasmCloud v2 / Kubernetes 原生部署的无状态 Calcit Static Core WASI HTTP Component。入口配置了 `:feature-policy (:ambient-io :error) (:dynamic :error) (:global-state :error) (:trap :error)`，在编译期同时禁止环境型全局宿主 IO（如 `println`/`get-env`/`FsPath`）、动态类型（`Dynamic`）、全局可变状态（`defref`/`defatom`）以及隐式 `raise`/`.unwrap` 等 WASM trap 路径，可直接编译为导出 `wasi:http/incoming-handler@0.2.12` 的组件产物。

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
# 1. Static Core 静态检查（校验无环境型 IO、无全局状态、无 Dynamic、无隐式 trap）
calcit calcit.cirru --check-only --static-core

# 2. 运行原生 :unit 测试
calcit calcit.cirru test --tag unit --require-match

# 3. 编译 WASI HTTP Component 到 build/component.wasm
calcit calcit.cirru wasi --world http --output build/component.wasm
```

## 推送 OCI Component 并部署到 wasmCloud v2 / Kubernetes

通过 `wasmcloud.toml` 调用 Calcit 构建组件，将产物作为 OCI Component 推送至镜像仓库，再通过 Kubernetes `WorkloadDeployment` 清单（`k8s/workload.yaml`）绑定 `wasi:http/incoming-handler@0.2.12`：

```bash
# 使用 wash 执行 wasmcloud.toml 中的自定义构建命令（或直接运行上面的 calcit wasi）
wash build

# 推送 OCI WASI Component 产物并应用 Kubernetes WorkloadDeployment
oras push ghcr.io/<your-org>/wasmcloud-http:0.1.0 build/component.wasm:application/wasm
kubectl apply -f k8s/workload.yaml
```

也可以直接使用 `wasmtime serve` 进行本地快速烟雾验证：

```bash
wasmtime serve --addr 127.0.0.1:8080 build/component.wasm
curl -i http://127.0.0.1:8080/
curl -i http://127.0.0.1:8080/health
```

## 限制

- `k8s/workload.yaml` 中的 OCI 镜像地址为占位示例，部署到集群前需先将 `build/component.wasm` 推送至可访问的 OCI 仓库并替换镜像引用。
- 示例完全无状态，不持久化跨请求数据，也不挂载文件系统或外部数据库连接。
- 示例依赖 `wasi:http/incoming-handler@0.2.12` 同步请求处理模型，不包含流式响应或出站 HTTP 调用。
