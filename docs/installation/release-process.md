# 发布流程

本文是维护者发布 Calcit CLI 与 `@calcit/procs` 的完整步骤。硬性规则摘要在仓库根目录的 `AGENTS.md`；部分上传失败后的处理见[恢复未完成的发布](release-recovery.md)。

## 版本号

先核对最近一次正式发布，再按改动范围选择下一个版本。例如，从 `0.54.0` 发补丁版用 `0.54.1`，发下一个 minor 版用 `0.55.0`。同一发行物可以包含多个里程碑的成果，在 Release notes 中分别列出即可。

里程碑上的版本号是规划标签。如果希望从 `0.54.0` 直接发 `0.57.0`，应在修改版本文件前向维护者说明会跳过 `0.55.0` 和 `0.56.0`，给出理由并取得明确确认。一般性的发版授权只覆盖顺序递增。

`Cargo.toml` 的 `[workspace.package].version`、`[workspace.dependencies]` 中内部子 crate 的精确版本约束（`calcit-core`、`calcit-js`、`calcit-wasm`、`calcit-cli` 均为 `= "<version>"`），以及 `package.json` 的 `version` 字段必须一致，缺一会导致 crates.io 或 npm 发布不一致。修改后执行 `cargo update --workspace` 更新 `Cargo.lock`。

发布前通过 `cargo publish --workspace --dry-run --locked` 预演全部 5 个 crate 的打包与本地构建；`publish.yaml` 会按拓扑顺序逐个发布到 crates.io 并等待索引可见后再继续下游 crate：`calcit-core` -> `calcit-js`、`calcit-wasm`、`calcit-cli` -> `calcit`。

## 步骤

1. **先合并功能改动到 main**：功能分支推送后等待 GitHub Actions 全绿，再通过 PR 合并到 `main`。
2. **升级版本**：版本号可以直接在已验证的 `main` 上更新，不需要单独的 PR。这个例外只允许改动 `Cargo.toml`、`package.json` 的版本字段，以及仅由版本变化产生的 lockfile metadata。执行 `cargo update --workspace` 后检查 diff；依赖集合、依赖版本或其他字段有变化时，改用普通分支和 PR。提交信息为 `chore: release <version>`，然后推送 `main`。
   普通 PR 与 main push 的 Test 只跑轻量检查。发版 PR 用 `release/<version>` 分支名（或 `chore: release <version>` 标题）触发全量检查。直接推送到 main 的版本提交会在 main 上自动跑全量；release PR 合并后 tree 不变时，main 上保持轻量（见 `scripts/ci-plan.mjs`）。
3. **等待 main 验证**：release PR 合并或版本提交推送后，拉取最新 `main`，把当前 commit 记为 `VERIFIED_SHA`，确认目标 tag 尚不存在，再按该 SHA 查询每个 required workflow。所有 required runs 都必须是 `completed/success`；失败、缺失或仍在运行时不得打 tag。
4. **从 main 打 tag 并发布**：验证成功后，在已同步的 `main` 上创建并推送不带 `v` 前缀的 annotated tag。推送前确认 tag peel 后的 commit 恰好等于 `VERIFIED_SHA`，随后创建 GitHub Release。Release 会触发 `publish.yaml`，自动发布到 crates.io 和 npm。
5. **确认发布成功**：轮询 GitHub Actions 直到 publish workflow 成功，并在 crates.io 与 npm 上确认新版本可见、版本号一致。部分上传后失败时，先修复具体故障，再按[发布恢复](release-recovery.md)从同一 workflow 恢复原 tag；不要移动 tag，也不要用重跑代替诊断。
6. **发布 milestone 成果长文**：每个 milestone 收尾时，在 GitHub Discussions 发布一篇中文长篇成果文章，见下文。

```bash
# 版本号更新（在已验证的 main 上操作）
git switch main
git pull --ff-only origin main
# 修改 Cargo.toml、package.json，随后：
cargo update --workspace
git add Cargo.toml package.json Cargo.lock
git commit -m "chore: release 0.13.8"
git push origin main

# 验证 main 后打 tag 并推送（不带 v 前缀）
git switch main
git pull --ff-only origin main
VERIFIED_SHA="$(git rev-parse HEAD)"
gh run list --commit "$VERIFIED_SHA" --limit 100 \
  --json name,status,conclusion,headSha,url
# 人工确认每个 required workflow 的 headSha 都是 VERIFIED_SHA，且为 completed/success。
test "$(git rev-parse HEAD)" = "$VERIFIED_SHA"
git tag 0.12.28 -m "Release 0.12.28"
test "$(git rev-parse '0.12.28^{}')" = "$VERIFIED_SHA"
git push origin 0.12.28

# 创建 GitHub Release（触发 publish.yaml）
gh release create 0.12.28 --title "0.12.28" --notes "..."

# 轮询 publish workflow 状态
gh run list --limit 5

# 发布后抽样确认远端版本
cargo search calcit --limit 1
npm view @calcit/procs version
```

轮询请用 `gh pr checks <pr-number>` 和 `gh run list --limit 5`。`gh run watch` 是交互式 pager，在脚本或 Agent 中会卡住。

## Milestone 成果 Discussion

- **面向维护者说明成果**：先概括本阶段解决了什么实际问题、用户现在能做什么、对 AI Agents 开发效率有什么具体改善，再解释关键设计取舍。按成果组织，不按提交顺序堆砌，也不为篇幅填充内容。
- **用实例展示变化**：给出有代表性的改进前后代码、可执行命令、预期输出或真实项目案例，按需使用小表格或示意图。写明 native、JS、WASM/WASI 各自实际支持并验证到的范围。
- **交代证据与边界**：链接 milestone、正式 Release、关键 issues/PR 和验证记录；说明升级步骤、兼容性变化、已知限制、延期事项和下一阶段方向。未验证的能力和未来计划不写成已交付成果。
- **便于发现、不重复维护**：发布前检查同一 milestone 是否已有成果 Discussion，已有则更新，不重复发帖。发布后在 milestone 描述和 Release notes 中回链该文章；正文只留在 Discussions。
- **受阻时如实收尾**：Discussions 不可用或权限不足时，保留草稿并说明待发布，不宣称文章已完成。未完成的 milestone 不提前发布总结；除非另有要求，不补写历史 milestone。
