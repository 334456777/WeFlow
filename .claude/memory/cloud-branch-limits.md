---
name: cloud-branch-limits
description: 云端会话只在 Linux 上编译，推不了 Wiki、删不了远程分支、用不了 gh project、不能 force push；接手云端分支照 skill weflow-cross-platform 逐提交检查
metadata:
  type: project
---

云端会话（分支名 `claude/...`）只在 Linux 上编译和跑 `make ci`；它还推不了 Wiki、删不了远程分支、用不了 `gh project`、不能 force push，这些留给本地会话补做。

接手云端分支的检查步骤（逐提交 fmt、clippy，平台专用的 import 写进测试函数）见 skill `weflow-cross-platform`。2026-11-12 接手 #722 的拆分分支时就这样查出了 Windows 上编译不过的 import。
