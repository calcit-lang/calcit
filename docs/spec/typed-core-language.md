---
title: "Typed Core Language 形式化规范"
summary: "定义 Calcit 纯静态 Typed Core 语言语法、双向类型推断判断、封闭存在类型 Any、多语言宿主块边界、Perceus 线性引用计数守恒律与双层机械化核验器"
scope: "core"
kind: "spec"
category: "features"
aliases:
  - "typed core"
  - "typed core language"
  - "core lint"
  - "formal spec"
  - "形式化规范"
  - "类型核心"
entry_for:
  - "calcit analyze typed-ir"
  - "any:box"
  - "any:downcast"
  - "dyn:box"
id: core/spec/typed-core-language
parent: core/features
related:
  - core/features/static-portable-core
  - core/features/core-language
  - core/features/effects
---

# Typed Core Language 形式化规范

`Typed Core Language`（对应编译器中间表示 `TypedProgram`）是 Calcit 跨 **Native**、**JavaScript** 与 **WASM / WASI** 三端共享的唯一纯静态函数式形式化内核。所有表面语法、编译期卫生宏展开、早返回语法糖（`let?`、`let-some?`）与方法调用在进入后端代码生成与所有权分析前，均收敛为显式携带静态类型的核心项，并由编译器内置的双层机械化核验器（`verify_typed_ir` 与 `verify_perceus_program`）独立复核。

Typed Core 采用严格的静态类型学科（无渐进类型的隐式相容性关系 $\mathsf{Dynamic} \sim \tau$，也不暴露借用检查器生命周期标注）：

1. **核心零 `Dynamic`**：核心类型集不包含 `Dynamic`、`AnyFn`、`AnyStruct` 或未降级的 `Opaque` 语法节点。
2. **异构受控装箱**：语言内部异构容器唯一通过封闭存在类型 $\mathsf{Any}$（`any:box` / `any:downcast`）或对象安全存在特征 `(Dyn Trait)`（`dyn:box`）显式表达。
3. **多语言受检边界**：外部宿主句柄以不透明外部块 $\mathsf{Foreign}\langle H \rangle$ 隔离，跨入核心必须经过返回 `Option<T>` 或 `Result<T, E>` 的受检编解码原语。
4. **暂停无关内存回收**：线性内存后端通过 Perceus 精确引用计数与编译期原地复用（`DropReuse` / `ReuseAlloc`）实现确定性内存管理。

---

## 1. 核心项与类型语法（Core Term & Type Grammar）

### 1.1 类型与所有权分类语法

设 $\alpha, \beta$ 为类型变量，$S$ 为名义结构体标识，$E$ 为名义枚举标识，$R$ 为特征（Trait）标识，$H$ 为外部宿主域标识（如 `JsObject`、`JsString`、`JsCallable`、`WasiStream`、`FfiResource`）：

$$
\begin{aligned}
\text{Width Refinement}\quad w &::= \mathsf{Int8} \mid \mathsf{Int16} \mid \mathsf{Int32} \mid \mathsf{Int64} \mid \mathsf{UInt8} \mid \mathsf{UInt16} \mid \mathsf{UInt32} \mid \mathsf{UInt64} \mid \mathsf{Float32} \mid \mathsf{Float64} \\
\text{Effect Set}\quad \varepsilon &\subseteq \{\mathsf{state},\, \mathsf{io},\, \mathsf{js\text{-}ffi}\} \\
\text{Scalar Type}\quad \tau_{\mathsf{sc}} &::= \mathsf{Unit} \mid \mathsf{Nil} \mid \mathsf{Bool} \mid \mathsf{Number} \mid \mathsf{Numeric}(w) \mid \mathsf{Tag} \mid \mathsf{Never} \\
\text{Core Type}\quad \tau, \sigma &::= \tau_{\mathsf{sc}} \mid \mathsf{String} \mid \mathsf{Symbol} \mid \mathsf{Buffer} \\
&\;\mid\; \alpha \mid \mathsf{List}\langle\tau\rangle \mid \mathsf{Set}\langle\tau\rangle \mid \mathsf{Map}\langle\tau_k, \tau_v\rangle \mid \mathsf{Tuple}\langle\tau_1, \dots, \tau_n\rangle \mid \mathsf{Ref}\langle\tau\rangle \\
&\;\mid\; S\langle\overline{\tau}\rangle \mid E\langle\overline{\tau}\rangle \mid (\overline{\tau} \xrightarrow{\varepsilon} \tau_r) \mid (\overline{\tau}, \mathsf{Variadic}\langle\tau_v\rangle \xrightarrow{\varepsilon} \tau_r) \\
&\;\mid\; \mathsf{Dyn}\langle R \rangle \mid \mathsf{Any} \mid \mathsf{Foreign}\langle H \rangle \\
\text{Poly Scheme}\quad \Sigma &::= \forall \overline{\alpha}.\; (\overline{\alpha : B}) \Rightarrow \tau \\
\text{Ownership Class}\quad \kappa(\tau) &::= \begin{cases}
\mathsf{UnboxedScalar} & \text{if } \tau \in \tau_{\mathsf{sc}} \text{ or } \tau \text{ is a static type descriptor} \\
\mathsf{HeapManaged} & \text{otherwise}
\end{cases}
\end{aligned}
$$

> [!IMPORTANT]
> $\mathsf{Dynamic}$ 不属于核心类型语法 $\tau$。Typed Core 中不存在隐式转换关系 $\mathsf{Dynamic} \lesssim \tau$ 或 $\tau \lesssim \mathsf{Dynamic}$；任何残留 `Dynamic` 或 `Opaque` 节点的中间表示都会被 Core Lint 直接判定为非法。

### 1.2 子类型偏序与上确界（Subtyping & Join）

Typed Core 仅维持极简、可判定的协变底类型偏序 $\tau_1 <: \tau_2$，不引入全序顶类型（即一般类型 $\tau$ **不能**隐式拓宽为 $\mathsf{Any}$）：

$$
\frac{}{\tau <: \tau}\;(\textsc{Sub-Refl})
\qquad
\frac{}{\mathsf{Never} <: \tau}\;(\textsc{Sub-Bottom})
\qquad
\frac{}{\mathsf{Numeric}(w) <: \mathsf{Number}}\;(\textsc{Sub-Num})
$$

$$
\frac{\tau_1 <: \tau_2}{\mathsf{List}\langle\tau_1\rangle <: \mathsf{List}\langle\tau_2\rangle}\;(\textsc{Sub-List})
\qquad
\frac{\tau_{k1} <: \tau_{k2} \quad \tau_{v1} <: \tau_{v2}}{\mathsf{Map}\langle\tau_{k1}, \tau_{v1}\rangle <: \mathsf{Map}\langle\tau_{k2}, \tau_{v2}\rangle}\;(\textsc{Sub-Map})
$$

$$
\frac{\forall i.\; \tau_i <: \sigma_i}{E\langle\overline{\tau}\rangle <: E\langle\overline{\sigma}\rangle}\;(\textsc{Sub-Enum})
\qquad
\frac{\forall i.\; \tau_i <: \sigma_i}{S\langle\overline{\tau}\rangle <: S\langle\overline{\sigma}\rangle}\;(\textsc{Sub-Struct})
$$

该偏序使空列表字面量 `[] : List<Never>`、`Option :none : Option<Never>` 以及单侧构造的 `Result :ok v : Result<T, Never>` 自然融入任意具体上下文，同时保持 `Ref<T>` 可变引用的不变性（Invariance：$\mathsf{Ref}\langle\tau_1\rangle <: \mathsf{Ref}\langle\tau_2\rangle \iff \tau_1 \equiv \tau_2$）。分支汇合运算 $\tau_1 \sqcup \tau_2$ 定义为偏序 $<:$ 上的最小上确界（Least Upper Bound）：当 $\tau_1 = \mathsf{Never}$ 时返回 $\tau_2$，当两侧属于同一代数/集合类型构造器时逐参数求上确界，不兼容的名义类型（如 `Number` 与 `String`）无上确界并产生静态类型错误。

### 1.3 核心项语法（Core Terms）

Typed Core 中的每个表达式节点显式携带其静态类型标注 $e^{\tau}$：

$$
\begin{aligned}
\text{Literal}\quad c &::= \mathsf{unit} \mid \mathsf{nil} \mid \mathsf{true} \mid \mathsf{false} \mid n \mid s \mid {:}t \mid \mathsf{buf} \\
\text{Pattern}\quad p &::= \_ \mid ({:}v\; x_1{:}\tau_1 \dots x_k{:}\tau_k) \\
\text{Expr}\quad e &::= c \mid x_i \mid g_{\mathsf{ns/def}} \mid \mathsf{let}\; x{:}\tau_x = e_1 \;\mathsf{in}\; \overline{e_2} \mid \mathsf{do}(\overline{e}) \\
&\;\mid\; \mathsf{if}\; e_c \;\mathsf{then}\; e_1 \;\mathsf{else}\; e_2 \mid \mathsf{match}_{E}\; e_s \;\mathsf{with}\; \overline{p_j \Rightarrow e_j} \\
&\;\mid\; \lambda(\overline{x_i{:}\tau_i}).\, \overline{e} \mid \mathsf{recur}(\overline{e}) \mid \mathsf{call}_{\mathsf{direct}}(g, \overline{e}) \mid \mathsf{call}_{\mathsf{proc}}(p_{\mathsf{builtin}}, \overline{e}) \mid \mathsf{call}_{\mathsf{dyn}}(e_f, \overline{e}) \\
&\;\mid\; \mathsf{struct\_new}_{S}(\overline{{:}f_i = e_i}) \mid \mathsf{field\_get}(e, {:}f) \mid \mathsf{field\_update}(e, \overline{{:}f_i = e_i}) \\
&\;\mid\; \mathsf{enum\_new}_{E}({:}v, \overline{e}) \mid \mathsf{list}_{\tau}(\overline{e}) \mid \mathsf{set}_{\tau}(\overline{e}) \mid \mathsf{map}_{\tau_k,\tau_v}(\overline{e_k \mapsto e_v}) \\
&\;\mid\; \mathsf{trait\_call}_{R,{:}m}(e_{\mathsf{recv}}, \overline{e}) \mid \mathsf{method\_call}_{{:}m}(e_{\mathsf{recv}}, \overline{e}) \\
&\;\mid\; \mathsf{dyn:box}_{R}(e) \mid \mathsf{any:box}_{\mathsf{rep}(\tau)}(e) \mid \mathsf{any:downcast}_{\mathsf{rep}(\tau)}(e) \mid \mathsf{reset!}(e_r, e_v)
\end{aligned}
$$

以下示例展示名义结构体、枚举模式匹配与不可变集合在静态核心中的组合用法：

```cirru
defstruct Metric (:name String) (:value Number)
defenum Sample (:ok Metric) (:skipped String)

let
    score-sample $ the (Fn Sample $ -> Number)
      fn (s)
        match s
          (:ok m) (:value m)
          (:skipped _reason) 0
    items $ []
      Sample :ok $ Metric :name |latency :value 42
      Sample :skipped |warmup
  assert= ([] 42 0) (map items score-sample)
```

---

## 2. 双向类型检查与两阶段泛型调用推断

前端类型检查采用 Dunfield-Krishnaswami 风格的双向类型判断，使顶层函数仅需声明 `:schema`，独立局部闭包使用 `the` 标注（两者均支持直接展开 `deftype` 定义的函数类型别名），函数体内的局部 `let` 绑定、高阶匿名回调、`match` 分支（含 `Option<Union>` 统一）、集合字面量（`[]` / `{}` / `#{}`）与泛型构造器即可通过期望类型传播获得确定性单态或受约束多态类型：

- **类型合成（Synthesis）** $\Gamma; \Sigma_{\mathsf{ret}} \vdash e \Rightarrow \tau$：从表达式 $e$ 自底向上唯一推导出类型 $\tau$（其中 $\Sigma_{\mathsf{ret}}$ 为当前尾递归上下文参数向量类型）。
- **类型检查（Checking）** $\Gamma; \Sigma_{\mathsf{ret}} \vdash e \Leftarrow \tau$：在已知期望类型 $\tau$ 的上下文中验证表达式 $e$。

### 2.1 核心双向推导规则

**包含规则（Subsumption）与字面量/局部变量合成**：

$$
\frac{x_i : \tau \in \Gamma}{\Gamma \vdash x_i \Rightarrow \tau}\;(\textsc{Syn-Var})
\qquad
\frac{\Gamma \vdash e \Rightarrow \tau_1 \quad \tau_1 <: \tau_2}{\Gamma \vdash e \Leftarrow \tau_2}\;(\textsc{Chk-Sub})
$$

**词法绑定、严格布尔条件分支与尾递归**：

$$
\frac{\Gamma \vdash e_1 \Rightarrow \tau_1 \quad \Gamma, x : \tau_1 \vdash e_2 \Rightarrow \tau_2}{\Gamma \vdash (\mathsf{let}\; x = e_1 \;\mathsf{in}\; e_2) \Rightarrow \tau_2}\;(\textsc{Syn-Let})
$$

$$
\frac{\Gamma \vdash e_c \Leftarrow \mathsf{Bool} \quad \Gamma \vdash e_1 \Rightarrow \tau_1 \quad \Gamma \vdash e_2 \Rightarrow \tau_2 \quad \tau = \tau_1 \sqcup \tau_2}{\Gamma \vdash (\mathsf{if}\; e_c \;\mathsf{then}\; e_1 \;\mathsf{else}\; e_2) \Rightarrow \tau}\;(\textsc{Syn-If})
$$

$$
\frac{\Sigma_{\mathsf{ret}} = (\sigma_1, \dots, \sigma_n) \quad \forall i \in \{1..n\}.\; \Gamma; \Sigma_{\mathsf{ret}} \vdash e_i \Leftarrow \sigma_i}{\Gamma; \Sigma_{\mathsf{ret}} \vdash \mathsf{recur}(e_1, \dots, e_n) \Rightarrow \mathsf{Never}}\;(\textsc{Syn-Recur})
$$

**上下文驱动的匿名函数检查与名义模式匹配**：

$$
\frac{\Gamma, x_1 : \tau_1, \dots, x_n : \tau_n \vdash e \Leftarrow \tau_r}{\Gamma \vdash (\lambda(x_1, \dots, x_n).\, e) \Leftarrow (\tau_1, \dots, \tau_n \to \tau_r)}\;(\textsc{Chk-Lam})
$$

$$
\frac{
  \Gamma \vdash e_s \Rightarrow E\langle\overline{\sigma}\rangle \quad
  \mathsf{exhaustive}(E, \overline{p_j}) \quad
  \forall j.\; \Gamma, \mathsf{bind}(p_j, E\langle\overline{\sigma}\rangle) \vdash e_j \Rightarrow \tau_j \quad
  \tau = \bigsqcup_j \tau_j
}{
  \Gamma \vdash (\mathsf{match}_{E}\; e_s \;\mathsf{with}\; \overline{p_j \Rightarrow e_j}) \Rightarrow \tau
}\;(\textsc{Syn-Match})
$$

**对象安全存在特征装箱与分发（`DynBox` / `TraitCall`）**：

特征 $R$ 满足对象安全谓词 $\mathsf{ObjectSafe}(R)$ 当且仅当 $R$ 及其可达父特征的所有方法签名将 `Self` 仅置于第 0 个接收者位置，不在其余参数位出现裸 `Self`（避免跨不同具体类型实例的二元分发失配）：

$$
\frac{\Gamma \vdash e \Rightarrow \tau \quad \vdash \tau : R \quad \mathsf{ObjectSafe}(R)}{\Gamma \vdash \mathsf{dyn:box}_{R}(e) \Rightarrow \mathsf{Dyn}\langle R \rangle}\;(\textsc{Syn-DynBox})
$$

### 2.2 两阶段顺序无关泛型调用脊柱（Two-Pass Generic Call Spine）

对于多态调用 $f(e_1, \dots, e_n)$，其中被调函数签名为 $\forall \overline{\alpha}.\; (\overline{\alpha : B}) \Rightarrow (\sigma_1, \dots, \sigma_n) \to \tau_{\mathsf{ret}}$，为使未写类型标注的回调参数（如 `map xs (fn (x) ...)` 或参数顺序对调的高阶调用）不依赖从左到右的脆弱顺序，双向检查执行两阶段求解：

1. **阶段一（具体实参证据收集）**：将实参下标划分为直接证据集 $I_{\mathsf{val}}$ 与延迟回调集 $I_{\mathsf{fn}}$（即实参为未完整标注的 $\lambda$ 且形参模板 $\sigma_j$ 的输入位含有未绑定泛型变量 $\alpha \in \overline{\alpha}$）。对所有 $i \in I_{\mathsf{val}}$ 执行 $\Gamma \vdash e_i \Rightarrow \tau_i$，并与 $\sigma_i$（以及外围期望返回类型上下文，若存在）合一得到部分替换 $\theta_1$。
2. **阶段二（上下文回调检查与约束消解）**：对所有 $j \in I_{\mathsf{fn}}$，将阶段一求得的输入类型推入回调形参模板 $\theta_1(\sigma_j)$，以检查模式核验回调体并收集回调返回类型，扩展替换为完整单态或外层刚性替换 $\theta_2 \supseteq \theta_1$；最后核验所有 `:where` 特征约束 $\vdash \theta_2(\alpha) : B$，合成调用结果类型 $\theta_2(\tau_{\mathsf{ret}})$。

$$
\frac{
  \begin{array}{c}
  f : \forall \overline{\alpha}.\, (\overline{\alpha : B}) \Rightarrow (\sigma_1, \dots, \sigma_n) \to \tau_{\mathsf{ret}} \in \Gamma \\
  \forall i \in I_{\mathsf{val}}.\; (\Gamma \vdash e_i \Rightarrow \tau_i \;\land\; \tau_i \lesssim_{\theta_1} \sigma_i) \qquad
  \forall j \in I_{\mathsf{fn}}.\; (\Gamma \vdash e_j \Leftarrow \theta_1^{\mathsf{in}}(\sigma_j) \;\leadsto\; \theta_2) \\
  \forall i \in \{1..n\}.\; \Gamma \vdash e_i \Leftarrow \theta_2(\sigma_i) \qquad
  \forall (\alpha : B).\; \vdash \theta_2(\alpha) : \theta_2(B)
  \end{array}
}{
  \Gamma \vdash f(e_1, \dots, e_n) \Rightarrow \theta_2(\tau_{\mathsf{ret}})
}\;(\textsc{Syn-App-TwoPass})
$$

以下可执行片段验证两阶段推断下的未标注匿名回调与链式泛型变换：

```cirru
let
    nums $ [] 1 2 3 4
    doubled $ map nums $ fn (x) (&* x 2)
    total $ foldl doubled 0 $ fn (acc item) (&+ acc item)
  assert= ([] 2 4 6 8) doubled
  assert= 20 total
```

---

## 3. 封闭存在类型 `Any`（Closed Existential `Any`）

当程序需要在单态集合或插件注册表中存放异构闭合值时，Typed Core 采用 Abadi, Cardelli, Pierce & Plotkin 封闭存在类型模型，将 `Any` 精确刻画为携带编译期规范类型表示（`TypeRep`）与具体值载荷的受控存在包：

$$
\mathsf{Any} \;\cong\; \exists \alpha : \mathsf{Typeable}.\; \bigl(\mathsf{TypeRep}\langle\alpha\rangle \times \alpha\bigr)
$$

### 3.1 编译期单态可表示约束（$\vdash \tau : \mathsf{Typeable}$）

仅当类型 $\tau$ 为**闭合单态核心类型**时满足 $\vdash \tau : \mathsf{Typeable}$，编译器为其生成跨后端一致的规范化文本键 $\mathsf{key}(\tau)$ 与确定性 64 位 FNV-1a 指纹 $\mathsf{hash}(\tau)$：

- 允许：基础标量与容器（如 `Number`、`String`、`List<Number>`、`Map<Tag, String>`）、已闭合实例化的名义 `Struct`/`Enum`（如 `Option<Number>`、`Result<User, String>`）、闭合函数签名与对象安全 `(Dyn Trait)`。
- 拒绝：未绑定泛型变量 $\alpha$、含底类型占位符的不完整容器（如 `List<Never>`、`Option<Never>`）、开放家族（`AnyFn`/`AnyStruct`）及任何 `Dynamic`。

### 3.2 引入、消除与求值归约公理

`Any` 无任何隐式子类型引入或消除，仅允许通过 `any:box` 显式打包、通过 `any:downcast` 安全拆包为 `Option<T>`：

$$
\frac{\Gamma \vdash e \Rightarrow \tau \quad \vdash \tau : \mathsf{Typeable}}{\Gamma \vdash \mathsf{any:box}_{\mathsf{rep}(\tau)}(e) \Rightarrow \mathsf{Any}}\;(\textsc{T-AnyBox})
\qquad
\frac{\Gamma \vdash e \Rightarrow \mathsf{Any} \quad \vdash \tau : \mathsf{Typeable}}{\Gamma \vdash \mathsf{any:downcast}_{\mathsf{rep}(\tau)}(e) \Rightarrow \mathsf{Option}\langle\tau\rangle}\;(\textsc{T-AnyDowncast})
$$

操作语义归约保证完全的类型安全（无异常抛出、无未定义强转）：

$$
\begin{aligned}
\mathsf{any:downcast}_{\mathsf{rep}(\tau)}\bigl(\mathsf{any:box}_{\mathsf{rep}(\tau)}(v)\bigr) &\;\longrightarrow\; \mathsf{Option::Some}(v) \\
\mathsf{any:downcast}_{\mathsf{rep}(\tau_2)}\bigl(\mathsf{any:box}_{\mathsf{rep}(\tau_1)}(v)\bigr) &\;\longrightarrow\; \mathsf{Option::None} \qquad \bigl(\mathsf{rep}(\tau_1) \neq \mathsf{rep}(\tau_2)\bigr)
\end{aligned}
$$

可执行验证示例：

```cirru
let
    boxed-num $ any:box 2026
    boxed-list $ any:box $ [] |calcit |core
    read-num $ the (Fn Any $ -> Number)
      fn (slot)
        match (any:downcast slot Number)
          (:some n) n
          (:none) -1
  assert= 2026 $ read-num boxed-num
  assert= -1 $ read-num boxed-list
  assert=
    Some $ [] |calcit |core
    any:downcast boxed-list $ List String
```

---

## 4. 多语言外部块边界与归责隔离（Foreign Lump Boundary & Blame）

针对 JavaScript、WASI Component 与 Native C ABI 等异构宿主互操作，Typed Core 遵循 Matthews & Findler 多语言块嵌入（Lump Embedding）与 Wadler & Findler 归责定理（Blame Theorem）：

### 4.1 不透明宿主块 $\mathsf{Foreign}\langle H \rangle$

外部宿主值（如 `JsObject`、`JsString`、`JsCallable`、`ReadableByteStream`、`FfiResource`）在 Typed Core 中仅作为不透明类型构造器 $\mathsf{Foreign}\langle H \rangle$ 存在：

1. **核心不可直接解构**：$\mathsf{Foreign}\langle H \rangle$ 不实现名义字段投影、模式匹配或隐式算术/集合运算；任何接触特定宿主域的函数必须在签名 `:features` 中显式声明对应能力（如 `:js-ffi`）。
2. **显式受检边界契约**：从宿主块或外部序列化字节进入核心类型 $\tau$，必须调用具备归责标签 $\ell$ 的受检转换契约 $\mathsf{import\_checked}^{\ell}_{H \to \tau}$：

$$
\frac{\Gamma \vdash e \Rightarrow \mathsf{Foreign}\langle H \rangle \quad \vdash \tau : \mathsf{BoundaryTarget}(H)}{\Gamma \vdash \mathsf{import\_checked}^{\ell}_{H \to \tau}(e) \Rightarrow \mathsf{Result}\langle\tau, \mathsf{BoundaryError}\rangle \;\text{or}\; \mathsf{Option}\langle\tau\rangle}\;(\textsc{T-Foreign-Import})
$$

### 4.2 核心免疫性保证（Core Immunity Guarantee）

令 $+b$ 表示宿主提供方责任，$-b$ 表示核心调用方责任：

- 当外部输入在边界原语（如 `json:parse`、`edn:parse`、`try-parse-cirru-edn-as`、`try-decode-map-as` 或受检 JS 宿主转换）处不符合目标模式 $\tau$ 时，边界立即截获不匹配并归责于 $+b$，以纯代数枚举值 `Option::None` 或 `Result::Err(err)` 返回，不向核心注入伪造类型的损坏值。
- **核心免疫性定理**：对任意通过 Core Lint 核验的闭合核心表达式 $\emptyset \vdash e \Rightarrow \tau$，只要其中所有边界契约满足返回类型签名，内部核心归约步 $e \longrightarrow e'$ 满足类型保持（$\emptyset \vdash e' \Rightarrow \tau'$ 且 $\tau' <: \tau$），绝不在核心表达式内部产生动态类型失配。

受检协议解码示例：

```cirru
let
    ok-data $ try-parse-cirru-edn-as "|[] 10 20 30" $ List Number
    bad-data $ try-parse-cirru-edn-as "|[] 10 :oops 30" $ List Number
    json-parsed $ json:parse "|{\"status\":200}"
  assert=
    Result :ok $ [] 10 20 30
    , ok-data
  assert= true $ .err? bad-data
  assert= true $ .ok? json-parsed
```

---

## 5. Perceus 线性引用计数与原地复用守恒律

在通过类型核验的 `TypedProgram` 之上，`perceus_rc` 阶段将其降级为显式携带所有权指令（`Dup`、`Drop`、`DropReuse`、`ReuseAlloc`）的 `PerceusProgram`，无需用户编写生命周期标注即可在唯一 WASM/WASI 后端（Perceus RC，已完成 100% core 测试集对齐并移除旧版 `emit_wasm` / `--legacy-wasm`）上实现无 GC 暂停的确定性回收。

为保证无循环收集器的线性内存不发生引用环泄漏，Perceus WASM/WASI 目标与 `--static-core` 模式对 `Ref<T>` 强制执行无环 `RefSafe` 校验（`E_SCHEMA_DEF_MISMATCH`），拒绝在 `Ref` 中存放嵌套 `Ref`、闭包、`Any`、`(Dyn Trait)` 或含此类字段的名义类型；具备宿主追踪式 GC 的默认 Native 与 Browser JS 目标则允许具体 `Ref<T>` 直接持有闭包、`Any` 或 `(Dyn Trait)`。

### 5.1 引用计数守恒方程（Ownership Conservation Law）

对任意所有权分类为 $\kappa(\tau) = \mathsf{HeapManaged}$ 的局部绑定 $x : \tau$（由函数形参、闭包捕获、`let` 绑定或 `match` 变体载荷引入，初始拥有 $1$ 份所有权引用），沿函数体内任意不发散（非 `recur` / `Never`）的完整求值迹 $\pi$，引用计数操作严格满足线性守恒律：

$$
1 + \#_{\pi}\mathsf{Dup}(x) \;=\; \#_{\pi}\mathsf{Consumed}(x) + \#_{\pi}\mathsf{Drop}(x) + \#_{\pi}\mathsf{DropReuse}(x)
$$

同时满足以下三条静态不变量：

1. **标量零开销律**：若 $\kappa(\tau) = \mathsf{UnboxedScalar}$，则 $\#_{\pi}\mathsf{Dup}(x) = \#_{\pi}\mathsf{Drop}(x) = \#_{\pi}\mathsf{DropReuse}(x) = 0$。
2. **前缀正性（禁止释放后使用与双重释放）**：在求值迹 $\pi$ 的任意前缀步 $t$ 上，剩余活跃引用数满足：
   $$\mathsf{rc}_t(x) \;=\; 1 + \#_{\pi_{\le t}}\mathsf{Dup}(x) - \#_{\pi_{\le t}}\mathsf{Consumed}(x) - \#_{\pi_{\le t}}\mathsf{Drop}(x) - \#_{\pi_{\le t}}\mathsf{DropReuse}(x) \;\ge\; 0$$
   且每次消耗性读取、`Drop` 或 `DropReuse` 发生前必有 $\mathsf{rc}_{t^-}(x) \ge 1$；作用域退出或尾调用 `recur` 跳转点必有 $\mathsf{rc}_{\mathsf{exit}}(x) = 0$。
3. **分支平衡律（Branch Balance）**：在 `if` 与 `match` 的所有非发散分支出口处，外层局部变量的剩余所有权多重集 $\Omega$ 必须完全一致（即 $\Omega_1 = \Omega_2 = \dots = \Omega_k$）；仅在部分分支中使用的变量会在不活跃分支入口自动插入补偿性 `Drop`。

### 5.2 原地复用令牌线性配对（In-Place Reuse Conservation）

当名义结构体字段更新（`&struct:assoc` / `&struct:with`）或枚举 `match` 分支重建与最后一次使用的局部变量 $x$ 具有兼容内存布局 $L$ 时，编译器成对插入 `DropReuse(x, r)` 与 `ReuseAlloc(r, L, ...)`。设 $\Delta$ 为当前活跃的线性复用令牌集合：

$$
\frac{\Omega(x) \ge 1 \quad \kappa(\tau_x) = \mathsf{HeapManaged} \quad r \notin \Delta \quad \Omega[x \mapsto \Omega(x)-1];\, \Delta \cup \{r\} \vdash e \Rightarrow \tau \dashv \Omega';\, \Delta'}{\Omega;\, \Delta \vdash \mathsf{DropReuse}(x{:}\tau_x, r,\, e) \Rightarrow \tau \dashv \Omega';\, \Delta'}\;(\textsc{P-DropReuse})
$$

$$
\frac{r \in \Delta \quad \Omega;\, \Delta \setminus \{r\} \vdash \overline{e_i} \dashv \Omega';\, \Delta'}{\Omega;\, \Delta \vdash \mathsf{ReuseAlloc}(r, L, \overline{e_i}) \Rightarrow \tau_L \dashv \Omega';\, \Delta'}\;(\textsc{P-ReuseAlloc})
$$

运行时语义保持纯函数式观测等价（Observational Equivalence）：当动态引用计数 $\mathrm{rc}(x) = 1$ 时，`DropReuse` 直接回收旧槽位地址供 `ReuseAlloc` 原地覆写（零堆分配）；当 $\mathrm{rc}(x) > 1$ 时，`DropReuse` 将旧对象引用计数减 $1$ 并传入空令牌，`ReuseAlloc` 自动回退为新分配，外部共享持有者观察到的旧值保持不可变。

---

## 6. 双层机械化核验器（Core Lint 与 Perceus Verifier）

为防止前端类型推导、宏展开或所有权降级引入编译器内部不一致，Calcit 采用独立于前端 `preprocess` 缓存的双层机械化核验流水线：

```mermaid
flowchart LR
  S["Cirru Snapshot 与编译期宏展开"] --> P["双向类型检查 (preprocess)"]
  P --> T["TypedProgram (Typed Core IR)"]
  T --> L["Gate 1: Core Lint (verify_typed_ir)"]
  L --> R["Perceus 降级 (lower_perceus_program)"]
  R --> V["Gate 2: Perceus Verifier (verify_perceus_program)"]
  V --> B["Native / JS / WASM 后端代码生成"]
```

两层核验器各自独立校验的不变量如下：

| 核验层级 | 入口函数与模块 | 机械化校验不变量 |
| --- | --- | --- |
| **Gate 1：Core Lint 类型核验器** | `calcit_core::typed_ir_lint::verify_typed_ir` | 不读取前端 `preprocess` 缓存，仅凭 `TypedProgram` 自身定义与内建核心签名自底向上重算每个表达式类型：验证零 `Dynamic` / `Opaque` 混入、词法局部变量作用域完备、`If` 条件为 `Bool` 且分支存在上确界、`Match` 变体归属/载荷绑定数与分支类型一致、名义 `Struct`/`Enum` 构造与字段读写类型匹配、`CallDirect`/`CallProc`/`CallMethod`/`TraitCall` 实参数量与泛型替换一致、`DynBox` 特征实现证据完备，以及 `AnyBox` 单态可表示与 `AnyDowncast` 必返回 `Option<T>` |
| **Gate 2：Perceus 所有权核验器** | `calcit_core::perceus_rc::verify_perceus_program` | 在 `PerceusProgram` 上静态遍历所有控制流路径：验证标量零 `Dup`/`Drop`/`DropReuse`、无释放后使用（Use-After-Drop）、无双重释放（Double-Drop）、无堆局部变量或线性 `ReuseToken` 泄漏、`recur` 尾跳前活跃堆引用归零，以及所有 `If`/`Match` 分支出口所有权状态严格平衡 |

### 命令行核验入口

使用 `calcit analyze typed-ir` 可对项目或指定命名空间同时运行静态核心审计、Core Lint 类型核验与 Perceus 所有权核验：

```bash
# 面向人阅读的完整报告，并在存在任何静态违规时以非零状态码阻断 CI
calcit calcit.cirru analyze typed-ir --strict

# 仅核验指定命名空间并输出 Cirru EDN 结构化报告
calcit calcit.cirru analyze typed-ir --ns app.main --strict --format edn

# 输出与 EDN 语义等价的 JSON 兼容报告
calcit calcit.cirru analyze typed-ir --ns app.main --strict --format json

# Native Typed Core IR 严格验证（或通过环境变量 CALCIT_NATIVE_TYPED_IR=1 启用）
calcit calcit.cirru --strict-typed-ir
```

跨后端（Native / JS / WASM）验证预期运行时 trap 行为时，在 definition `:tests` 中使用 `:expect-trap` 断言，保持与核心测试集一致的校验边界。

---

## 限制

- `TypedProgram` 核验按闭合命名空间快照运行，运行时 `eval` 与未消除的 `quote` 宏期节点不属于 Typed Core 语法。
- 线性内存 Perceus 原地复用目前针对名义 `Struct` 字段更新与 `Match` 分支名义 `Struct`/`Enum` 重建生成复用令牌，持久化集合内部节点仍按引用计数共享与释放。
- 数值宽度精化类型（`Int8`..`UInt64`、`Float32`、`Float64`）在核心求值中共享 `Number` 标量表示，跨 WASM Component 边界时按受检范围契约收窄。
