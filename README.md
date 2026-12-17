# Calcit 编程语言

> 基于 Cirru 缩进语法树的静态类型函数式语言，由 Rust 实现，统一支持 Native 运行时、JavaScript ES Modules 与 WebAssembly / WASI Components 编译。

- 官网：https://calcit-lang.org/
- API 文档：https://apis.calcit-lang.org/
- 语言手册：https://guide.calcit-lang.org/
- 在线示例：[calcit/](calcit/) · [WASM 在线体验](https://github.com/calcit-lang/calcit-wasm-play)

## 核心设计

- **名义静态类型系统**：原生提供 `defstruct`、`defenum`、`defunion`、Trait 与静态方法分派、`Option`/`Result`、泛型 `:where` 约束、效应标注与静态分析。
- **持久化不可变集合**：`List`、`Map`、`Set`、`Tuple` 与 `Buffer` 默认不可变并采用结构共享，适合确定性状态更新与实时同步应用。
- **Cirru 缩进语法树与结构化快照**：源码以 `calcit.cirru` Snapshot 持久化，天然支持卫生宏、AST 级查询/编辑与 AI Agent 终端工作流。
- **三端一致语义（Typed Core）**：
  - **Native**：Rust 原生解释器，Static Core 程序默认运行于 `TypedProgram` 求值路径，支持 Rust C ABI FFI 扩展。
  - **JavaScript（Typed Core JS）**：直接输出 ES Modules，通过 `:js-ffi`、`defexternal`、`js-cast` 与 `try-js` 显式隔离宿主边界。
  - **WebAssembly / WASI（Perceus RC）**：唯一 WASM/WASI 后端，支持无 GC 引用计数复用、原生 `i32`/`i64`/`f32` 数值 lowering、WASI 0.3.1 Command / HTTP / Realtime 组件以及受控 WIT `resource` 句柄。
- **面向实时应用的统一模型**：支持类型化消息信封、串行确定性状态更新、diff/patch 同步与热更新（Hot Code Swapping）。

## 仓库边界

本仓库维护语言语义、运行时、Typed Core 与多后端代码生成、`calcit` CLI / Agent 接口以及版本化离线手册。独立发布的生态工具链如下：

| 模块 | 职责与定位 |
| --- | --- |
| [`calcit-bindgen`](https://github.com/calcit-lang/calcit-bindgen) | 独立的实验性绑定生成器，负责确定性的 Rust / Calcit / TypeScript / WIT 代码生成、manifest 与兼容性检查；本仓库仅保留 `calcit ffi export` 与 Interface IR schema。 |
| [`calcit-native-ffi`](https://github.com/calcit-lang/calcit-native-ffi) | 面向原生扩展模块的共享 ABI 与辅助 crate。 |
| [`caps`](https://github.com/calcit-lang/caps) | 独立发布的包管理器（`calcit-caps` crate），负责解析 `deps.cirru`、缓存不可变模块并维护项目本地 `.calcit/modules/` 视图。 |

## 安装 ![GitHub Release](https://img.shields.io/github/v/release/calcit-lang/calcit)

通过 Rust 工具链安装：

```bash
# 安装 Rust
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh

# 安装独立版本化的 CLI 与包管理器
cargo install calcit --bin calcit
cargo install calcit-caps
```

安装后的二进制文件：

- `calcit`：Native 运行时与 JS / WebAssembly / WASI 编译器，同时内嵌离线语言手册与结构化编辑/分析工具。
- `caps`：根据 `deps.cirru` 安装、更新与校验项目依赖。

Ubuntu 22.04 x86_64 的低资源环境可直接下载 GitHub Release 中的 `calcit-ubuntu22.04-x86_64-no-wasm` 资产，详见 [无 WASM 构建](docs/installation/no-wasm-build.md)。源码构建时可执行 `cargo build --release --no-default-features --bin calcit` 关闭 WASM/WASI 代码生成依赖，保留 Native 运行与 JS 编译能力。

从本仓库源码本地安装开发版：

```bash
cargo install --path . --bin calcit
cargo install calcit-caps
```

GitHub Actions 工作流推荐使用 [`calcit-lang/setup-calcit@v1`](https://github.com/calcit-lang/setup-calcit)，它会自动按 `deps.cirru` 安装对应版本的 `calcit` 与独立发布的 `caps`。

## 快速上手

直接求值表达式片段：

```bash
calcit eval 'range 100'
calcit eval -- '-> 100 range (map $ fn (x) (* x x))'
```

运行当前目录的 `calcit.cirru` Snapshot（默认单次执行）：

```bash
calcit calcit.cirru          # 单次运行
calcit                       # 默认读取当前目录 calcit.cirru
calcit -w                    # 显式开启监听与热更新
```

默认从 `calcit.cirru` 的 `:entries.default` 读取 `:init-fn` 与 `:reload-fn`，也可通过命令行参数切换入口：

```bash
calcit --init-fn='app.main/main!' --reload-fn='app.main/reload!'
calcit --entry server
```

## 多后端编译

### JavaScript ES Modules

```bash
calcit js                    # 默认输出到 js-out/
calcit js --emit-path=out/   # 指定输出目录
calcit js -w                 # 监听并增量重新编译
```

生成的 ES Module 可直接由 Vite 或 Node.js 导入运行：

```js
import { main_$x_, reload_$x_ } from "./js-out/app.main.mjs";
main_$x_(); // 对应 Calcit 中的 main!
```

### WebAssembly 与 WASI Components

```bash
calcit wasm                  # 编译为浏览器/嵌入式 Core WASM 模块
calcit wasi                  # 默认输出 WASI 0.3.1 wasi:cli/command Component
calcit wasi --world http     # 输出 WASI HTTP 服务组件
```

完整能力边界与宿主接口详见 [JS 与 WASI 双端指南](docs/targets-js-wasi.md) 与 [WASM 支持说明](docs/installation/wasm-support.md)。

## CLI、离线文档与 Agent 工作流

`calcit` 内嵌与当前二进制同版本的语言手册和 Agent 契约，在任意目录下均可离线查询；日常修改 `calcit.cirru` 建议始终通过结构化命令完成：

```bash
calcit docs agents --contract         # 修改前先读取紧凑变更契约
calcit docs search 'Typed Core'       # 离线搜索同版本语言手册
calcit docs read core-language.md     # 离线阅读指定文档
calcit query search 'foo'             # 按符号或字符串检索项目定义
calcit query def calcit.core/let      # 查看内置定义签名、文档与示例
calcit edit ...                       # 结构化编辑定义、导入、配置与模块
calcit tree ...                       # AST 路径级精确改写
calcit --check-only --all-defs        # 全量静态类型与契约检查
caps                                  # 安装并同步 deps.cirru 依赖
```

相关入门模板与工具：

- [Minimal Calcit](https://github.com/calcit-lang/minimal-calcit/blob/main/README.md)
- [Respo Calcit Workflow](https://github.com/calcit-lang/respo-calcit-workflow)
- [setup-calcit](https://github.com/calcit-lang/setup-calcit)

## 模块与依赖管理

在项目根目录使用 `deps.cirru` 声明依赖（推荐使用已发布的 SemVer tag）：

```cirru.no-check
{} (:calcit-version |0.66.0)
  :dependencies $ {}
    |calcit-lang/memof |0.0.67
    |calcit-lang/js-ffi |0.2.47
  :dev-dependencies $ {}
    |calcit-lang/calcit-test |0.1.0
```

执行 `caps` 解析递归依赖图并安装。不可变版本缓存在 `~/.config/calcit/module-caches/`，当前项目在 `.calcit/modules/` 下建立独立链接视图，不同项目可安全使用不同版本而互不干扰。根项目同时安装 `:dependencies` 与 `:dev-dependencies`，传递依赖仅沿 `:dependencies` 展开。

在 `calcit.cirru` 的 `:entries` 中通过 `:modules` 声明加载路径（以 `/` 结尾时自动补全 `calcit.cirru`）：

```cirru.no-check
:entries $ {}
  :default $ {}
    :modules $ [] |memof/ |js-ffi/
```

常用依赖诊断与校验命令：

```bash
caps add --dev <org/repo>@<ref>
caps tree
caps why calcit-lang/memof
caps status
caps verify
caps verify --toolchain # JS 项目在 yarn install 后校验工具链一致性
```

## 参与开发

本仓库本地开发与验证流程：

```bash
cargo fmt
cargo clippy -- -D warnings
yarn compile
cargo test
CALCIT_PROOF_AUDIT=0 CALCIT_LINT_CORE=1 yarn check-all
```

常用专项调试命令：

```bash
# 运行核心测试套件（Native）
cargo run --bin calcit -- calcit/test.cirru

# 编译并运行 JS 回归测试
cargo run --bin calcit -- calcit/test.cirru js && yarn try-js

# 运行 WASM 回归测试
yarn try-wasm
```

底层依赖与相关工具：

- [Cirru Parser](https://github.com/Cirru/parser.rs)：缩进语法树解析器
- [Cirru EDN](https://github.com/Cirru/cirru-edn.rs)：`calcit.cirru` 快照与 EDN 序列化
- [FingerVec](https://github.com/calcit-lang/finger-vec.rs)：持久化不可变 `List` 实现
- [Error Viewer](https://github.com/calcit-lang/calcit-error-viewer)：查看 `.calcit/error.cirru` 栈信息
- [IR Viewer](https://github.com/calcit-lang/calcit-ir-viewer)：查看 `program-ir.cirru` 中间表示

## 延伸阅读与资源

- [语言总览](docs/intro.md) · [速查手册](docs/quick-reference.md) · [类型使用指南](docs/type-guidance.md) · [诊断编码索引](docs/diagnostic-codes.md) · [升级指南](docs/run/upgrade.md)
- 历史渊源与迁移对照：[从 Clojure / ClojureScript 迁移到 Calcit](docs/intro/from-clojure.md)
- 开发日志与讨论：https://github.com/calcit-lang/calcit/discussions
- 视频记录：https://space.bilibili.com/14227306/channel/seriesdetail?sid=281171

## 限制

- 短期内不规划独立的 LSP 服务，代码分析与重构能力统一由 `calcit` CLI 与 Agent 接口提供。
- 历史图形化编辑器 [Calcit Editor](https://github.com/calcit-lang/editor) 已不再作为日常开发推荐入口。
- 旧快照文件名 `compact.cirru` 已停用，需先按 [升级指南](docs/run/upgrade.md) 迁移至 `calcit.cirru`。

## License

MIT
