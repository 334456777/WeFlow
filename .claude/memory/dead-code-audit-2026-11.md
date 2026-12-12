---
name: dead-code-audit-2026-11
description: 2026-11 两次死代码审计的记录；做法已写进 skill weflow-dead-code（#1704），这里只补 skill 没列的有意保留项
metadata:
  type: project
---

2026-11-21 维护者要求全仓库查死代码（`.github` 见 #1003、#1004；Rust 和网页见 #1005，PR 正文有完整的检查表）。当时只删了几处（`ServiceHub::message_page`、compare.mjs 的 COLOURS 等），还查出 release.yml 调用 bench.yml 的权限不足（#1004 已修）。之后 #1290 下的 #1313（2026-11-28 到 12-01）按 crate 又删了一大批：只读数据库层不会给出的备选键、走不到的分支、没有调用方的代码（PR #1396、#1408、#1411、#1417、#1419、#1422、#1425、#1468、#1476、#1485、#1492、#1496 等；#1496 按维护者的回答删掉了两份与桌面版辅助程序兼容的 `cli.rs` 和 Intel Mac 上的 `Hook`）。

做法（`pub` 改 `pub(crate)`、用 `#[deprecated]` 找使用位置、平台限定的项、WebUI、路由）和四个有意保留的例子已写进 skill `weflow-dead-code`（#1704），下次审计按它做。

skill 没列、同样有意保留的：#1476 时 `image_keys.rs` 的 `verify_pair` 检查（扫描和核对之间样本可能被换掉）。
