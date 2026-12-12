---
name: rust-best-practices-skill
description: 写或改 Rust 之前先加载 beautiful-rust:rust-best-practices skill，按它的清单检查后再提交
metadata:
  type: feedback
---

写或改 Rust 代码时，先用 Skill 工具加载 `beautiful-rust:rust-best-practices`（Claude Code 的插件），按它的清单检查（clippy `-D warnings`、不为借用检查而 clone、用 `Option` 而不是哨兵值、错误信息的格式、输出不依赖 `HashMap` 的顺序等），再提交。

**Why:** 2026-10-27 维护者在 #461、#462 之后要求每次写 Rust 都加载它；第一次按它检查就找出一处多余的 clone。

**How to apply:** 开始写 Rust 前加载，不等写完。推送前的 fmt、clippy 等检查照 skill `weflow-pr` 的「推送前」；平台相关的代码照 `weflow-cross-platform` 在对应平台再跑一次（Linux 用 WSL）。
