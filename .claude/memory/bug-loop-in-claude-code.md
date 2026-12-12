---
name: bug-loop-in-claude-code
description: 修 bug 的智能体和找 bug 的循环在 Claude Code 里的做法：交 bug 用 ListAgents/SendMessage，查不到就 start_session 新建；自己当它时的 /loop、后台检查、保底唤醒、子代理、停止和归档
metadata:
  type: project
---

规则在仓库里：交 bug 的规则见 CLAUDE.md「修 bug 的智能体」，它要做到的事和合并规则见 `.claude/loop.md`（只写平台无关的要求，2026-11-20 定的）。这里只记 Claude Code 的做法。

## 把 bug 交给它（我不是那个会话时）

- 先 `ListAgents` 查它当前的名字，再用 `SendMessage` 交给它，内容按 CLAUDE.md 那一节写。
- 查不到时：`start_session`（`"fresh"`，`use_worktree: false`，在主工作副本里起），提示里让它读 `.claude/loop.md` 和本条，按下面的做法启动；然后告诉用户并附会话链接，不自己关掉。

## 自己就是那个会话时

- 启动：调用 `loop` skill，参数是 loop.md「启动」代码块里的那段任务文字。
- 每 5 分钟检查：用 `run_in_background` 跑下面的循环，查到就退出、叫醒会话；不用 Monitor（最长 30 分钟就过期）。修完一个 bug，或所有子代理的 PR 都已合并或交给委托方，就重新起一个。

  ```bash
  while true; do
    out=$(gh issue list -R 334456777/WeFlow --label bug --state open --json number,title --jq '.[] | "#\(.number) \(.title)"' 2>/dev/null) || out=""
    if [ -n "$out" ]; then echo "新 bug issue："; echo "$out"; break; fi
    sleep 300
  done
  ```

- 保底唤醒：ScheduleWakeup 设 3000 秒，`prompt` 传同一段 `/loop` 输入。
- 安静的一轮（没查到 bug、没有请求）不写 wrap_up 和结尾文字：作为侧会话时每轮的汇报都会转给发起它的会话，维护者说过不用总通知那个会话。只在修完、合并或要对方决定时汇报。彻底不转发要 `detach_session "self"`（移到顶层，不可撤销），先问用户。
- 同时有多个 bug：子代理用 Agent 的 `subagent_type: "weflow-pr-worker"`（定义在 `.agents/agents/`），并加 `isolation: "worktree"`。不加时，从主工作副本启动、自己 `git worktree add` 的子代理会被 PreToolUse 钩子拦下（「inside another session's worktree」）。派活说明里让它 `git branch -m` 改成 `fix/...`、从最新的 main 开始、`git push -u origin <分支>`。自己 EnterWorktree 会把没加 isolation、正在跑的子代理的命令也带偏；也别删子代理启动目录所在的 worktree。其余见 loop.md「同时有多个 bug」和 skill `weflow-pr` 的「并行开发」。
- 停止：TaskStop 停掉后台检查后，Windows 上的 `sleep.exe 300` 会留下来，要另外结束（见 [[windows-dev-environment]]）；ScheduleWakeup 传 `stop: true` 取消保底唤醒。
- 归档：停干净、关掉 Remote Control 后，`archive_session` 仍可能报「still has live work」，只能请用户在侧边栏归档。

## 全仓库找 bug 的循环

维护者用 `/loop`（「范围是整个仓库，找出 bug 写到 GitHub issues…告诉 bug loop，他修复后进行验证，自行决定自动合并」）让一个会话找 bug：

- 每轮结束时 ScheduleWakeup 设 1800 秒（维护者 2026-11-24 定的，不再缩短到 60 秒），prompt 用原样的 `/loop` 文字。
- 修 bug 的智能体修完会发消息来（直接唤醒会话），收到就拉分支验证：审阅改动、跑新增的测试、用合成账号实测，通过就 `gh pr merge --auto --merge`，再告诉它。
- 交 bug 时说明开 PR 后不要自动合并、发给我验证。
- 进度（已建的 issue、看过和待看的模块）记在工作区的 `temp/bughunt/covered.md`，跨轮次和上下文压缩接着用；再开循环时重新建这个文件。
