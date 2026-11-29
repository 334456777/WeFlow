<#
.SYNOPSIS
  从基准 runner 所在的电脑发起 bench.yml 的夜间运行（#1001）；带 -Register 时把自己设成计划任务，
  每天日本时间 23:25 运行。

.DESCRIPTION
  在默认分支上手动发起一次不带提交的 bench.yml 运行，也就是夜间运行：它的 queue 作业等到日本时间 23:30，
  把带 bench 标签的 PR 排进队列，然后测量队列（.github/scripts/bench_queue.py）。
  同一晚稍后再发起的夜间运行不占用 runner。

  它以你登录 GitHub CLI 的身份（gh auth login）使用 gh，令牌保存在你的 Windows 凭据里，因此计划任务只在你登录
  Windows 时运行，否则任务计划程序不会启动它。没有运行的夜晚（你没有登录，或者电脑关着）不会在你登录或开机后补上，
  队列等到下一晚。没有 gh、gh 没有登录，或者 GitHub 拒绝 gh 的登录时，它什么也不发起。每次运行做了什么
  （包括中断它的错误）都追加到 -Log，这是计划任务的运行留下的唯一记录：conhost --headless 不论脚本怎样退出，
  交给任务计划程序的都是 0，任务的「上次运行结果」只说明 pwsh 有没有启动。

.EXAMPLE
  .\night.ps1             # 立即运行一次
  .\night.ps1 -Register   # 每天日本时间 23:25，在你登录时运行，并唤醒电脑
#>
param(
  [string] $Repository = '334456777/WeFlow',
  [string] $Log = (Join-Path $env:LOCALAPPDATA 'weflow-bench\night.log'),
  [string] $Gh = (Get-Command gh -ErrorAction SilentlyContinue).Source,
  [switch] $Register
)
$ErrorActionPreference = 'Stop'

if ($Register) {
  if (-not $Gh) { throw 'no gh on PATH: install the GitHub CLI and run gh auth login first' }
  # 日本时间 23:25（日本没有夏令时）换算成这台电脑的时区
  $at = [DateTime]::SpecifyKind([DateTime]::UtcNow.Date.AddHours(14).AddMinutes(25), 'Utc').ToLocalTime()
  # conhost --headless：不弹出控制台窗口打断你正在做的事
  $run = "`"$((Get-Command pwsh).Source)`" -NoProfile -ExecutionPolicy Bypass -File `"$PSCommandPath`"" +
    " -Repository $Repository -Log `"$Log`" -Gh `"$Gh`""
  $action = New-ScheduledTaskAction -Execute (Join-Path $env:WINDIR 'System32\conhost.exe') -Argument "--headless $run"
  $trigger = New-ScheduledTaskTrigger -Daily -At $at
  # Interactive：只在你登录时运行，只有这时才读得到你的 Windows 凭据和 gh 的登录
  $principal = New-ScheduledTaskPrincipal -UserId "$env:USERDOMAIN\$env:USERNAME" -LogonType Interactive `
    -RunLevel Limited
  # 把电脑从睡眠中唤醒；不加 -StartWhenAvailable，错过的夜晚不会在电脑恢复后补跑
  $settings = New-ScheduledTaskSettingsSet -WakeToRun -ExecutionTimeLimit (New-TimeSpan -Minutes 30)
  Register-ScheduledTask -TaskName 'WeFlow benchmark night run' -Action $action -Trigger $trigger `
    -Principal $principal -Settings $settings -Force | Out-Null
  Write-Host "registered: WeFlow benchmark night run, every day at $($at.ToString('HH:mm')) (23:25 in Japan)"
  return
}

New-Item -ItemType Directory -Force (Split-Path $Log) | Out-Null
function Say([string] $line) {
  $stamped = "$(Get-Date -Format 'yyyy-MM-dd HH:mm') $line"
  Write-Host $stamped
  Add-Content -Path $Log -Value $stamped
}

try {
  # 计划任务传来的是注册时的 gh，更新或重新安装后它可能已经换了位置
  if (-not $Gh -or -not (Test-Path -LiteralPath $Gh -PathType Leaf)) {
    Say "nothing started: no gh$(if ($Gh) { " at $Gh" })"
    exit 1
  }
  # 不用网络（网络可能还没恢复）检查 gh 有没有登录；令牌本身不输出到任何地方
  & $Gh auth token --hostname github.com *> $null
  if ($LASTEXITCODE -ne 0) {
    Say 'nothing started: gh holds no login to github.com'
    exit 1
  }

  # 不带提交就是夜间运行；不提示输入参数
  $env:GH_PROMPT_DISABLED = '1'
  # 电脑唤醒后，网络可能要过一会儿才恢复
  foreach ($attempt in 1..6) {
    $out = (& $Gh workflow run bench.yml --repo $Repository -f commits= 2>&1 | Out-String).Trim()
    if ($LASTEXITCODE -eq 0) {
      Say "started the night's run of bench.yml"
      exit 0
    }
    # GitHub 拒绝的登录（过期或被撤销）再试也会被拒绝
    if ($out -match 'HTTP 401|Bad credentials') {
      Say "nothing started: GitHub refused gh's login ($out)"
      exit 1
    }
    Say "attempt $attempt failed: $out"
    if ($attempt -lt 6) { Start-Sleep -Seconds 30 }
  }
  exit 1
} catch {
  Say "nothing started: $_"
  exit 1
}
