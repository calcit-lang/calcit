# WASI 保留已知列表首元素的类型

Recollect 的列表比较器通过 `.unwrap $ first xs` 取出元素，再递归分派。编译 `List<Number>` 时，`first` 展开为判空后构造 `None` 或 `Some (&list:nth xs 0)`。原分支合流退回未特化的表达式，将取出的元素推成了 `Never`，递归实例因缺少封闭参数类型而被拒绝。

对于同一核心 Option 定义的这两个构造分支，使用当前作用域推断 Some 的载荷。保留原分支的执行、空列表的行为及递归实例的终止条件。回归测试位于 wasm-recursive-instances fixture 的 `first-option-depth`，覆盖嵌套数字列表、false 和 nil。Recollect 的原列表更新断言用于 Wasmtime 业务回放。
