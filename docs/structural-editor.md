---
title: "Structural Editor"
summary: "Cirru 结构化语法树背景说明与向 CLI / Agent 原子编辑工作流的演进"
scope: "core"
kind: "reference"
category: "tools"
aliases:
  - "calcit editor"
  - "tree editor"
  - "deprecated editor"
  - "structural editing"
id: core/structural-editor
---

# 结构化编辑演进说明 (Structural Editor)

> **演进提示**：图形化 Web 结构编辑器（[Calcit Editor](https://github.com/calcit-lang/editor)）已不再作为推荐日常工作流。当前开发与 AI Agent 协作统一采用**命令行原子语法树接口（`calcit query` / `calcit edit` / `calcit tree`）**配合静态类型检查。

## 为什么保留 `calcit.cirru` 树形 Snapshot

`calcit.cirru` 直接以 Cirru EDN 保存整个项目的命名空间、定义 AST、函数 `:schema`、内联 `:examples` 与 `:ffi` 元数据，使工具链无需反复文本解析即可按路径精确定位与事务性修改任意定义：

```cirru.edn
{} (:package |app) (:version |0.1.0)
  :entries $ {}
    :default $ {} (:mode :native) (:init-fn |app.main/main!) (:reload-fn |app.main/reload!)
      :modules $ []
  :files $ {}
    |app.main $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |)
        :code $ quote (ns app.main)
        :examples $ []
        :schema nil
      :defs $ {}
        |main! $ %{} :CodeEntry (:doc |)
          :code $ quote
            defn main! () (println |ok)
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
```

现行推荐编辑命令详见 [CLI AST 结构化编辑](run/edit-tree.md) 与 [查询定义](run/query.md)。
