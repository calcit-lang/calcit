# Calcit 跨语言微基准套件（实验性）

> **定位说明**：本目录为实验性微基准（non-production），用于跨版本追踪 Calcit 各后端（WASI 0.3 Perceus RC、Typed Core JS、Native 解释器）与新生代/主流语言（Rust、MoonBit、Go、Node.js V8、Python 3）在相同算法与校验和下的相对演进趋势，**不构成通用生产性能结论**。

## 6 个基准负载

所有负载定义于 [calcit/bench-suite.cirru](../../calcit/bench-suite.cirru)，均具备显式静态 schema 与 `:tests` 校验（由 `calcit calcit/bench-suite.cirru test --backend native,js,wasm --require-match` 保证 Native / JS / WASM 三端语义一致）：

| 负载 | 规模 | 校验和 | 主要考察维度 |
| --- | --- | ---: | --- |
| `fib_recursive` | `n = 32` | `2178309` | 递归函数调用栈与标量算术 |
| `sum_loop` | `n = 200,000` | `999899587` | 尾递归 / 紧凑循环代码生成与取模吞吐 |
| `adt_eval` | `depth = 14` | `66970` | 递归代数数据类型（`defenum`）、穷尽 `match` 与堆对象回收（Perceus RC / GC / `Box`） |
| `struct_update` | `n = 50,000` | `506498624` | 不可变 6 字段名义结构体（`defstruct`）分配与字段读取 |
| `list_pipeline` | `n = 20,000` | `299980000` | 持久化不可变集合（`List`）构建与高阶 `.filter` / `.map` / `.fold` |
| `map_aggregate` | `n = 20,000` | `200010000` | 持久化 `Map` 读写聚合（256 桶）与 `Option` 解包 |

## 运行方式

```bash
# 运行本机已安装的全部语言对照（自动跳过未安装的工具链）
yarn bench-nextgen

# 输出 JSON 便于历史回归存档
node benchmarks/nextgen/run.mjs --json

# 只跑指定目标
node benchmarks/nextgen/run.mjs --only=calcit-wasi,calcit-js,moonbit-wasm-gc,rust

# 仅验证 Calcit 三端语义一致性（CI 默认回归）
calcit calcit/bench-suite.cirru test --backend native,js,wasm --require-match
```

## 可比性说明与限制

- **数据结构语义差异**：Calcit 的 `List` 与 `Map` 为持久化不可变数据结构（结构共享），而 Rust（`Vec`/`HashMap`）、MoonBit（`Array`/`Map`）、Go（`slice`/`map`）、JS（`Array`/`Map`）与 Python（`list`/`dict`）均使用各自惯用的可变集合；因此在 `list_pipeline` 与 `map_aggregate` 上反映的是“惯用不可变持久化 vs 惯用可变集合”的真实工程开销，而非同一底层数据结构。
- **数值表示差异**：Calcit 的 `Number` 在三端统一为 IEEE-754 `f64`，其余静态语言使用 64 位有符号整数 `i64`（所有中间值均控制在 `10^9 + 7` 模数内且非负，保证精确无溢出与跨语言校验和一致）。
- **计时边界**：每个目标均在进程内先执行 1 次热身并核对校验和，再测 5 次取中位数（`median`），不含进程启动与 JIT/AOT 编译时间。
- **非生产定位**：微基准易受内联、逃逸分析与热身次数影响，仅用于发现编译器退化、对比后端 lowering 收益与观察长期趋势。
