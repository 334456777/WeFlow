---
name: auto-fix-on-by-default
description: Claude Code 桌面版里开出 PR 后直接用 set_monitor 开 Auto-fix，不问；合并仍要维护者逐个同意；开了自动合并要在后台等到合并再清理
metadata:
  type: feedback
---

在 Claude Code 桌面版里开出 PR 后，直接用 `mcp__ccd_pr__set_monitor`（`auto_fix: true`、`address_comments: true`、`url`）开 Auto-fix，不再问用户。

**Why:** 维护者 2026-11-21 说「以后 auto-fix 自己开不用问我」。2026-11-29 #1393 开了自动合并后，我按桌面应用「Auto-fix 开着就别自己轮询 CI」的说法没有等，合并后没人叫醒我清理：Auto-fix 只在 CI 失败、冲突、评审意见时叫醒会话，PR 合并时不会。

**How to apply:** 每个自己开的 PR，`get_status` 确认绑定后就开 Auto-fix，汇报里提一句。只限 Auto-fix：合并和自动合并仍按 skill `weflow-pr` 等维护者逐个同意。开了自动合并后照 `weflow-pr` 在后台跑 `wait-pr.sh` 等到合并，再做合并后的清理；桌面应用「不轮询」的说法不覆盖这一步。
