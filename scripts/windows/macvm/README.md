# reims-vgpu 的 macOS 虚拟机

在 Windows 上用 [reims-vgpu](https://github.com/steelbrain/reims-vgpu)（reims-ctl）跑 Intel macOS 26 虚拟机、做 macOS 真实账号验证时用的脚本（#851）。智能体靠它们从开机到关机操作虚拟机，不需要用户点窗口。整体做法、坑和微信的登录流程见 [`.claude/memory/macos-vm-reims-vgpu.md`](../../../.claude/memory/macos-vm-reims-vgpu.md)。

脚本假定虚拟机叫 `macos26`，用 PowerShell 7 运行；截屏等输出写到仓库工作区的 `temp\macvm\`（已被忽略）。

| 脚本 | 做什么 |
|---|---|
| `qmp.ps1` | 经 QMP 截屏、点击、键入、按组合键；多组动作用 `+` 隔开 |
| `wait-boot.ps1` | 等纯黑的开机画面过去（装系统、开机时） |
| `wait-page.ps1` | 等画面换页（用户点完按钮、输完密码），`-Region` 只看一块 |
| `wait-ssh.sh` | 等 SSH 能连上，配合 `ssh_config` |
| `wechat-qr.ps1` | 截下微信登录框的二维码，放大两倍 |
| `sip-off.ps1` | 换一个关掉 SIP 的 OpenCore 镜像（DTrace 取钥要关 SIP） |
| `wechat-lan-mode.ps1`、`wechat-lan-fw.ps1` | 切换局域网模式，通过微信对新设备的同网络验证 |
| `run-reads.zsh` | 在客户机里逐条运行发版对比清单，只输出退出码、耗时和条数 |
