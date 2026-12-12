---
name: worktree-session-wiki-push
description: EnterWorktree 进入的会话只能对自己的 worktree 运行 git，推 Wiki 要先问用户、ExitWorktree keep，推完回主仓库再 EnterWorktree
metadata:
  type: reference
---

用 EnterWorktree 进入 `.claude/worktrees/<名>` 的会话，git 命令只能针对这个 worktree：`cd wiki && git …`、`git -C <别处>` 都会被拒绝（「worktree-isolated session's git operations must target its own worktree」）；带循环或 `$(…)` 的复杂 git 命令也会被拒，要拆成单条命令。

推 Wiki 的做法（2026-11-17 #827，用户同意后）：`ExitWorktree action=keep` → 在 `wiki/` 里 pull、改、只提交自己的页面、`git log origin/master..master` 核对后推送 → `cd` 回主仓库的根目录（在 `wiki/` 里调用会报「not a registered worktree」）→ `EnterWorktree path=<worktree>`。ExitWorktree 的说明要求只在用户要求时调用，所以先问一句。

用 `git worktree add` 自己建 worktree、不经 EnterWorktree 的会话没有这个限制。另见 skill `weflow-wiki`（`wiki/` 是共用的 clone）、[[build-caches]]。
