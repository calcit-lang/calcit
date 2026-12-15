---
title: "Common Patterns"
summary: "实用编程模式：集合管道、Option/Result 错误处理、嵌套 Map 更新、字符串处理、Ref 显式状态更新与文件 I/O"
scope: "core"
kind: "guide"
category: "features"
aliases:
  - "common recipes"
  - "pattern examples"
  - "common tasks"
  - "常见模式"
---

# 常见编程模式 (Common Patterns)

本页汇总日常业务开发中高频使用的纯函数数据管道、错误处理、Ref 显式状态更新与受检 I/O 代码模板。

## 1. 集合流水线、分组与提前终止（`fold-while`）

```cirru
let
    even-squares $ -> (range 10)
      .filter $ fn (n)
        = 0 $ &number:rem n 2
      .map $ fn (n) (&* n n)
    by-len $ group-by ([] |go |rust |js |calcit)
      fn (w) (w .len)
    first-over-50 $ fold-while (range 20) 0 $ fn (acc x)
      let
          next $ &+ acc x
        if (> next 50) (ControlFlow :break next) (ControlFlow :continue next)
  assert= ([] 0 4 16 36 64) even-squares
  assert= ([] |go |js)
    .unwrap-or (by-len .get 2) ([])
  assert= 55 first-over-50
```

## 2. `Result` 与 `Option` 组合校验

用 `Option` 表达可选查找，用 `Result` 表达带原因的业务校验失败，配合 `if-let`、`when-let`、`.and-then` 与 `match` 保持零异常控制流：

```cirru
defstruct User (:id String) (:age Number)

let
    find-adult-age $ fn (users target-id)
      hint-fn $ Fn (List User) String $ -> (Result Number String)
      match
        find users $ fn (u)
          = (:id u) target-id
        (:some u)
          if
            >= (:age u) 18
            Result :ok $ :age u
            Result :err |underage
        (:none) (Result :err |user-not-found)
    roster $ [] (User :id |u1 :age 24) (User :id |u2 :age 15)
  assert= (Result :ok 24) (find-adult-age roster |u1)
  assert= (Result :err |underage) (find-adult-age roster |u2)
  assert= (Result :err |user-not-found) (find-adult-age roster |u9)
```

## 3. 嵌套 `Map` 更新与 `Option` 值过滤

固定字段数据优先使用名义 `defstruct` + `.with`；嵌套 `Map` 更新使用显式 `.get` + `.assoc`（动态深路径门面 `get-in`/`assoc-in`/`update-in`/`dissoc-in` 已于 `0.64.0` 弃用）：

```cirru
let
    doc $ {} $ :metrics
      {} $ :hits 10
    metrics $ .unwrap-or (doc .get :metrics) ({})
    hits $ .unwrap-or (metrics .get :hits) 0
    doc2 $ doc .assoc :metrics
      metrics .assoc :hits (&+ hits 5)
    raw-opts $ assert-type
      {}
        :a $ Some 1
        :b None
        :c $ Some 3
      Map Tag $ Option Number
    compact-opts $ filter-map-kv raw-opts $ fn (k v)
      match v
        (:some n) (MapEntryDecision :keep k n)
        (:none) (MapEntryDecision :drop)
  assert= (Some 15)
    (doc2 .get :metrics) .and-then $ fn (m) (m .get :hits)
  assert=
    {} (:a 1) (:c 3)
    , compact-opts
```

## 4. 字符串切分、搜索与安全数值解析

```cirru
let
    parts $ .split |host:8080:tls |:
    lines $ split-lines "|line-1\nline-2"
    pos $ |hello-calcit .find-index |calcit
    num-res $ |3.14 .parse-float
  assert= ([] |host |8080 |tls) parts
  assert= 2 $ lines .len
  assert= (Some 6) pos
  assert= (Result :ok 3.14) num-res
```

## 5. `Ref` 局部状态与显式更新记录

`Ref<T>` 通过 `deref`（或 `@`）读取、通过 `reset!` / `swap!` 更新；需要同步记录变更历史时，使用显式更新函数完成状态写入与投影：

```cirru
let
    counter $ ref 0
    history $ ref $ assert-type ([]) (List Number)
    update-counter! $ fn (next)
      hint-fn $ Fn Number (-> Unit)
      reset! counter next
      swap! history $ fn (xs) (xs .append next)
      , &unit
  update-counter! $ inc (deref counter)
  update-counter! 10
  swap! counter inc
  assert= 11 $ deref counter
  assert= ([] 1 10) (deref history)
```

## 6. 尾递归循环（`loop` / `recur`）与数值截断（`clamp`）

```cirru
let
    fib $ fn (n)
      hint-fn $ Fn Number $ -> Number
      loop
          a 0
          b 1
          rem n
        if (<= rem 0) a $ recur b (&+ a b) (&- rem 1)
    clamp $ fn (x lo hi)
      hint-fn $ Fn Number Number Number $ -> Number
      -> x (&max lo) (&min hi)
  assert= 55 $ fib 10
  assert= 100 $ clamp 240 0 100
```

## 7. 受检文件读写（`FsPath`）

`fs:path` 构造名义 `FsPath`；`.read-text`、`.write-text!`、`.read-dir`、`.walk-dir` 统一返回 `Result`（标记 `:io` 效应）：

```cirru.no-run
let
    target $ fs:path |tmp/note.txt
  .and-then (target .write-text! "|hello\n")
    fn (_u) (target .read-text)
```

## 限制

- `FsPath` 文本读写在 Native、Node JS 与 WASI 0.3 Command（preopen 目录内上限 4 MiB）均受支持；浏览器 JS 不提供文件系统目录遍历。
