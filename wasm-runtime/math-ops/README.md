# WASM 纯软件数学函数 helper

这个无宿主函数的源码用于再生 `src/wasm/emit_wasm/math-ops.wasm`。它基于固定版本 `libm = 0.2.16` 提供纯 WebAssembly 软件实现的 `math_sin`、`math_cos` 与 `math_pow`，供 WASI（`command` / `--world http` / `--boundary native`）及 Component 目标静态链接，无需依赖 JS 宿主的 `math/*` 导入。

再生需要 Rust `wasm32-unknown-unknown` target，执行 `bash scripts/build-wasm-math-ops.sh`。脚本固定低内存布局：辅助栈位于低地址，只读常量表从 `12288`（`MATH_TABLE_BASE`）开始，位于 `number-format` 表（`8192` 起）之后、Calcit 字符串池和堆（`16384` 起）之前。修改依赖、编译参数或源码后必须重新生成并运行 WASM/WASI 测试。
