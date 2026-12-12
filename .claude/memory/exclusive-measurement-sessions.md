---
name: exclusive-measurement-sessions
description: 小幅性能改动要在独占窗口里测：用 SendMessage 请同一台机器上的其他会话暂停，等它们空闲再测，测完逐个通知继续
metadata:
  type: feedback
---

「测量前先让其他会话和任务暂停」和原因（#1232）写在 skill `weflow-perf` 的「Linux perf 交替测量」；这里只记在 Claude Code 里怎样让其他会话暂停。

**Why:** 维护者 2026-11-25 允许我在无人值守时管理同一台机器上的其他 Claude 会话，包括为了独占测量让它们暂停。

**How to apply:**
- 测量前用 `ListAgents` 找到在跑的会话，逐个 `SendMessage`（带 `notify_when_idle: true`），写明暂停多久、停在安全点、不开始新的编译和测试、测完会通知；等每个会话的空闲通知，再确认没有 cargo、rustc 进程，才开始测。
- 测完立刻逐个通知继续。
- 别的会话要独占机器时，我这边不编译、不测量，需要时先发消息请它在两轮之间停下。
- 这份授权来自那次无人值守；用户在场时，大范围暂停别人的工作之前先确认。
