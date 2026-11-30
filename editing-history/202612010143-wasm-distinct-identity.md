# WASM 身份比较保留已知类型差异

Recollect 以 nil 为 Map 的身份键时，旧值 0 变为 2 应产生整图替换。旧 WASM 代码把 `identical? 0 nil` 算成 true，使应用产生字段更新。两者都编码为 f64 的 0。

WASM 生成器复用已有的值类别证明。若两个操作数已证明属于不同类别，仍从左到右求值，然后返回 false。两端类型未知时沿用原有路径。回归测试挂在 `calcit.core/identical?` 的 `:tests` 中，覆盖常量和从 Map 的 Some 分支取出的 0。
