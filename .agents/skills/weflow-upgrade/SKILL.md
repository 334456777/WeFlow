---
name: weflow-upgrade
description: 升级 WeFlow 用到的工具和依赖（Rust 工具链、crate、Bun 与 npm 包、GitHub Action 等）：只用发布满 3 天的版本、查发布时间的方法、PR 里要写的内容，以及用 [patch.crates-io] 固定在 fork 上的依赖何时、如何换回 crates.io。升级或新增依赖、处理 dependabot 的 PR、检查 fork 的上游是否已经发版时使用。
---

# 升级工具和依赖

## 3 天的安全期

- 只升到发布满 3 天的版本：刚发布的版本可能被撤回、紧急补丁，或者是供应链投毒。不满 3 天时用上一个满 3 天的版本，或者等期限过了再升；例外只由维护者逐个批准。
- 查发布时间：
  - npm 包：`bun info <包> time --json`
  - crate：`https://crates.io/api/v1/crates/<名>/versions` 里各版本的 `created_at`
  - GitHub 上的项目和 Action：`gh api repos/<owner>/<repo>/releases --jq '.[] | {tag_name, published_at}'`
- `web/bunfig.toml` 已设 `[install] minimumReleaseAge = 259200`（秒），`bun install` 只接受满 3 天的版本。
- PR 描述写明所选版本的发布日期和距今几天；不满 3 天的写明暂不升级、还差几天。

## Rust 工具链

改 `rust-toolchain.toml` 的 `channel`，运行 `make ci`，把新增的 clippy 警告修掉，和工具链的改动一起提交。

## GitHub Action 和检查工作流的工具

- 第三方的 action 固定在提交上，行尾注释版本（写法见 [weflow-ci](../weflow-ci/SKILL.md)）。升级时 SHA 和注释一起改，新版本的 tag 指向的提交：`gh api repos/<owner>/<repo>/commits/<tag> --jq .sha`。CI 里的 zizmor 核对这个提交属于那个仓库、注释的版本与提交相符。GitHub 自己的 `actions/*` 用大版本的 tag，只在换大版本时改。
- actionlint、zizmor 和 shellcheck 的版本写在 `.github/scripts/workflow-lint.sh` 里，升级时一起改版本和各平台发布物的 SHA-256（查法写在脚本里），再按 [weflow-ci](../weflow-ci/SKILL.md) 运行一次，修掉新版本报出的问题。

## 固定在 fork 上的依赖

根 `Cargo.toml` 的 `[patch.crates-io]` 把几个依赖固定在 fork 的提交上，用途见 Wiki [发布与 CI#第三方依赖补丁](https://github.com/334456777/WeFlow/wiki/发布与-CI#第三方依赖补丁)。换回 crates.io 之前，fork 和那个提交不能删除。

上游合并了补丁、发布了新版本，并且新版本满 3 天之后：

1. 对照 Wiki 的表格看 fork 上有没有不向上游提交的改动（标着「只在 fork 上」的，如 `heic-rs` 的 [#1103](https://github.com/334456777/WeFlow/issues/1103)）。上游的新版本不含这些改动，直接换回 crates.io 会丢掉它们：先问维护者，是把改动提交到上游，还是把 fork rebase 到新版本后继续用 fork。继续用 fork 时跳过第 2 步，只把 `[patch.crates-io]` 里的 `rev` 换成 rebase 后的提交，再做第 3 步的检查。
2. 删掉 `[patch.crates-io]` 里的这一项，升级依赖（`cargo update -p <名>`）。
3. 确认补丁带来的东西仍然在：
   - `heic-rs`：`crates/weflow-core/src/hevc.rs` 的 `every_layout_and_bit_depth_decodes_to_ffmpegs_samples` 仍然通过；再在真实账号上用 `wxgf_coverage_probe` 输出的 `decoded_jpegs_sha256` 比对前后，见 [weflow-real-account](../weflow-real-account/SKILL.md)。
   - `sha2`：weflow-native 的测试通过；再用 Linux perf 交替测量 analytics，确认收益仍在，见 [weflow-perf](../weflow-perf/SKILL.md#linux-perf-交替测量)。
