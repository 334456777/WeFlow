---
name: bench-machine
description: 基准 runner 所在 Windows 电脑的整体配置（专用账户、runner 服务、目录与权限、Defender 排除项、夜间运行和校准两个计划任务、环境与补测），配一台同样的性能测试机器时照做；以及 2026-12-12 关停的步骤
metadata:
  type: reference
---

`bench.yml` 在一台自托管的 Windows x64 电脑上测量（标签 `weflow-bench`）。各步的命令和坑在 skill `weflow-perf` 的「bench.yml（维护者）」，设计在 Wiki「测试与基准」；这里把一台机器上的各部分串起来。

## 配一台同样的机器

1. **准备**：Windows 11 x64，管理员权限；为所有用户安装 Git for Windows（`setup-runner.ps1` 按 `C:\Program Files\Git\bin\bash.exe` 找它）和带 C++ 工作负载的 Visual Studio Build Tools；PowerShell 7；GitHub CLI 并 `gh auth login`（夜间运行的计划任务要用）。
2. **目录**：一个给 runner 用的基准目录（以下称 `<bench>`，原机器放在机械硬盘上的一个 ReFS 开发驱动器里，和项目的编译缓存在同一个卷上）。编译缓存目录（见 [[build-caches]]）不能让 runner 的账户读到：它的内容会被链接进本机的编译产物。
3. **装 runner**：在管理员终端里运行

   ```powershell
   $token = gh api -X POST repos/334456777/WeFlow/actions/runners/registration-token -q .token
   .github/bench/setup-runner.ps1 -Token $token -BenchDir <bench> -Protect <编译缓存目录>,<sccache 目录> -HighPerformance
   ```

   它建一个不是管理员的本地账户 `weflow-bench`，在 `C:\actions-runner-weflow` 装 runner 并以这个账户的服务运行，把 `<bench>` 写进 runner 的 `.env`（`WEFLOW_BENCH_DIR`），把 `<bench>` 和 runner 的 `_work` 加进 Defender 的排除项，并明确拒绝这个账户访问 `-Protect` 给出的目录（`(OI)(CI)(N)`）。仓库的工作副本、编译缓存目录、sccache 目录要另外加进 Defender 的排除项（管理员终端，`Add-MpPreference -ExclusionPath`）。
4. **两个计划任务**（定义和注册见仓库的 `scripts/windows/scheduled-tasks/`）：
   - `night.ps1 -Register`：每天日本时间 23:25 发起夜间运行。`bench.yml` 没有定时运行，这是夜间队列唯一的入口；只在注册的用户已登录时运行，错过的夜晚不补发，结果追加到 `%LOCALAPPDATA%\weflow-bench\night.log`。
   - `calibrate.ps1 -Register -BenchDir <bench> -Config <真实账号的 weflow 配置>`：每六周在真实账号上校准基准账号的 profile，写到 `<bench>\profile\`（`profile.json`、`calibrate.log`，profile 只存在本机）。以真实账号的用户 S4U 运行，不能用 runner 的账户（读不到用户目录）。设成唤醒电脑、错过了开机后补跑（最长 3 小时）、用电池时不启动。
5. **第一次测量**：手动运行 `bench.yml`（关掉 `night`）测一次最新的正式版，核对 `gh-pages` 上 `bench/data/index.json` 出现了新环境。换了机器、操作系统的大版本或 profile 都会得到新的环境键，夜间运行会自动补测各个正式版（Wiki「测试与基准」#更换 profile 后的补测）。

## 用的时候

- 测量期间机器要安静：bench 交替测量时会报告其他进程占用的 CPU（`quiet`），差距接近时才能归因于代码。不要在同一台机器上同时编译、跑虚拟机或长时间的测量。
- 方案上不要依赖这台机器每晚必定在线：它不是托管 runner，夜里可能关机或睡眠，没测的请求留在队列里等下一晚。
- 不在多种形状的合成账号上测：2026-11-11 做过多形状基准（#610、PR #687），维护者认为不合适，已关闭并撤回，不再提这个方案。
- 在分支上试跑 bench 后，清理 `<bench>` 里新增的工具链和缓存（cargo、rustup、python、uv、venv、target）以及 `pending/`。

## 2026-12-12 关停

WeFlow 发布最后一版（见 [[project-status]]）后，这台机器上的基准设施按下面的顺序关停：

1. 停用三个计划任务（`Disable-ScheduledTask`；S4U 的校准任务要在管理员终端里停用），把定义导出到仓库的 `scripts/windows/scheduled-tasks/`。
2. 等最后一次手动运行的 `bench.yml`（v8.2.0 对 v8.1.1）测完、结果发布到 `gh-pages` 和发布说明。
3. 在仓库注销 runner（`gh api -X DELETE repos/334456777/WeFlow/actions/runners/<id>`，或在 runner 目录里 `config.cmd remove --token <移除令牌>`），停止并删除 runner 的 Windows 服务，删除 `C:\actions-runner-weflow`。
4. 删除本地账户 `weflow-bench` 和它的用户目录（管理员终端 `Remove-LocalUser weflow-bench`，再删 `Win32_UserProfile` 里它的那一项）。
5. 删除三个计划任务，移除 Defender 里这些目录的排除项。
6. 删除 `<bench>`（编译缓存、工具链、基准账号、校准的 profile、`pending/`），以及项目的编译缓存（[[build-caches]]）。

`gh-pages` 上的测量结果和查看页保留。要恢复时按上面「配一台同样的机器」重做。
