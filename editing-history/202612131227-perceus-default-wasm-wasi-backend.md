# Perceus RC 切换为默认 WASM / WASI 后端

- `calcit wasm` 与 `calcit wasi` 默认直接走基于 `TypedProgram` 与 `PerceusProgram` 的线性内存引用计数后端，`--perceus` 保留为兼容别名。为保障过渡期回归比对，提供 `--legacy-wasm` 与 `CALCIT_LEGACY_WASM=1`（两者不可与 `--perceus` 同时传入）回退至旧版双区堆后端，计划在下一个非 patch 周期移除旧后端。
- WASI Preview 1（`calcit wasi --boundary native`）在 Perceus 后端补齐 `get-args`、`get-env` 以及 `FsPath .read-text`、`.read-bytes`、`.write-text!`、`.write-bytes!`、`.read-dir`、`.walk-dir`，读写循环处理部分传输并拒绝零进展宿主返回。全部 11 种 `CalcitNumericRefinement` 的 `&number:fits?` 在编译与运行期对齐。
- Component Model 边界补齐自定义异步 `defwasm-import`（`[async-lower]` 与 waitable-set 完成等待）、栈式异步 `defwasm-export`（`[async-lift-stackful]` 与 `[task-return]`）以及无栈作用域 `ReadableByteStream` 流式导出状态机；`--world http` 按需裁剪 `stdout`/`stderr` 导入并在预检阶段拦截非法命令世界导入。
- 运行时 `try-parse-cirru-edn-as` 走 `perceus_codecs` 解码路径时不再将静态字面量输入中的标签提前注入模块 `tag_ids`，保持未知运行时 `Tag` 失败语义；Cirru 引号词法器仅放行标准转义并在失败路径完整回收解析 arena。
- 验证方式：
  - 默认后端与 `--perceus` / `--legacy-wasm` 路由、Preview 1 零泄漏执行与 10 个官方示例编译：`RUST_MIN_STACK=16777216 cargo test --profile ci -p calcit --test perceus_wasi_component_cli -- --test-threads=2`
  - WASI Preview 1 预处理与宿主回归：`CALCIT_BIN=target/ci/calcit bash scripts/test-wasi-preprocess.sh`
  - 核心 WASM 回归：`CALCIT_BIN=target/ci/calcit bash scripts/test-wasm.sh`
  - 静态质量与诊断表：`cargo clippy --workspace --all-targets -- -D warnings`、`node scripts/diagnostic-codes.mjs --check`
  - 延后项：`calcit-core.cirru` 的全量跨端 core-tests 回放在 CI 中暂保留 `--legacy-wasm`，待 Stage 1.4 补齐标准库剩余语义对齐后统一切换。
