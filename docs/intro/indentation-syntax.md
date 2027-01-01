---
title: "Indentation-based Syntax"
summary: "Cirru 缩进语法与 calcit.cirru Snapshot 存储结构快速对照"
scope: "core"
kind: "reference"
category: "syntax"
aliases:
  - "indentation syntax"
  - "indentation based syntax"
  - "calcit.cirru"
  - "calcit cirru"
  - "cirru edn"
entry_for:
  - "calcit.cirru"
---

# Cirru 缩进语法与 Snapshot 结构

Calcit 使用 2 空格缩进的 Cirru 语法直接表达语法树，项目源码以结构化 Cirru EDN Snapshot 存储在 `calcit.cirru` 中。完整规则见 [Cirru 语法要点](../cirru-syntax.md)。

## 缩进、`$` 与 `,` 对照

```cirru
let
    fibo $ the (Fn Number $ -> Number)
      fn (n)
        loop
            i n
            a 0
            b 1
          if (<= i 0) a $ recur (&- i 1) b $ &+ a b
  assert= 55 $ fibo 10
```

- **2 空格缩进**：每一行默认构成一个子列表调用。
- **`$` 右折叠**：把同行的右侧整体折叠为单个子表达式，如 `assert= 55 $ fibo 10` 等价于 `assert= 55 (fibo 10)`。
- **`,` 拼接叶子**：在缩进行首写 `, a` 表示返回变量 `a` 本身，而不是零参调用 `(a)`。
- **`|` 字符串前缀**：`|hello` 表示字符串，含空格写 `"|hello world"`；不带 `|` 的 `hello` 是符号。

## `calcit.cirru` Snapshot 结构示例

`calcit.cirru` 保存包配置、多入口（`:entries`）及各命名空间的 `CodeEntry`（含 `:schema`、`:code`、`:examples`、`:tests`）：

```cirru.edn
{} (:package |app)
  :entries $ {}
    :default $ {} (:mode :native) (:init-fn 'app.main/main!) (:reload-fn 'app.main/reload!)
      :modules $ []
    :browser $ {} (:mode :js) (:target :browser) (:init-fn 'app.web/main!) (:reload-fn 'app.web/reload!)
      :modules $ [] |respo.calcit/
  :files $ {}
    |app.main $ %{} :FileEntry
      :ns $ %{} :NsEntry (:doc |)
        :code $ quote $ ns app.main
      :defs $ {}
        |main! $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> Unit) (:features :io)
          :code $ quote
            defn main! ()
              println "|Hello Calcit"
          :examples $ []
```

## 结构化查看与校验命令

不要直接手工拼改 `calcit.cirru` 文本，统一通过 CLI 操作：

```bash
calcit cirru parse -e --validate 'assert= 3 $ &+ 1 2'
calcit query defs app.main --signatures
calcit edit def app.main/add --input-format cirru --code 'quote $ defn add (a b) (&+ a b)'
calcit --check-only
```
