# Strict nil migration / strict nil 迁移

Calcit 的默认严格诊断把隐式缺失值视为编译错误；0.41.0 删除了 `--compat-types`，0.52.0 删除了多余的 `--strict-types`，
不再提供切换诊断严格度的开关；使用 `--check-only` 即可运行默认的严格检查。

## Diagnostics / 诊断

| Code | Rejected form | Migration |
| --- | --- | --- |
| `E_LEGACY_OPTIONAL_PARAM` | `defn f (required ? optional) ...` 或等价 `fn` | 移除 `?`，把末尾参数声明成 `Option<T>`；省略实参时自动插入 `Option :none`，显式调用处写 `Option :some value` / `Option :none`。 |
| `E_PARTIAL_STRUCT_NIL_FILL` | `%{}? Struct ...` 与 `&%{}? Struct ...` | 用 `%{}` 显式提供全部字段。真正可缺失的字段声明为 `Option<T>` 并提供 `Option :none`；不要自动猜测业务默认值。 |
| `E_NIL_FOR_UNIT` | A function declared to return `Unit` whose returned expression has static type `Nil`, including legacy `;nil` | Return `&unit`, or end the body with an effect that already returns `Unit`. Intermediate nil values are not treated as the function return. |
| `map-kv` / `.map-kv` (removed in 0.41.0) | Legacy Map transform whose pair and nil/enum drop protocol could not prove output key/value types; it is no longer in calcit.core | Use `filter-map-kv` with `MapEntryDecision :keep key value` or `MapEntryDecision :drop` when the result remains a Map or entries may be dropped. Use `map-list-kv` for `Fn(K,V)->U` collection into `List<U>`. |
| `E_IMPLICIT_NIL_BRANCH` / `W_IMPLICIT_NIL_BRANCH` | An `if` / `when` without an else branch, or a branch joining `nil` with a concrete value, used as a call or method argument, as a `let` initializer, or as the end of a function whose return is declared with a concrete type (including `-> Unit` when the taken branch yields a non-`Unit`/`Never` value). Strict mode rejects it (`W_IMPLICIT_NIL_BRANCH` only appears inside internal migration/analysis tools when strict checking is paused). Since 0.33.0 a `let` initializer is rejected too, because the join has no Calcit type once `Optional<T>` is removed. The branch infers an internal nil join `T?` that no schema can spell | Return `Option :some value` / `Option :none` (wrap an explicit `nil` join such as `if c v nil` with `nil->option`) or add an explicit else value. Because an else-less `if` / `when` yields `&unit` (not `nil`), wrapping one with `nil->option` or passing it to `JsNullish<T>` is rejected too. Statement-position branches, `-> Unit` tail branches whose taken branch already returns `Unit` or `Never` (such as `(if flag (println ...))`), `nil->option` / `JsNullish` sites given an explicit `nil` join, `Dynamic` returns and `calcit.core` are not reported. A branch written wholly by a macro (the `if` and its operands all come from the macro body) is skipped, but a library macro that wraps the caller's form in an else-less `if` (e.g. `defmacro maybe (c x) (quasiquote (if ~c ~x))` used as `str \|x (maybe flag \|b)`) is reported at the call site; give the macro an explicit `nil` branch (`if ~c ~x nil`) and wrap with `nil->option` (e.g. `.unwrap-or`), return `Option`, or add an else value. `case` / `cond` without a default raise on no match and never yield nil. |
| `E_LEGACY_OPTIONAL_TYPE` | The Snapshot still spells legacy `Optional<T>` (`'Optional`, `calcit.core/Optional`, `(:: 'Optional T)` or an `:optional` field head) in a schema, `defstruct` field, `defenum` payload, local `hint-fn`, `assert-type` / `unsafe-coerce` target or decoder target. `Optional<T>` was removed in 0.33.0, so loading fails before any check, run, edit or format; the message lists up to 20 positions with their definition path, only the first one inside each schema or code form, so reload after fixing them to find the rest. It replaces `E_LEGACY_OPTIONAL_SCHEMA` / `W_LEGACY_OPTIONAL_SCHEMA` and `W_LEGACY_OPTIONAL_TYPE` from 0.31–0.32 | Use `Option<T>` for Calcit absence (wrap an existing nil with `nil->option`), `JsNullish<T>` only at JS FFI boundaries, `Result<T,E>` for failures, or `Unit` for effects. `calcit fix` does not rewrite schemas. A 0.33.0 binary cannot load the Snapshot, so edit it with a 0.32.x `calcit` first. See [upgrade.md](upgrade.md#033-删除-optional-公共-schema-与旧-optional-类型) for the locate-and-migrate steps. |

The runtime `nil` value, Cirru EDN nil, and explicit untyped/FFI boundaries are
not removed. The strict errors only close constructs that silently manufacture
nil inside typed code.

运行时 `nil`、Cirru EDN nil 以及明确的 untyped/FFI 边界不会删除；上述错误只阻断
typed code 中静默制造 nil 的语法。

`E_NIL_CALLBACK_SENTINEL` was removed in 0.41.0 together with `map-kv`, the
only call whose callback could use nil as a drop sentinel; `filter-map-kv`
callbacks return `MapEntryDecision :drop` instead.

`E_NIL_CALLBACK_SENTINEL` 已在 0.41.0 随 `map-kv` 一起删除；它只检查 `map-kv`
回调用 nil 丢弃条目的写法，`filter-map-kv` 的回调改用 `MapEntryDecision :drop`。

## Ecosystem audit / 生态审计

删除旧入口前，按 [upgrade.md 的退场条件](upgrade.md#兼容入口的退场节奏) 对下游默认分支重新普查。

Run the audit from a Calcit checkout with clean consumer worktrees:

```bash
cargo build --bin calcit
node scripts/check-strict-nil-ecosystem.mjs \
  --calcit target/debug/calcit \
  --project respo=/path/to/respo.calcit \
  --project gen-code=/path/to/gen-code
```

The script emits revisions, remotes, clean-worktree state, raw source candidate
counts, project-only and dependency-inclusive nil summaries, and the first
whole-strict diagnostic as JSON. A dependency load warning, malformed analyzer
output, or missing repository is a hard failure, preventing an empty program
from being reported as a zero-hit success. Raw candidates still require the
context review above; generated artifacts, documentation, and quoted examples
must not be counted as executable migrations without inspection.
