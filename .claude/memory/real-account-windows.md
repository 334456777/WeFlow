---
name: real-account-windows
description: Windows 上真实微信账号的位置和用法：数据在微信默认的 xwechat_files 下、配置在 %APPDATA%\weflow；流程和禁忌见 skill weflow-real-account；不做自己的语音识别
metadata:
  type: reference
---

- 微信 4.x 的数据默认在 `%USERPROFILE%\Documents\xwechat_files\` 下（WSL 里是 `/mnt/c/Users/<用户>/Documents/xwechat_files/`），weflow 的默认配置是 `%APPDATA%\weflow\config.json`。只读；禁忌、隔离的配置（`isolated_home.py`）和对比（`compare_commands.py`）见 skill `weflow-real-account`。
- 发版前对比的做法见 skill `weflow-release` 的「发版前对比」。导出逐字节比较时，一个群聊、一个私聊各导出 `json` 和 `html`，把比较期间的 10 位和 13 位时间戳换掉再比；导出文件、隔离的配置（含密钥）和对比用的二进制用完都删。
- 维护者决定不做自己的语音识别（Whisper 等）。读微信「转文字」存在 `packed_info_data` 里的文字是另一回事，已在 v8.2 实现（#1714）。

Linux 和 macOS 上的真实账号见 [[linux-wechat-in-wsl]]、[[macos-vm-reims-vgpu]]。
