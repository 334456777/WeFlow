---
name: weflow-cross-platform
description: 检查 WeFlow 在 Windows、Linux、macOS 之间的差异：只在部分平台编译的文件、依赖 cfg!(windows) 或路径分隔符的测试、只给某个平台用的 import，在 Windows 上用 WSL 编译和测试 Linux、对 macOS 的两个目标跑 clippy，以及接手只在一个平台上编译过的分支（如云端会话的分支）时逐个提交检查。改平台相关的代码、改公开函数的签名、写平台相关的测试、接手别处推送的分支时使用。
---

# 跨平台检查

CI 在三个平台上的分工见 Wiki [发布与 CI#工作流](https://github.com/334456777/WeFlow/wiki/发布与-CI#工作流)，Windows 上在 WSL 里编译 Linux 版见 [开发指南#构建命令](https://github.com/334456777/WeFlow/wiki/开发指南#构建命令)。

## 在别的平台上检查

哪些改动要在对应的平台上检查，见 [CLAUDE.md](../../../CLAUDE.md) 的「Rust」一节。

- 改了公开函数的签名或返回类型时，先 `grep -rln '#!\[cfg(' crates` 找出只在部分平台编译的文件，再在对应的平台上运行 `cargo clippy -p weflow-core -p weflow-cli --all-targets -- -D warnings`。
- 依赖 `cfg!(windows)`、路径分隔符或符号链接的测试：`\` 在 Unix 上是普通的文件名字符，在 Windows 上通过的测试在 Linux 和 macOS 上可能失败。推送前在另一个平台上运行受影响的测试（如 `cargo test -p weflow-core --lib backup`）。
- 只给某个平台的测试用的 `use` 写进那个测试函数里，不放在文件顶部，否则另一个平台会报未使用的 import。
- macOS 专属的代码在 Windows 上能做类型检查和 clippy，见下面的[「Windows 上检查 macOS 的代码」](#windows-上检查-macos-的代码)；它的测试只在 CI 的 macOS 上运行：`make ci (macos-15)` 是 Apple Silicon，`make ci (macos-15-intel)` 是 Intel。只在一种架构上编译的代码（如只在 Intel Mac 编译的 `macos_key_helper/dtrace.rs`，`cfg(all(target_os = "macos", target_arch = "x86_64"))`）只由对应的任务编译和测试，改它时对相应的目标做这项检查。
- 开启新的 lint 时，`cargo clippy --fix` 只改本机编译到的代码：先 `grep -rln 'target_os = "macos"' crates` 找出 macOS 专属的文件和片段，按新规则改完，再对两个 macOS 的目标跑一次 clippy，否则 macOS 的 CI 才报出来。
- 参数只在某个平台或架构的分支里用到时，其他平台会报未使用的参数：用 `#[cfg_attr(not(<条件>), expect(unused_variables, reason = "..."))]`，参照 `services/key.rs` 的 `scan_image_memory`。

## Windows 上检查 macOS 的代码

在 Windows 上对 `aarch64-apple-darwin` 和 `x86_64-apple-darwin` 跑 clippy，推送前就能查出只在 macOS 编译的代码的问题：

1. 装两个目标的标准库：`rustup target add aarch64-apple-darwin x86_64-apple-darwin`。不需要 macOS 的 SDK。
2. 依赖的构建脚本用 `cc` 编译 C 代码（SQLite、zstd、SILK 等），Windows 上没有能编译这两个目标的编译器：换成只生成空目标文件和空静态库的替身。clippy 只生成元数据、不链接，空的库就够了。在 Git Bash 里：

   ```sh
   export CARGO_TARGET_DIR=<只用于这项检查的 target 目录>
   stub=$CARGO_TARGET_DIR/apple-stub
   mkdir -p "$stub"
   printf '!<arch>\n' > "$stub/empty.a"
   printf '%s\r\n' '@echo off' ':next' 'if "%~1"=="" exit /b 0' 'if "%~1"=="-o" type nul > "%~2"' 'shift' 'goto next' > "$stub/cc.bat"
   printf '%s\r\n' '@echo off' 'copy /y "%~dp0empty.a" "%~2" >nul' > "$stub/ar.bat"
   for t in aarch64_apple_darwin x86_64_apple_darwin; do
     export "CC_$t=$(cygpath -w "$stub/cc.bat")" "AR_$t=$(cygpath -w "$stub/ar.bat")"
   done
   cargo clippy --workspace --all-targets --target aarch64-apple-darwin -- -D warnings
   cargo clippy --workspace --all-targets --target x86_64-apple-darwin -- -D warnings
   ```

   - `cc.bat` 在参数里遇到 `-o <文件>` 时建一个空文件；`ar.bat` 把第二个参数（`ar cq <库> …`、`ar s <库>` 里的库）写成只有 `!<arch>` 头的空归档。构建脚本在 Windows 上要能直接运行替身，所以写成批处理，路径用 `cygpath -w` 转成 Windows 的写法。
   - 不用设 `SDKROOT` 和 `MACOSX_DEPLOYMENT_TARGET`：对 macOS 的目标，`cc` 只在编译器是 Xcode 的 clang 时运行 `xcrun` 找 SDK，没有设部署目标时取默认值，替身也不看这些参数。
   - `CARGO_TARGET_DIR` 用一个只做这项检查的目录，不与平时的构建共用：空的 C 库留在这个目录里，给出 `--target` 后构建脚本也按另一套参数编译。
3. 能查出：只在 macOS 编译的 Rust 代码的编译错误、未使用的 import 和参数、rustc 和 clippy 的 lint（与 CI 一样 `-D warnings`），两个目标分别覆盖只在 Apple Silicon 和只在 Intel Mac 编译的代码。查不出：链接、C 代码和运行时的行为。这项检查只做类型检查和 lint，不链接、不运行，测试的结果以 CI 的 `make ci (macos-15)` 和 `make ci (macos-15-intel)` 为准。

## Windows 上用 WSL

- 仓库里的符号链接（`AGENTS.md`、`.claude/skills`）要开启开发者模式并设 `core.symlinks` 才会检出为链接，见 Wiki [开发指南#Windows 上的符号链接](https://github.com/334456777/WeFlow/wiki/开发指南#windows-上的符号链接)；没有生效时 `make docs-check` 的 `symlinks_are_checked_out_as_links` 失败。
- Linux 的编译和测试在 WSL 里做，target 目录放在 WSL 自己的磁盘上（如 `$HOME/wf-target`），比放在 `/mnt/c` 下快得多；worktree 用单独的 WSL target 目录，用完删除。需要的 Linux 二进制复制到 Windows 侧，用完删除，增量缓存保留。
- Windows 侧的 cargo 配置了 `rustc-wrapper`（如 sccache）时，WSL 里的 cargo 会沿目录向上读到 `/mnt/c/Users/<用户>/.cargo/config.toml`，报找不到那个 `.exe`：在 WSL 的命令前加 `RUSTC_WRAPPER=`。
- 经 `wsl.exe` 传含 `|`、多层引号或 `$()` 的命令会被截断或提前展开：写成脚本文件，再 `wsl.exe bash <脚本>`。从 Git Bash 调用时加 `MSYS_NO_PATHCONV=1`，否则 `/tmp/...` 这类参数会被改写成 Windows 路径。写在 `bash -lc '…'` 里的 `pkill -f` 会匹配并杀掉这个 bash 自己。
- 对 `//wsl.localhost/...` 下的仓库运行 git 会报 dubious ownership，在 WSL 里面运行。
- Windows 上建的 worktree 在 WSL 里用不了 git：它的 `.git` 文件写的是 Windows 路径（`gitdir: C:/…`），WSL 里的 git 报 not a git repository。要调用 git 的检查（如 `make docs-check` 里用 `git ls-files` 列出注释的几项）在 Windows 上运行，WSL 里只做编译和不依赖 git 的测试。
- 在 WSL 里测网页：把 `git ls-files -co --exclude-standard web` 列出的文件打包，解压到 WSL 的磁盘上再 `bun install --frozen-lockfile`，不在 `/mnt/c` 上安装依赖。

## 接手只在一个平台上编译过的分支

例如云端会话的分支只在 Linux 上编译、跑过 `make ci`，`#[cfg(windows)]` 的代码和只在 Windows 上编译的测试从没编译过。接手后，在自己的 worktree 里对 `origin/main..` 的每个提交运行 `cargo fmt --all -- --check` 和 `cargo clippy --workspace --all-targets -- -D warnings`（用单独的 `CARGO_TARGET_DIR`），修好再开 PR 或建 stack；否则 Windows 的 CI 会在每一层都编译失败。
