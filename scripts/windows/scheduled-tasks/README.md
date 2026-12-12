# Windows 计划任务

维护期间在基准 runner 所在的 Windows 电脑上运行的三个计划任务。这里是 2026-12-12 导出的定义，导出时三个任务都已停用（`Enabled` 为 `false`）；导出时去掉了用户的 SID、注册者和本机的路径。

| 任务 | 做什么 | 生成它的脚本 | 登录方式 |
|---|---|---|---|
| `WeFlow benchmark night run` | 每天日本时间 23:25 发起 `bench.yml` 的夜间运行，测量夜间队列（[#1001](https://github.com/334456777/WeFlow/issues/1001)） | [`.github/bench/night.ps1`](../../../.github/bench/night.ps1) | Interactive：读 gh 的登录 |
| `WeFlow benchmark calibration` | 每六周的周五 02:40 在真实账号上校准基准账号的 profile（[#605](https://github.com/334456777/WeFlow/issues/605)） | [`.github/bench/calibrate.ps1`](../../../.github/bench/calibrate.ps1) | S4U：不必登录，要读真实账号的配置 |
| `WeFlow memory weekly` | 每周二 03:00 前后整理 Claude Code 的记忆，需要时开 CLAUDE.md 和 skill 的 PR | [`claude-memory-weekly.ps1`](claude-memory-weekly.ps1) | Interactive：git 和 gh 的凭据在 Windows 凭据管理器里 |

## 注册

用各自的脚本注册，不要直接导入 XML：脚本按当前用户和本机的路径生成任务。

```powershell
pwsh -NoProfile -File .github/bench/night.ps1 -Register
pwsh -NoProfile -File .github/bench/calibrate.ps1 -Register -BenchDir <基准目录> -Config <weflow 的 config.json>
pwsh -NoProfile -File scripts/windows/scheduled-tasks/claude-memory-weekly.ps1 -Register
```

- 从主工作副本注册：任务记下的是脚本的路径，从 worktree 注册的话，worktree 删掉后任务就找不到脚本。
- `calibrate.ps1` 的 S4U 任务用普通权限启用、停用会被拒绝，要在管理员终端里 `Enable-ScheduledTask` / `Disable-ScheduledTask`；另外两个普通权限即可。
- 基准 runner 和这两个基准任务的整体配置见 [`.claude/memory/bench-machine.md`](../../../.claude/memory/bench-machine.md)。

## XML 里的占位符

XML 只作对照。要导入时把 `{{…}}` 换成本机的值，用 `Register-ScheduledTask -Xml (Get-Content <文件> -Raw) -TaskName <名字> -User <用户>` 导入，再按需启用。

| 占位符 | 值 |
|---|---|
| `{{REPO}}` | 仓库主工作副本的路径 |
| `{{PWSH}}` | PowerShell 7 的 `pwsh.exe` |
| `{{GH}}` | GitHub CLI 的 `gh.exe` |
| `{{BENCH_DIR}}` | 基准目录（runner 的 `.env` 里 `WEFLOW_BENCH_DIR` 的值） |
| `{{APPDATA}}`、`{{LOCALAPPDATA}}` | 注册者的 `%APPDATA%`、`%LOCALAPPDATA%` |
