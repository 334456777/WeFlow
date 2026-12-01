---
name: weflow-ci
description: 修改 WeFlow 的 GitHub Actions 工作流（.github/workflows/ 和 .github/scripts/）时的做法和坑：新工作流要有 changes 和汇总任务并登记进 ruleset、推送前用 workflow-lint.sh 跑 actionlint、zizmor 和 shellcheck（放过规则、固定 action 的写法）、改了发版流程先用 test.<名称> 试跑、改缓存后核对是否真的复用了产物、bot 推送后的批准运行、GitHub 表达式和 GITHUB_TOKEN 的限制。改 CI 或发版的工作流和脚本、改 shell 脚本、排查工作流为什么没运行或运行异常时使用。
---

# 改 CI 工作流

各个工作流的作用和合并的条件见 Wiki [发布与 CI](https://github.com/334456777/WeFlow/wiki/发布与-CI)。

- 新增在 PR 上运行的工作流时，同样加上 `changes` 和汇总任务，并把汇总任务加进 `main` 的 ruleset（维护者），见 [发布与 CI#合并的条件](https://github.com/334456777/WeFlow/wiki/发布与-CI#合并的条件)。新增要检查的文件时，同步修改相关工作流的 `on.push.paths` 和 `changes` 任务里的 `case`；docs-check.yml 的两处由 `.github/scripts/tests/test_comment_types.py` 核对。
- 改了 `.github/scripts`、`.github/bench` 或 skill 里的脚本后运行它们的测试（PR 上由 docs-check.yml 的 `script tests` 作业运行）：`python -m unittest discover -s .github/scripts/tests`，以及在 `.github/bench` 里 `bun test`（bun 按路径找测试时跳过 `.` 开头的目录）。发版脚本的测试用 bash 和带 `#!` 的假命令，只在 Linux、macOS 上运行，Windows 上在 WSL 里运行。测试不联网：`gh`、`oras` 和 GitHub 的 API 换成 `.github/scripts/tests` 里的替身。
- 改了工作流、shell 脚本、`.github/actionlint.yaml` 或 `.github/zizmor.yml` 后，推送前在仓库根目录运行 `bash .github/scripts/workflow-lint.sh`（PR 上由 docs-check.yml 的 `actionlint, zizmor, shellcheck` 作业运行）：它下载固定版本的 actionlint、zizmor 和 shellcheck，核对 SHA-256 后缓存起来，再检查工作流和 `git ls-files '*.sh'` 列出的脚本。设了 `GH_TOKEN`（如 `GH_TOKEN=$(gh auth token)`）时，zizmor 与 CI 一样另做要联网的审计（核对固定的提交和版本注释）。
  - Windows 上在 WSL 里运行，见 [weflow-cross-platform](../weflow-cross-platform/SKILL.md#windows-上用-wsl)。Windows 上建的 worktree 在 WSL 里用不了 git：在 Git Bash 里列出脚本作为参数交给它，`GH_TOKEN` 经 `WSLENV` 传进 WSL：`GH_TOKEN=$(gh auth token) WSLENV=GH_TOKEN wsl.exe -e bash .github/scripts/workflow-lint.sh $(git ls-files '*.sh')`。
  - 只放过确属有意的写法，每条都在旁边用中文注释写明原因：actionlint 的写进 `.github/actionlint.yaml`；zizmor 的写在报告的那几行之一的 `# zizmor: ignore[<审计>]`（一行只能有一个注释：`uses:` 行已有版本注释时，写在同一步的另一行，如 `with:` 行）或 `.github/zizmor.yml`；shellcheck 的写在命令上一行的 `# shellcheck disable=SC<编号>`。
  - 第三方的 action 固定到提交，行尾注释版本（`uses: <owner>/<repo>@<SHA> # v<版本>`）；GitHub 自己的 `actions/*` 用大版本的 tag（`.github/zizmor.yml` 的 `unpinned-uses`）。`actions/checkout` 默认写 `persist-credentials: false`，只有之后要 `git push` 的写 `true` 并注明。升级 action 和这三个工具见 [weflow-upgrade](../weflow-upgrade/SKILL.md)。
- 改了 `release.yml`、`pgo-build.sh`、`release-check.sh` 等发版流程：先试跑 `gh workflow run release.yml --ref <分支> -f tag=test.<名称>`，见 [发布与 CI#试跑](https://github.com/334456777/WeFlow/wiki/发布与-CI#试跑)。
- GitHub 表达式里 `null == false` 为真：推送 tag 触发时 `inputs.x` 是 `null`，判断手动输入要加上 `github.event_name == 'workflow_dispatch'`。
- `GITHUB_TOKEN` 在旧提交上创建 release 会得到 403，见 [发布与 CI#补发旧版本](https://github.com/334456777/WeFlow/wiki/发布与-CI#补发旧版本)。
- 改缓存：命中缓存不等于复用了产物。缓存的 key 只看 Cargo 清单和工具链，不看 feature 的组合：`cargo test -p <crate>` 与 `--workspace` 编出的依赖 feature 不同，共用 key 时命中后仍要重编几十个依赖。
  - 发版的工作流（`release.yml`、`web-release.yml`）不恢复 Actions 缓存，zizmor 报的 cache-poisoning 不放过，原因见 [发布与 CI#工作流和脚本的检查](https://github.com/334456777/WeFlow/wiki/发布与-CI#工作流和脚本的检查)。
  - 改了缓存配置后，对比作业的耗时，并数日志里 `Compiling` 的行数；不同的 cargo 命令（`-p` 与 `--workspace`、不同的 profile）不共用 key。
  - 验证保存行为：在临时分支上把 `save-if` 改为 true，手动运行两次（`gh workflow run <工作流>.yml --ref <分支>`）比较，测完删除分支、缓存（`gh cache delete <id>`）和这些运行（`gh run delete <id>`）。
  - 各作业缓存的现状写在 `ci.yml` 的注释里，以那里为准。新增缓存后在 `main` 上手动运行一次 `ci.yml` 补存。
- `html-template.yml` 以 github-actions[bot] 推送副本后，PR 页面出现批准运行的按钮；批准后 GitHub 按 bot 的那次提交运行工作流，运行的 `actor` 是 bot，`triggering_actor` 是批准的人（`gh api repos/334456777/WeFlow/actions/runs/<id> --jq .triggering_actor.login`）。
- PR 开出后没有任何运行：见 [weflow-pr](../weflow-pr/SKILL.md#开-pr)。
- 自托管 runner（`weflow-bench`）不能被 `pull_request` 触发的 job 使用，见 [测试与基准#自托管 runner](https://github.com/334456777/WeFlow/wiki/测试与基准#自托管-runner)。
