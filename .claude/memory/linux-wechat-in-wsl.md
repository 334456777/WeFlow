---
name: linux-wechat-in-wsl
description: 在 WSL（WSLg）里装 Linux 微信做真实账号验证：重启微信要用户点登录、用 root 模拟 sudo、ext4 上的工作目录、WSLg 没有可用的终端、~/.sys1og.conf 是微信建的
metadata:
  type: reference
---

原机器的 WSL（Ubuntu 26.04，WSLg）里装着 Linux 微信 4.1.13.26（`/opt/wechat`），登录了与 Windows 上同一个账号，数据在 `~/xwechat_files`，`kvcomm` 在 `~/.xwechat/net/kvcomm`。#852 的回归在 WSL 的 ext4 上做：源码克隆到 WSL 自己的文件系统，`CARGO_TARGET_DIR=~/wf-target`。含密钥的隔离配置用完就删，下次重新 `key db`（要重启微信）。

- **WSL 的默认配置 `~/.config/weflow` 不要用来测试**：它可以指向 `/mnt/c` 上的 Windows 数据，另有用途。sudo 测试里会写配置的步骤一律用显式的 `WEFLOW_HOME` 指向自己的隔离目录：#855 起 sudo 下不设 `WEFLOW_HOME` 时，默认写的正是调用者的 `~/.config/weflow`（`sudo_caller::config_dir`）。
- **重启微信要用户点「进入微信」**：`key db` 每次都要重启微信，重启后必须用户在 WSLg 的窗口里点登录。只在真正需要取钥时重启。不需要密钥的步骤（`--pid` 短挂钩、image-mem）不重启。
- **重启方法**：`pkill -TERM -x wechat`，再 `setsid nohup /usr/bin/wechat … &` 加 `disown`；脚本里不要 `wait`（会等微信退出）。
- **sudo 要密码，智能体不能输**：用 `wsl.exe -d Ubuntu -u root` 模拟 `sudo`，环境按 sudo-rs 重置：`env -i HOME=/root PATH=… LANG=… SUDO_USER=… SUDO_UID=1000`。root 跑的后台进程要 `setsid nohup`，否则随 wsl.exe 会话结束被杀。`ptrace_scope` 为 1，不要改系统设置。
- **wsl.exe 传命令**：写成脚本文件再 `wsl.exe bash /mnt/…/x.sh`（`bash -c` 里的变量和 `$()` 会被 Git Bash 提前展开）。
- **WSLg 里的终端模拟器不可用**：唯一装着的 alacritty 建不了窗口（EGL/ZINK 报错），随即以 `Io error: Broken pipe` 退出。要测「由终端运行」的行为，用 Python 的 `pty.fork()` 模拟（新会话、新伪终端作控制终端；关闭主端即关闭终端，会话首进程收到 SIGHUP），#986 这样测过。
- **`~/.sys1og.conf` 是 Linux 微信建的文件**（不是可疑文件，不要删）：40 字节二进制、权限 0600，在第一次启动微信、`~/.xwechat/xplugin` 建好后 0.1 秒创建。文件名没有以明文出现在 `/opt/wechat` 里。Windows 版和 macOS 版都没有这个文件。内容像是设备标识，不打印、不外传。
- serve 的启动事件、无头 Chrome 的视口、缓存挡住新下载的图这些通用的坑，见 Wiki「命令参考」#stderr 上的事件、skill `weflow-web-check`、skill `weflow-real-account`。
