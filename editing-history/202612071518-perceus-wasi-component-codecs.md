# Perceus WASI 组件与数据编解码

关联 Issue #3284 和 PR #3292。

- WASI command 默认生成 0.3.1 Component，HTTP 入口生成 0.2.12 proxy Component。显式 native 边界仍提供 Preview 1。组件适配器和 Calcit 堆共享分配器，归还由 ABI 明确转移所有权的内存。
- 类型化解码验证容器标记、名义身份、数字范围和重复键。无法取得模块 Tag 身份的运行时名称返回错误，可用 String 传递开放名称。JSON 有限数字格式与 JSON、Cirru EDN 的数字读取复用主 WASM 数值助手，按需链接且无需额外宿主导入。
- Native 与实际 Wasmtime 对照验证编解码和 UTF-8。组件测试覆盖分段请求体、304 表示长度、固定上游、文件权限、失败路径清理、8,000 个嵌套兄弟节点和 1,000 次请求后的零存活分配。
