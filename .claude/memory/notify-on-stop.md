---
name: notify-on-stop
description: 真正停下（做完一大块、等用户决定、被阻塞）时用 PushNotification 通知，通知只一行；汇报写在正文，小事自己决定
metadata:
  type: feedback
---

真正停下时调用 PushNotification 告诉用户；汇报内容写在正文里，通知本身保持一行。

**Why:** 维护者 2026-11-17 要求用 PushNotification 通知停顿。整段汇报塞进弹窗难读，小事也通知会嫌打扰。

**How to apply:**
- 真正的停顿：一大块做完并合并、遇到只有用户能做的决定、被阻塞。先在正文写完汇报，再调用 PushNotification（先用 ToolSearch 加载 `select:PushNotification`，`status` 填 `proactive`）。
- 通知一行、200 字以内、纯文本，先写用户要做的事（如「#492 已合并，等你定下一步」「CI 失败：2 个测试」）。
- 要用户做决定时，问题写在正文末尾，通知里点明在等什么。
- 中间的小步骤和技术选择自己决定后接着做；要搁置的事记进 issue 或 PR。后台任务还在跑、马上会自己继续的不算停顿。
- 工具返回「未发送」（用户正在终端前）是正常的，不用重试。
