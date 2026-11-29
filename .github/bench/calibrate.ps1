<#
.SYNOPSIS
  在真实账号上校准基准账号的 profile（#605）；带 -Register 时把自己设成每六周运行一次的计划任务。以配置了真实账号的
  WeFlow 所属的用户运行，不能以 runner 的账户运行。

.DESCRIPTION
  在自己的 clone（-BenchDir\calibrate）里用最新的 main 编译 account_profile_probe，再带 --calibrate 对 WeFlow
  的配置运行它：profile 中有某一部分的变化超过探针的阈值时，用新的 profile（只有比例和大小）替换
  -BenchDir\profile\profile.json。不打印账号的任何内容，只输出是否更换、变化的部分有几项和 profile 的哈希。配置只读，
  其中的密钥不会离开它。bench.yml 从下一次运行起用这个 profile 生成基准账号：新的 profile 就是新的环境，
  它的结果只与同一环境的结果比较，旧环境的结果保持不变。

  不给 -Config 时用 weflow 自己读的配置文件：`weflow config set config_path` 选定的文件，否则是 config.json，位于
  WEFLOW_HOME，没有设置时位于 %APPDATA% 下 weflow 的文件夹。-Register 把注册时找到的路径记进计划任务，因此执行
  `weflow config set config_path` 之后要重新注册。

  runner 的账户（-RunnerAccount）可以读 -BenchDir\profile，只有你能写。每次运行输出的内容追加到
  -BenchDir\profile\calibrate.log。

  换了 profile 之后这里不必再做什么：bench.yml 的夜间运行（日本时间 23:30）发现 profile 变了，
  会先在新环境里补测正式版、它们的发布说明和带 `bench` 标签的 PR（#688、#1254），见 Wiki「测试与基准」的
  「更换 profile 后的补测」。

.EXAMPLE
  .\calibrate.ps1                 # 立即运行一次
  .\calibrate.ps1 -Register       # 每六周一次，周五 02:40，不论你是否登录都运行，并唤醒电脑
#>
param(
  [string] $BenchDir = 'E:\weflow-bench',
  [string] $Config,
  [string] $RunnerAccount = 'weflow-bench',
  [string] $Repository = 'https://github.com/334456777/WeFlow.git',
  [switch] $Register
)
$ErrorActionPreference = 'Stop'

# weflow 读的配置文件（crates/weflow-core/src/config.rs）：weflow 的目录里的 `config_path` 文件写了路径时是那个文件，
# 否则是 config.json。WEFLOW_HOME 不为空时 weflow 的目录就是它，否则是 %APPDATA% 下的 weflow。
function Get-WeflowConfig {
  $folder = if ([string]::IsNullOrWhiteSpace($env:WEFLOW_HOME)) { Join-Path $env:APPDATA 'weflow' } else { $env:WEFLOW_HOME }
  $pointer = Join-Path $folder 'config_path'
  if (Test-Path -LiteralPath $pointer -PathType Leaf) {
    $chosen = Get-Content -LiteralPath $pointer -Raw -Encoding utf8
    if (-not [string]::IsNullOrWhiteSpace($chosen)) { return $chosen.Trim() }
  }
  Join-Path $folder 'config.json'
}
if (-not $Config) { $Config = Get-WeflowConfig }

if ($Register) {
  $action = New-ScheduledTaskAction -Execute (Get-Command pwsh).Source `
    -Argument "-NoProfile -ExecutionPolicy Bypass -File `"$PSCommandPath`" -BenchDir `"$BenchDir`" -Config `"$Config`""
  $trigger = New-ScheduledTaskTrigger -Weekly -WeeksInterval 6 -DaysOfWeek Friday -At 02:40
  # S4U：不论你是否登录都运行，且不保存你的密码
  $principal = New-ScheduledTaskPrincipal -UserId "$env:USERDOMAIN\$env:USERNAME" -LogonType S4U -RunLevel Limited
  # 把电脑从睡眠中唤醒；关机时错过的运行在开机后补上
  $settings = New-ScheduledTaskSettingsSet -StartWhenAvailable -WakeToRun -ExecutionTimeLimit (New-TimeSpan -Hours 3)
  Register-ScheduledTask -TaskName 'WeFlow benchmark calibration' -Action $action -Trigger $trigger `
    -Principal $principal -Settings $settings -Force | Out-Null
  Write-Host 'registered: WeFlow benchmark calibration, every six weeks on Friday at 02:40'
  return
}

$work = Join-Path $BenchDir 'calibrate'
$profileDir = Join-Path $BenchDir 'profile'
New-Item -ItemType Directory -Force $work, $profileDir | Out-Null
# 你可以写，runner 只能读
icacls $profileDir /inheritance:r /grant:r "${env:USERNAME}:(OI)(CI)F" 'SYSTEM:(OI)(CI)F' `
  'Administrators:(OI)(CI)F' "${RunnerAccount}:(OI)(CI)RX" /Q | Out-Null
$log = Join-Path $profileDir 'calibrate.log'

function Say([string] $line) {
  $stamped = "$(Get-Date -Format 'yyyy-MM-dd HH:mm') $line"
  Write-Host $stamped
  Add-Content -Path $log -Value $stamped
}

# 中断运行的错误也写进日志：计划任务的一次运行只留下这个日志
try {
  if (-not (Test-Path $Config)) { throw "no WeFlow config at $Config" }
  $src = Join-Path $work 'src'
  if (-not (Test-Path (Join-Path $src '.git'))) {
    git clone --quiet --depth 1 $Repository $src
  } else {
    git -C $src fetch --quiet --depth 1 origin main
    git -C $src checkout --quiet --force FETCH_HEAD
  }
  if ($LASTEXITCODE) { throw 'could not get main' }
  $env:CARGO_TARGET_DIR = Join-Path $work 'target'
  cargo build --quiet --release --manifest-path (Join-Path $src 'Cargo.toml') -p weflow-core --example account_profile_probe
  if ($LASTEXITCODE) { throw 'could not build account_profile_probe' }
  $probe = Join-Path $env:CARGO_TARGET_DIR 'release\examples\account_profile_probe.exe'
  $out = & $probe $Config --calibrate (Join-Path $profileDir 'profile.json') 2>&1
  $code = $LASTEXITCODE
  # 校准模式下探针的输出不含账号的任何数字；错误只保留第一行
  foreach ($line in @($out)) { Say "$line".Split("`n")[0] }
  if ($code) { Say "the probe failed ($code)"; exit $code }
} catch {
  # 与探针自己的错误一样，只保留第一行
  Say "failed: $("$_".Split("`n")[0])"
  exit 1
}
