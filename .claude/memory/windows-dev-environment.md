---
name: windows-dev-environment
description: Windows 开发机的工具与坑：scoop 装的 Linux 命令行工具、python 垫片、低完整性标签让工作区里编出的 exe 降级、TaskStop 留下 Git Bash 子进程、WPT/ETW 与 sudo、卸载 ADK 弄坏 Rust 链接、遮掉 wxid
metadata:
  type: reference
---

## 命令行工具

- 用 scoop 装了常用的 Linux 命令行工具（ripgrep、fd、jq、yq、sd、bat、procs、hyperfine、make、gawk、sed、coreutils、7zip、gh、git、bun 等），按惯常的 Unix 方式在 Git Bash 里跑命令，不写 pwsh 脚本（维护者的偏好：更快更简单）。读、改、搜文件仍用自带的文件工具（CLAUDE.md「注意事项」）。
- `python` 是 pyenv-win 的批处理垫片，参数先经过 cmd：多行的 `python -c` 报 `||  goto :error IndentationError`，参数里的 `&` 会把命令截断。一律先写成 `.py` 文件再运行。
- `sd -F` 配多行的查找串会静默匹配不到：多行修改用编辑工具。
- WSL 的坑（`MSYS_NO_PATHCONV`、写成脚本文件再运行、dubious ownership）见 skill `weflow-cross-platform`；WSL 的 `/tmp` 是 tmpfs，Windows 侧看不到；WSL 里没装 `yq`。
- 输出里要遮掉 wxid：`sed -E 's/wxid_[A-Za-z0-9_]+/wxid_***/g'`。
- 自动模式会拦截对共享 `/tmp` 的批量清扫：先列出候选项，让用户批准再清理。可复现的构建缓存（WSL 的 `~/wf-target`、`~/.cargo/registry`、`~/.rustup`）保留。

## 工作区带低完整性标签

原机器的工作区目录有显式的 `Mandatory Label\Low Mandatory Level:(OI)(CI)(NW)`（不是 WeFlow 设的，可能来自沙箱；不要去改），下面的文件都继承它。Windows 按「父进程级别和可执行文件的标签取低者」定级，所以工作区里编出的 exe（构建脚本、xtask）从中级的终端启动也以低完整性运行，再传给它启动的 cargo、cmake：

- MSYS2、Cygwin 程序一启动就报 `NtCreateDirectoryObject(\BaseNamedObjects\msys-2.0S5-…): 0xC0000022` 退出。
- 低完整性的 cargo 写不了 `~\.cargo\registry\src`（os error 5），PowerShell 的 Add-Type 写不了临时文件。
- WeFlow 自己的 target 也不能放在工作区里：构建脚本在 target 里编出来、以低完整性运行，它调用的 cl.exe 报 `D8050 … 未能将命令行放入调试记录中`，libsqlite3-sys、zstd-sys、weflow-silk 编不过。所以原机器把 `target/` 做成指向别的盘的联接（[[build-caches]]）；没有联接时设 `CARGO_TARGET_DIR` 指向工作区外。

要编译、长期使用的外部工具（尤其用 MSYS2、Cygwin 的）放在工作区外（如 `~\.local\src`）。复制源码用 `robocopy /COPY:DAT`（不带安全描述符，新文件继承目标目录的级别），不要 move；robocopy 会把符号链接复制成实体，复制后用 `git checkout -- <链接>` 恢复。排查「拒绝访问」时，先在出错的进程里看 `whoami /groups` 的 Mandatory Label。

## 后台任务

TaskStop 停掉后台的 Bash 任务并不会结束它运行的脚本：`bash script.sh` 的进程树（python、exe 子进程）会继续跑；用 `sed -i` 改脚本也改变不了正在运行的 bash 读的内容。2026-10-06 一个被停掉的测量任务继续运行，与重跑的任务抢资源，还用 `--media all` 下载了约 100 个表情。停掉后先列进程（`procs <名字>` 或 `Get-CimInstance Win32_Process`），在 Git Bash 里 `taskkill //T //F //PID <pid>` 杀整个进程树，再重跑；WSL 里的任务用 `pkill -f <脚本>`。

## ETW 与提权

- 通用做法（录制命令、butterfly、符号路径的坑）在 skill `weflow-perf` 的「Windows 上的 ETW 剖析」。原机器装了 Windows ADK 里的 Windows Performance Toolkit（只装这一项：xperf、wpa、wpaexporter）。
- Windows 的 `sudo` 设成内联模式：`sudo "C:/Program Files/Git/bin/bash.exe" <脚本>` 弹 UAC 由用户点允许；一次录制（-on、跑命令、-d）写进一个脚本，只弹一次。
- 符号：`_NT_SYMBOL_PATH='srv*<目录>\sym'`、`_NT_SYMCACHE_PATH='<目录>\symcache'`，都放在 target 下。不设 symcache 时 xperf 会写到 `C:\SymCache`，Claude Code 对这个系统路径的删除是硬性拦截，只能请用户自己删。
- 机器有常驻负载（虚拟机等）时，交替测量的 `quiet` 约 20%，导出的墙钟两边都会出现很大的离群值：比较 CPU 时间或 ETW 的计数，不看墙钟。
- **卸载 ADK 会弄坏 Rust 的链接**：WPT 由「Windows 评估和部署工具包」安装，在「应用」里是几个 `WPT…` MSI，单独 `msiexec /x` 它们会被 bundle 的依赖挡住（返回 0 却没卸掉），要用 `Package Cache` 里的 `adksetup.exe /uninstall /quiet`。卸载会删掉 32 位注册表视图里 `HKLM\SOFTWARE\WOW6432Node\Microsoft\Windows Kits\Installed Roots` 的 `KitsRoot10`（Windows SDK 共用的值）；rustc 从这里找 Universal CRT，找不到就不用 MSVC，回退到 PATH 里 coreutils 的 `link`，报 `link: extra operand …`。按 64 位视图里同名的值补回即可（管理员）。
