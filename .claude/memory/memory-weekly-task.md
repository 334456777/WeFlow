---
name: memory-weekly-task
description: 每周整理记忆、需要时开 CLAUDE.md 和 skill 的 PR 的计划任务（scripts/windows/scheduled-tasks/claude-memory-weekly.ps1）：两步的分工、权限与 dontAsk、为什么只在登录时运行、能用和被拒的命令；2026-12-12 已停用
metadata:
  type: project
---

计划任务 `WeFlow memory weekly`（2026-11-19 建立，2026-12-12 停用）每周二日本时间 02:50 起、随机延迟至多 20 分钟运行（即 03:00 前后 10 分钟，错开整点），执行仓库的 `scripts/windows/scheduled-tasks/claude-memory-weekly.ps1`（维护期间放在被忽略的 `.claude/` 下，2026-12-12 公开时改成按脚本位置找仓库和记忆目录）。注册和定义见那个目录的 README.md。

- **第 1 步** `claude -p --model opus` 只改记忆目录：对照 origin/main 的代码、CLAUDE.md 和 `.agents/skills/`，删掉已写进 CLAUDE.md 或 skill 的记忆；再判断仓库要不要改（CLAUDE.md 或 skill 过时，或记忆里有该进 skill 的通用流程），最后一行输出 `REPO_CHANGES: YES/NO`。要进 skill 的记忆这次保留，PR 合并后的下一次再删（分两次迁移，PR 没合并也不丢）。
- **第 2 步**（要改时）在 `.claude/worktrees/agents-weekly-<日期>` 建 `docs/agents-weekly-<日期>` 分支，`CARGO_TARGET_DIR` 用 `target/wt-agents-weekly-<日期>`（脚本设好，模型原样运行检查命令、不加前缀），只许改 CLAUDE.md 和 `.agents/skills/**`，自己运行 `cargo test -p weflow-native --test docs_consistency`。PR 的标题和正文用 `--json-schema` 的结构化输出取得；脚本自己再跑一次检查，没通过时用 `--resume` 交回同一会话改一次；正文末尾由脚本补「验证」一节和一行署名，标题不是 `docs(<scope>): …` 时用默认标题。脚本核对改动范围后推送、开 PR（标签「文档」，看板 In Review、P3），再删 worktree、target 目录和本地分支。还有没合并的 `docs/agents-weekly-*` PR 时不开新的。
- 日志在 `~/claude-memory-weekly.log`，看 `失败：`、`被拒绝：`、`模型：` 这几种行。
- **权限**：用 `--permission-mode dontAsk`（全局 `defaultMode` 是 `auto` 时，只靠 `--allowedTools` 收不住），写入规则按路径限定（`Edit(~/…)` 在 Windows 上有效）。项目 `.claude/settings.local.json` 的允许规则也会带进 `claude -p`，用 `--disallowedTools` 排除，拒绝规则优先；settings.local.json 新增会写文件或执行代码的允许规则时，同步加进脚本的 `$denied`。
- **第 1 步能用的命令**：Read、Glob、Grep，单条的 `git log/show/ls-tree/ls-files/grep/rev-parse`，Bash 的 `ls`、`wc`。带 `cd`、`&&` 的组合命令、`Remove-Item`、对工作区外文件的 Bash `tail` 都会被拒（读工作区外的文件改用 Read）。所以第 1 步**删不了记忆文件**：要删的条目写成空壳（description 标「已删除」）、从 MEMORY.md 去掉，由之后的交互会话真正删除。Grep 工具不进入 `.agents` 这样的隐藏目录，查 skill 用 `git grep … origin/main -- .agents`。
- 模型用别名 `opus`，跟随最新的 Opus；`claude-sonnet-latest` 这类名字不是有效的模型名。`Co-Authored-By` 从 JSON 输出的 `modelUsage` 生成，不写死。

**Why:** git（Git Credential Manager）和 gh（keyring）的凭据都在 Windows 凭据管理器里，S4U 不存密码、解不开 DPAPI，推送和开 PR 会失败，所以用 Interactive（只在用户登录时运行）；设成唤醒电脑、错过了在下次可运行时补跑。

**How to apply:** 改时间或参数就改脚本里 `-Register` 那段，在主工作副本运行 `pwsh -NoProfile -File scripts/windows/scheduled-tasks/claude-memory-weekly.ps1 -Register`（普通权限即可）。查结果看日志或 `Get-ScheduledTaskInfo -TaskName 'WeFlow memory weekly'`。
