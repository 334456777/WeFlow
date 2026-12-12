---
name: one-subagent-at-a-time
description: 子代理同一时间最多一个，一个结束后再派下一个；已经在跑的超过一个时不中途停
metadata:
  type: feedback
---

子代理同一时间最多一个（2026-12-03 维护者要求把仓库流程里的上限从两个改成一个，PR #1582）。

**Why:** 维护者不希望并行太多子代理；子代理只能停止、不能暂停，停止会丢掉它的上下文，所以已经开了的让它跑完。

**How to apply:** 大任务分批交给子代理时，一个结束后再派下一个。已经在跑的超过一个时不去停，等降下来再派。无人值守地循环做一批 issue 的做法见 skill `weflow-unattended-loop`。
