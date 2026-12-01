# WASI HTTP 0.3 流式验收参考

本目录是内部验收夹具，随 Calcit 仓库维护，无独立版本或发布包。业务规则以本目录的 Calcit Snapshot 为准，组件间函数签名见两个 WIT 文件；HTTP 宿主通过 WASI 0.3.2 handler 调用组合组件。该夹具服务于流式后端验收，生产打包与数据库权限配置由各自的编译器和宿主负责。

在仓库根目录执行 `bash profiling/wasi-http-stream/run.sh`。已验证的工具组合为 Calcit 0.53.0、Rust 1.94（安装 wasm32-unknown-unknown target）、wasm-tools 1.246.2、Wasmtime 50.0.0 和 Python 3。Cargo 首次运行需要下载锁文件中的依赖。

Calcit 负责根据路径选择状态码，并对正文逐字节计算 `255 - b`。临时 Rust 适配器导出 WASI HTTP 0.3.2 handler，以最多 16 KiB 为一块读取输入，等待当前输出完成后再读取下一块。脚本使用 Component Model 工具组合两者，最终产物可通过标准 wasmtime serve 运行。该路径用于与后续编译器实现对照。

适配器用 WASI 官方绑定读取系统时钟的 seconds 和 nanoseconds，分别作为 Int64 与 UInt32 传给 Calcit。Calcit 计算 Unix 毫秒时间戳，并通过响应头 `x-calcit-time-ms` 返回。固定值验证覆盖亚秒截断和 Unix epoch 之前的时间；数据库请求另外把响应头与请求前后的宿主时钟核对。

客户端先上传两个字节，等到收到转换后的两个字节才继续发送。这样可以发现“先收完整个请求才返回”的回归。另测空输入、2 MiB 分块正文及未知路径。输出中的字节数为组合组件的文件大小。8 MiB 参数约束每个 guest 线性内存，宿主进程的 RSS 与整个业务服务的吞吐需要单独测量。后续验收见 [#3058](https://github.com/calcit-lang/calcit/issues/3058)。

## 同一请求中的 KV、固定上游和流式响应

运行 `bash profiling/wasi-http-stream/db/run.sh /path/to/calcit-bindgen`，将最后一个参数替换为解压后的 [bindgen 验收源码目录](https://github.com/calcit-lang/calcit-bindgen/archive/582fc963376788cd71ef2e3465ebcc2b8b5c2978.tar.gz) 的路径。这份未发版源码含有 [固定上游宿主接口](https://github.com/calcit-lang/calcit-bindgen/pull/67)，可以与下述命令配对复现。使用 Calcit 0.54.0、Rust 1.100.0 和该工具链的 wasm32-unknown-unknown target。脚本从当前 Calcit 程序导出接口，用该 checkout 的 `validate --wit` 核对即将嵌入的 WIT。字段顺序或参数类型不匹配时会在封装前报错。校验通过后，脚本在临时目录组合组件并按该 checkout 的 Cargo.lock 构建宿主测试。

请求 /enrich 时，Calcit 读取 app:seed 并逐字节核对夹具种子（00 ff 41），缺少种子返回 404，内容有误返回 422。匹配后从 WASI 安全随机源读取最多 16 字节，用一次 KV 写入将 Buffer 存到 app:sample。成功时宿主独立读回样本；权限拒绝时返回 403。验收还覆盖只授权 app:seed 与 app:probe 的情形，检查样本和中间键均未创建。每次都核对完整的 2 MiB 转换响应。这里的宿主收集完整响应，首块提前到达由上面的 HTTP 客户端单独验证。

成功路径先预热一次，再连续执行八次 2 MiB 请求，逐次校验后报告端到端中位耗时、按输入字节计算的吞吐量和组件文件大小。计时从调用宿主到收齐响应，排除编译、启动和断言。测试核对实际实例化的两块线性内存：适配器链接上限为 28 页，宿主限制另一块最多 100 页，每页 64 KiB，合计最多 8 MiB。运行报告中的峰值指最大的单块内存，宿主进程 RSS 另计。

数据库路由成功后，适配器通过 WASI HTTP 0.3.2 client 访问宿主配置的回环上游。上游返回 204 后服务返回 201 并流式转换正文。慢上游超过 250 ms 的首字节时限时，服务返回 504；同一实例随后恢复正常。一次完整回放中，上游实际收到 11 个请求，数据库校验失败的请求不会访问上游。

一次本地回放的组合组件大小为 208494 字节，8 次热请求的中位耗时为 27.77 ms，吞吐量为 72.08 MiB/s。可用上述命令在目标机器上重测。

GitHub Actions 的 `WASI 0.3 streaming business benchmark` 使用当前提交构建的 Calcit 和上面固定的 bindgen 主分支提交，依次执行分段上传和 KV 联合服务回放。修改夹具、Component ABI 或相关 CI 配置时会触发，完整发布检查也会执行。耗时和吞吐量记录在作业日志中。
