# wasmCloud v2 / Kubernetes Messaging + KeyValue 组件示例

`examples/wasmcloud-messaging-kv` 展示一个完整的无状态纯 Calcit WASI Component，面向 wasmCloud v2 / Kubernetes 原生部署。入口配置了 `:feature-policy (:ambient-io :error) (:dynamic :error) (:global-state :error) (:trap :error)`，在编译期同时禁止环境型全局宿主 IO、动态类型（`Dynamic`）、全局可变状态（`defref`）以及隐式 `raise`/`.unwrap` 等 WASM trap 路径（仅允许通过 `defwasm-import` 显式注入 WIT 能力接口），并组合以下能力：

- **命名 WIT 接口导出**：导出标准 `wasmcloud:messaging/handler@0.2.0`（`handle-message`）与自定义检查接口 `calcit:wasmcloud-messaging-kv/inspector@0.1.0`（`peek-entry`、`stamp-and-drop`）。
- **受控 WIT `resource` 句柄导入**：导入标准 `wasi:keyvalue/store@0.2.0-draft`（含不透明资源 `resource bucket`）与 `wasmcloud:messaging/consumer@0.2.0`（`publish`）。`handle-message` 通过 `open("default")` 获取拥有型 `own<bucket>`，借用给 `bucket.get`/`set`/`delete`/`exists`，并在作用域结束时由 Perceus RC 自动触发 `[resource-drop]bucket`；`inspector` 额外演示导出边界上的 `borrow<bucket>` 与 `own<bucket>`（`:own-params $ [] 0`）零泄漏往返。
- **wasmCloud v2 / Kubernetes 原生部署清单**：通过 `calcit wasi --world component --output build/component.wasm` 根据 `defwasm-import` / `defwasm-export` 闭合签名自动组装 WIT world 并直接产出标准 WASI Component（无需外部 `wasm-tools` 封装），同时保留参考 `wit/` 契约、`wasmcloud.toml`、Kubernetes `WorkloadDeployment` 清单（`k8s/workload.yaml`）与构建脚本 `build.sh`。

## 消息协议

组件订阅 `kv.>` 主题，根据 `broker-message.subject` 路由到对应的 `wasi:keyvalue/store` 操作：

| Subject 格式 | KV 操作 | 行为 |
| --- | --- | --- |
| `kv.set.<key>` | `bucket.set(key, body)` | 写入原始字节；若提供 `reply-to` 则回发相同负载 |
| `kv.get.<key>` | `bucket.get(key)` | 读取键；键不存在返回 `Err("key-not-found:<key>")`，存在且提供 `reply-to` 时回发字节 |
| `kv.delete.<key>` | `bucket.delete(key)` | 删除键；若提供 `reply-to` 则回发 `"deleted"` |
| `kv.exists.<key>` | `bucket.exists(key)` | 检查键是否存在；若提供 `reply-to` 则回发 `"true"` 或 `"false"` |
| 其他主题 | 无 | 返回 `Err("unsupported-subject:<subject>")` |

## 本地构建与校验

在示例目录（`examples/wasmcloud-messaging-kv`）下直接运行构建脚本：

```bash
bash ./build.sh
```

脚本会依次执行：

1. `calcit calcit.cirru --check-only --all-defs`（全定义校验无环境型宿主 IO、无 `Dynamic`、无全局状态、无隐式 trap）；
2. `calcit calcit.cirru test --tag unit --require-match`（运行纯 Calcit 路由与错误格式化 `:unit` 测试）；
3. `calcit calcit.cirru wasi --world component --output build/component.wasm`（自动组装 WIT world 并直接输出验证通过的 WASI Component）；
4. 若本机安装了 `wasm-tools`，额外执行 `wasm-tools validate --features all` 与 `wasm-tools component wit` 校验接口。

如需基于外部手工维护的 `wit/` 自行嵌入封装，仍可使用 `calcit calcit.cirru wasi --world component --emit-core` 或 `calcit calcit.cirru wasm --boundary component` 导出 Canonical ABI core module。

## 推送 OCI Component 并部署到 wasmCloud v2 / Kubernetes

```bash
bash ./build.sh
oras push ghcr.io/<your-org>/wasmcloud-messaging-kv:0.1.0 build/component.wasm:application/wasm
kubectl apply -f k8s/workload.yaml
```

## 限制

- `k8s/workload.yaml` 中的 OCI 镜像地址为占位示例，部署到集群前需先将 `build/component.wasm` 推送至可访问的 OCI 仓库并替换镜像引用。
- 集群内的 `wasmcloud:messaging` 与 `wasi:keyvalue/store` 宿主绑定依赖可访问的 NATS 与 Redis 服务；仓库自动化集成测试通过 Wasmtime 内存宿主离线验证完整 ABI、命名接口导出与资源生命周期。
- `build.sh` 第 4 步的外部 WIT 打印会在本机未安装 `wasm-tools` 时自动跳过，不影响 `build/component.wasm` 的直接构建。
