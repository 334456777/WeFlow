---
name: project-status
description: WeFlow 已于 2026-12-12 发布最后一版 v8.2.0 与 WebUI 0.9.2，此后不再更新；仓库关闭了 PR 和 Issue，基准 runner、计划任务和验证用的虚拟机都已关停；这份目录是维护期间的 Claude Code 记忆的公开版本
metadata:
  type: project
---

- **最后一版**：2026-12-12 发布 v8.2.0（正式版，Latest）和 WebUI 0.9.2，命令 API 的版本为 4，`minBackendVersion` 为 8.1.0。发版 PR #1746，发布说明写明这是最后一个版本、此后不再更新；两份 README 开头也写了这一句（#1747）。8.2 之前有三个预发布版 v8.2.0-rc.1 到 rc.3（#1729、#1731、#1737）。
- **仓库**：发布结束后关闭了 PR 和 Issue。之前开着的 issue 留在原处，不再处理。
- **基础设施**：三个计划任务（夜间 bench、校准、每周整理记忆）已停用，定义在 `scripts/windows/scheduled-tasks/`；基准 runner 已注销、runner 的账户已停用，配一台同样的机器见 [[bench-machine]]；macOS 验证用的虚拟机已删除，做法见 [[macos-vm-reims-vgpu]]。`gh-pages` 上的基准结果和查看页保留。
- **这份目录**：`.claude/memory/` 是维护期间 Claude Code 的项目记忆去掉本机路径和个人情况后的版本。接手的人把它复制到 `~/.claude/projects/<项目路径，非字母数字换成 ->/memory/`，Claude Code 就会读到；文中的「用户」「维护者」指原维护者，偏好类的条目按自己的习惯改。

接着开发时，先读 CLAUDE.md、`.agents/skills/` 和 Wiki；fork 依赖的状态见 [[upstream-forks]]。
