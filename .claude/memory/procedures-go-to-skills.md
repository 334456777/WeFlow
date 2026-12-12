---
name: procedures-go-to-skills
description: 通用流程写进仓库的 skill（正本 .agents/skills，.claude/skills 是链接）；本机、个人和 Claude Code 专用的做法才记在记忆里；不再提议把正本移到 .claude/skills
metadata:
  type: feedback
---

2026-11-20 维护者要求把流程类的记忆整理成 skill 并公开（#991、PR #992）：正本在 `.agents/skills/`（Agent Skills 格式，Codex、Gemini CLI、Cursor、Copilot 都读），`.claude/skills` 是指向它的符号链接。Claude Code 启动时自动列出这些 skill 的名字和描述，记忆里不需要再留指引。

**Why:** fork、贡献者和其他智能体都要能按同样的步骤做；记忆只有本机的 Claude 读得到。

**正本留在 `.agents/skills`，不要再提议反过来**：实测 `claude -p --permission-mode dontAsk` 显式允许 Edit 后，`.claude/skills/` 下的文件（经链接路径也一样）仍被拒绝写入，`.agents/skills/` 则可以改。原因写在 CLAUDE.md「Skills」和 Wiki「开发指南」#智能体的流程（PR #993）。

**How to apply:**
- 新的通用做法、对任何贡献者都成立的坑：改对应的 skill 或新建，走 PR，写法照 CLAUDE.md「Skills」（只写步骤和坑，规则留在 CLAUDE.md，原因留在 Wiki，不写本地路径、个人情况和 Claude Code 专用的工具名）。
- 只属于某台机器（路径、盘符、虚拟机、计划任务）、用户个人（偏好、授权）或只适用于 Claude Code（ccd_pr、ScheduleWakeup、EnterWorktree、子代理）的，记在记忆里。即使是按步骤做的流程也留在记忆，不做成本机的用户级 skill。
- 2026-12-12 起，仓库的 `.claude/memory/` 存着这些记忆去掉本机信息后的公开版本，见 [[project-status]]。
