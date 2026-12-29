# `calcit-wasi-exec`（Experimental / 测试版）

> **状态**：`experimental`（测试版，等待实际项目使用反馈后收敛参数与契约）

轻量、零第三方 Rust 依赖的 WASI 脚本缓存执行器。用于在**不新建独立脚本文件与目录**的前提下，直接按 `calcit.cirru` 中的具名 `:entries`（或单个 `.cirru` 脚本）执行高频、纯计算或单目录批处理任务：首次运行自动执行 `calcit wasi --boundary native` + `wasmtime compile` 预编译为 `.cwasm` 并缓存在 `~/.cache/calcit-wasi-scripts/`，后续未修改源码时零额外编译直接 `exec` 运行。

## 职责与非职责

- **职责**：基于 `(snapshot, entry)` 与 `calcit.cirru` / `deps.cirru` / `caps.lock.cirru` / 工具二进制的 `mtime:size` 自动缓存 `.cwasm`，调用本机 `wasmtime run --allow-precompiled` 执行。
- **非职责**：不链接 `wasmtime` 到 `calcit` 核心二进制，不替代 `calcit --script`（需要调外部命令或访问多处宿主机环境的胶水脚本请继续使用 Native `calcit --entry <task>`）。

## 安装与使用

```bash
# 本地编译安装（仅依赖 Rust std，无需额外 crate）
cargo install --path tools/calcit-wasi-exec

# 运行当前目录 calcit.cirru 中的具名 entry
calcit-wasi-exec --entry export-csv -- input.edn

# 指定挂载目录与环境变量
calcit-wasi-exec --entry clean-logs --dir ./logs --env DRY_RUN=1

# 也可运行独立 .cirru 脚本（或写在首行 shebang）
calcit-wasi-exec ./task.cirru arg1 arg2

# 查看缓存命中状态 / 强制重编
calcit-wasi-exec --entry export-csv --print-cache
calcit-wasi-exec --entry export-csv --rebuild -- input.edn
```

## 限制

- 当前为测试版，CLI 参数与缓存布局可能随实际反馈调整。
- 依赖本机 `PATH` 中的 `calcit` 与 `wasmtime`（可用 `CALCIT_BIN` / `WASMTIME_BIN` 覆写）。
- 遵循 WASI Preview 1 沙箱约束：不支持启动外部子进程，访问宿主机目录需显式 `--dir`，且 `get-args` 首位包含模块名 `argv[0]`。
