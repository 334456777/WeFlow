---
name: build-caches
description: 编译缓存的布局：target/ 用目录联接放到另一个盘、每个 worktree 自己的 target 目录、经 sccache-wrap 的 sccache、WSL 里的 Linux 编译目录和压缩 ext4.vhdx；以及清理的做法
metadata:
  type: reference
---

## Windows 侧

- **target/ 是目录联接**：仓库的 `target/` 指向另一个盘上的目录（原机器是机械硬盘上的 ReFS 开发驱动器）。所有 `target/...` 路径照旧可用。
  - 不要用 `.cargo/config.toml` 或全局的 `CARGO_TARGET_DIR` 搬 target：前者入库会泄露本地路径，后者影响别的项目。单条命令里指定独立的 `CARGO_TARGET_DIR` 是另一回事（前后对比、worktree 都这样用）。
  - 重建联接时 shell 的当前目录不能在 `target` 里；用 `cmd /c rmdir target`（只删联接，对真目录会失败）再 `cmd /c mklink /J target <目录>`。**不要对联接 `rm -rf`**，会删掉另一个盘上的内容。
  - 机械硬盘上写大量文件很慢：带媒体的导出（两万多个文件）墙钟在机械硬盘上约是 NVMe 上的两倍，CPU 上的优化在那里测不出墙钟。测导出的墙钟时把输出写到 NVMe 上工作区的 `temp/`。
- **worktree 的 target**：每个 worktree 用 `CARGO_TARGET_DIR=<target 联接指向的目录>/wt-<worktree 名>`，合并后连同 worktree 一起删（规则在 CLAUDE.md「代码与工作副本」和 skill `weflow-pr`）。
- **sccache**（2026-11-20 起本机所有 Rust 项目的 rustc-wrapper）：新的 target 目录里第三方依赖从缓存取，不再整套重编。
  - `~/.cargo/config.toml`：`[build] rustc-wrapper = '<…>\sccache-wrap.exe'`。
  - **sccache-wrap**（源码在仓库的 `scripts/windows/sccache-wrap/`，安装方法写在它的 `//!` 里）是个小包装程序：去掉 `CARGO_TARGET_DIR`、`CARGO_BUILD_TARGET_DIR` 再调用 sccache。sccache 把几乎所有 `CARGO_` 环境变量算进缓存键（mozilla/sccache#2494，0.19.0 未修），设了 `CARGO_TARGET_DIR` 的编译换个目录就零命中。上游修好后可以去掉它，直接指向 sccache。
  - sccache 的配置 `%APPDATA%\Mozilla\sccache\config\config`：`[cache.disk] dir = '<目录>'`，上限按盘的大小定（原机器 256 GiB）。`sccache --show-stats` 看命中率；`--stop-server` 后清零计数。
  - 单条命令关掉：`RUSTC_WRAPPER= cargo …`。怀疑缓存造成奇怪的编译结果时，先这样重编对比。
  - 缓存不了：增量编译的工作区 crate、过程宏、构建脚本本身、所有 bin crate、链接；C 代码（cc）也不经过它。weflow-cli 只有 bin，构建脚本写进的版本号和提交号不会被旧缓存带进 release。
  - 缓存目录和 target 一样要加进 Defender 的排除项，并拒绝基准 runner 的账户访问（[[bench-machine]]）。
- 清理：按 CLAUDE.md 用 `cargo sweep` 清过期的产物，不为了腾空间直接 `cargo clean`。
- 2026-12-12 项目停止更新后，原机器上的 target 目录、sccache（连同缓存和 rustc-wrapper 的配置）和 WSL 里的编译目录都已删除。

## WSL 里编译 Linux

所有 Linux 编译（release、debug、check、test、clippy）都在 WSL 里做，不在 Windows 上交叉编译；通用的坑见 skill `weflow-cross-platform`。

- 命令：`wsl -d Ubuntu -e bash -lc '. ~/.cargo/env; cd /mnt/c/<仓库路径> && RUSTC_WRAPPER= CARGO_TARGET_DIR=$HOME/wf-target cargo <build|test|clippy …>'`。`RUSTC_WRAPPER=`：在 `/mnt/c` 下编译会读到 Windows 用户的 cargo 配置，里面的 sccache-wrap 是 Windows 程序。worktree 用 `~/wf-target-wt-<名>`，用完删。
- WSL 里的目录：`~/wf-target`（日常）、`~/wf-target-prof`（帧指针加 line-tables 的测量版）；评估编译配置时临时建的（如 `~/wf-target-lto`）评估完删掉。`~/wf-prof` 放基准账号和对比用的二进制，`~/wf-web` 是网页依赖的缓存。WSL 里装了 cargo-sweep，用它整理 `~/wf-target`。
- 产出的二进制复制到 Windows 侧后删掉 WSL 里的；迭代用 debug，正式产物或测性能才编 release。perf 的数据文件放 WSL 自己的文件系统里（写到 `/mnt/` 下会失败）。
- Bun 在 `~/.bun/bin`。从 Git Bash 调用 wsl.exe 时要加 `MSYS_NO_PATHCONV=1`，否则 `/home/...` 会被改写成 Windows 路径，`rm` 静默地什么也没删；删完用 `ls` 核对。
- 压缩 WSL 的虚拟磁盘（`%LOCALAPPDATA%\wsl\{…}\ext4.vhdx`，原机器从 98 GiB 压到 49.5 GiB）：WSL 里以 root 运行 `fstrim -v /` → `wsl --shutdown` → 管理员运行 `diskpart /s <脚本>`（`select vdisk file=…`、`attach vdisk readonly`、`compact vdisk`、`detach vdisk`），约 1 分钟。没有 Hyper-V 时没有 `Optimize-VHD`。不用 `--set-sparse`（WSL 标为可能损坏数据）。
