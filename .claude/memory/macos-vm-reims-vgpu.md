---
name: macos-vm-reims-vgpu
description: 在 Windows 上用 reims-vgpu（QEMU + WHPX + 虚拟 GPU）跑 Intel macOS 26 虚拟机做 macOS 真实账号验证：建机、QMP 截屏与键鼠、SSH、关 SIP、压缩 qcow2、在客户机里装 weflow 与取钥、微信的登录和同网络验证；Apple Silicon 的验证在 #999
metadata:
  type: reference
---

2026-12-11 到 12-12 用过的 Intel macOS 验证环境（#851）。虚拟机已于 2026-12-12 删除，建它的工具 reims-vgpu（reims-ctl、reims-util）保留在原机器上。

## 建机

- reims-vgpu 的源码放在工作区外（如 `~\.local\src\reims-vgpu`，原因见 [[windows-dev-environment]] 的低完整性标签），装出的 `reims-ctl`、`reims-util` 在 `~\.cargo\bin`。在用户的终端里（沙箱外）运行它的 `scripts\install.ps1 -Yes -Msys2 <scoop 的 msys2> -Checkout <源码目录>`，前面加 `env -u HOME RUSTC_WRAPPER= REIMS_INSTALL_SKIP_HOST_CHECKS=1`：去掉 HOME 让 MSYS2 用自己的 home，`RUSTC_WRAPPER=` 不走 sccache，WHP 已经可用时跳过开启 Windows 功能的检查。编译约 20 分钟。
- `reims-ctl create macos26 --macos tahoe --prev-lang zh-Hans:252 --cpus 4 --memory 8G --disk-size 128G --ssh-port 2222`：x86-64 macOS 26，扮演 iMac20,1。安装时在恢复环境的磁盘工具里把 QEMU NVMe 盘抹成 APFS 的「Macintosh HD」，再选「重新安装 macOS」。安装器的 dmg 用 `reims-ctl downloads delete` 删。
- 开机：在终端面板的标签页里（免得 QEMU 跟着工具进程结束）`reims-ctl start macos26 --headless`，约 1 分钟 SSH 能连；用户想看画面时去掉 `--headless`。关机：`reims-ctl stop macos26`（先让 macOS 正常关机，90 秒不关才断电）。
- 客户机的设置：自动登录、`pmset` 的 sleep、disksleep、displaysleep 都是 0、屏保 idleTime 0（锁屏后要密码，自动化就断了）；输入法只留 ABC（拼音会截住 QMP 键入）；系统更新只下载不安装（新版本可能与 reims-vgpu 的驱动不合）；关定位、分析、Siri，不开文件保险箱，不登录 Apple 账户。

## 操作客户机

- 脚本都在仓库的 `scripts/windows/macvm/`（PowerShell 7），截屏等输出写到工作区的 `temp\macvm\`：
  - `qmp.ps1`：连虚拟机的 QMP 套接字（`%TEMP%\reims-ctl\<虚拟机目录的哈希>.qmp`），`shot` 截屏、`click X Y`、`type 文字`、`key meta_l-q`、`wait 秒`、`raw JSON`，多组动作用 `+` 隔开，坐标按上一次截屏的大小。截屏用 QMP，不用客户机的 screencapture（要屏幕录制权限）。
  - `wait-boot.ps1`（等纯黑的开机画面过去）、`wait-page.ps1`（等画面换页，`-Region` 只看一块）、`wait-ssh.sh`（等 SSH 能连），都放后台运行；`wechat-qr.ps1` 截微信的登录二维码；`sip-off.ps1` 见下面的 SIP；`wechat-lan-mode.ps1`、`wechat-lan-fw.ps1` 见下面的同网络验证；`run-reads.zsh` 在客户机里跑读取清单。
- SSH：`ssh -F scripts/windows/macvm/ssh_config macos26`（127.0.0.1:2222），客户机的用户有免密 sudo（`/etc/sudoers.d/<用户>`）。SSH 的非登录 shell 的 PATH 里没有 `/usr/local/bin`，要写全路径。
- 坑：设置助理的列表里滚轮无效，用方向键；打开 App 用 Cmd+Space 输英文名再回车；Cmd+Q 之前先点一下窗口；客户机没装 Xcode 命令行工具，lipo、git、python3 等会弹安装框（查架构用 `file`）；从 SSH 跑 osascript 会卡在自动化权限框上，打开 App 用 `open`。
- 客户机的用户名若是 weflow，`pgrep -f weflow` 会匹配到路径里带 `/Users/weflow/` 的微信子进程；查 weflow 进程用 `pgrep -x weflow`。

## SIP

DTrace 取钥要关 SIP（csr-active-config 0x67）。reims-util 生成的 OpenCore 镜像每次开机把它重设为 0，所以客户机里的 `csrutil disable` 无效：停机后运行 `sip-off.ps1`，它以原镜像的身份和 kext 重新生成镜像，加 `--disable-sip`，原镜像留作 `opencore.sipon.qcow2`。reims-ctl 的 update-opencore、换显卡、更新 kext 会重新生成镜像，SIP 又会打开，之后要再关一次，开机后用 `csrutil status` 核对。

## 磁盘

- 把 `disk.qcow2` 写成 zstd 压缩的 qcow2 能省一半（37 GB → 19 GB）。客户机再写的部分不压缩，会慢慢变大。
- reims-ctl 对 NVMe 盘不开 discard，APFS 也不会自己 TRIM。再压缩：`reims-ctl set macos26 --extra-args "-set drive.disk.discard=unmap -set drive.disk.detect-zeroes=unmap"` → 无窗口开机 → 客户机里 `dd if=/dev/zero` 写到 Data 卷只剩几 GB 再删掉 → 关机 → `--extra-args ""` 清掉 → 用 reims-ctl 自带的 `qemu-img convert -c -O qcow2 -o compression_type=zstd` 写成新文件 → 换上、核对后再删原盘。

## weflow 与微信

- 按 Wiki「macOS 首次设置」在客户机里下载发布包，`shasum -a 256 -c` 校验后装到 `/usr/local/bin/weflow`。
- 数据库密钥：先退出微信再 `open -a /Applications/WeChat.app`，让它停在登录窗口；后台运行 `sudo /usr/local/bin/weflow key db --save --timeout 300`，等它提示点按钮后点「登录」（macOS 微信 4.2.1 的按钮写作「登录」，#1743），用户在手机上确认。DTrace 在 4.2.1 上取到了密钥。
- 图片密钥要账号里有图片缩略图，刚登录的设备上没有，会报「未找到有效 V2 缩略图模板」：从手机发一张图后再 `key image --save`。
- 微信 4.2.1 用 Cmd+Q 退不出，要点菜单栏「微信」再点「退出微信」。登录窗口不在前台时，点「登录」的第一下只是激活窗口。
- 读取清单：把仓库的 `release_commands.txt` 和一个逐条运行、只输出退出码和条数的 zsh 脚本 scp 进客户机运行（客户机的 python3 跑不了 `compare_commands.py`）。新设备只有登录之后收到的消息，用到群聊和成员的几条会因缺占位符跳过。

## 在新设备上登录微信

1. 截下登录框的二维码发给用户扫码。微信每隔几分钟会换一张二维码，要现截现发。
2. 新设备会弹「微信登录验证」，要在 Mac 端输入手机显示的 6 位验证码。验证码是身份凭证，由用户自己输：在终端面板开 `reims-ctl view macos26`（字符画面），用户在那个标签页里直接敲，按键会送进客户机。
3. 验证后第一次会提示「请重新登录」，点「我知道了」再点「登录」，重新扫码一次。
4. 以截图里出现主窗口、登录框消失判断登录成功。`xwechat_files` 下的目录和数据库在登录没走完时也会建出来，不能拿它判断。带头像或聊天列表的截图用完就删。

## 同网络验证

新设备扫码、输验证码之后，手机可能要求「验证此设备和平板/PC 连接至相同网络」：手机从它的 Wi-Fi 地址直连电脑上报的局域网 IP 的 TCP 8050（Mac 版微信监听 `*:8050`）。QEMU 的用户网络下客户机是 10.0.2.15，连不上。

- VPN（如 Tailscale）绕不过：手机不经隧道发起这个连接。
- 做法：手机和主机连同一个 Wi-Fi；停机 → `wechat-lan-mode.ps1 -On -Mac <客户机网卡的 MAC>`（把客户机的网段改成主机的 Wi-Fi 网段、客户机的地址等于主机的 Wi-Fi 地址，即 `net=<Wi-Fi 的 /24>,dhcpstart=<主机地址>`，并把主机这个地址的 8050 转进客户机）→ 开机 → `-Routes` → 扫码，在手机上点「开始验证」→ 停机 → `-Off`。验证完立刻改回默认网络：QEMU 的转发绑在主机的 Wi-Fi 地址上，地址一变 QEMU 就起不来。各步的原理写在脚本开头的注释里。
- `-Routes` 不能省：客户机把整个 /24 当直连网段，回包前先用 ARP 查手机的 MAC，可 QEMU 用户网络只回答网关和 DNS（症状：抓包只有手机的 SYN 和客户机的 `who-has <手机>`，微信日志里 `so_error: 65`）。它先删残留的 ARP 项，再加经网关的主机路由（不绑定网卡的和 `-ifscope en0` 的各一份）。排查时在客户机里 `sudo tcpdump -n -l -i en0 'arp or tcp port 8050'`。
- 通过之后切回默认网络重启，微信显示头像和「登录」按钮，点「登录」后用户在手机上确认即可，不会再要求同网络验证。

## Apple Silicon

arm64 的 `key db`（含 #1680 在 `CCKeyDerivationPBKDF` 桩上取钥的回退）只做了静态核对，运行验证在 #999，正文写了关闭 SIP 的步骤和回报格式。公开内容只写 arm64 路径尚未在真实微信上实测，不写维护者有没有设备。
