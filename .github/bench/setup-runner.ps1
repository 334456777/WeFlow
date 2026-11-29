<#
.SYNOPSIS
  把这台 Windows 电脑设成 bench.yml 的基准 runner（#601、#603）。以管理员身份运行一次。

.DESCRIPTION
  - 一个专用的本地账户（不是管理员），以服务的方式运行 GitHub Actions runner，作业因此既读不到你的用户文件夹
    （微信的数据在那里），也读不到 -Protect 给出的文件夹（明确拒绝这个账户访问）
  - -RunnerDir 里的 runner（发布满 3 天的最新稳定版，下载后与 GitHub 公布的摘要核对），
    以 weflow-bench 标签注册到仓库
  - -BenchDir，runner 自己的文件夹（账号、二进制、编译缓存、Rust），以 WEFLOW_BENCH_DIR 写在 runner 的 .env 里
    （bench.yml 的步骤按完整路径调用 Git for Windows 的 bash，并把 Git 加进自己的 PATH，runner 的 PATH 里不需要 Git）
  - 把 -BenchDir 和 runner 的工作文件夹加入 Microsoft Defender 的排除项：
    实时扫描基准测试写出的文件会给计时带来噪声（在那里编译的都是本仓库自己的代码）
  注册令牌在仓库的 Settings > Actions > Runners > New self-hosted runner 里取得，或者用
  `gh api -X POST repos/334456777/WeFlow/actions/runners/registration-token -q .token` 取得，一小时内有效。
  再次运行会更新这些文件夹和 .env，并重新注册 runner（--replace）。

.EXAMPLE
  .\setup-runner.ps1 -Token <令牌> -BenchDir E:\weflow-bench -Protect E:\weflow-target
#>
param(
  [Parameter(Mandatory)] [string] $Token,
  [string] $BenchDir = 'E:\weflow-bench',
  [string] $RunnerDir = 'C:\actions-runner-weflow',
  [string] $Account = 'weflow-bench',
  [string] $Repository = '334456777/WeFlow',
  # 除了各个用户文件夹（默认就读不到）以外，runner 的账户不能读的文件夹
  [string[]] $Protect = @(),
  # 同时把电脑的电源计划切换为「高性能」
  [switch] $HighPerformance
)
$ErrorActionPreference = 'Stop'

$principal = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
  throw 'Run this script as an administrator.'
}
$bash = 'C:\Program Files\Git\bin\bash.exe'
if (-not (Test-Path $bash)) { throw "Git for Windows is not installed for all users ($bash): install it first." }
$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
if (-not (Test-Path $vswhere) -or -not (& $vswhere -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath)) {
  throw 'The MSVC build tools (Visual Studio or Build Tools with "Desktop development with C++") are not installed.'
}

# ---- 账户 ----
# 不需要任何人知道的随机密码，由服务保存；每类字符各有一个，满足任何复杂度策略
$chars = 'ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789!#%+-=?@^_'
$password = 'Aa1!' + -join (1..32 | ForEach-Object { $chars[[Security.Cryptography.RandomNumberGenerator]::GetInt32($chars.Length)] })
$secure = ConvertTo-SecureString $password -AsPlainText -Force
if (Get-LocalUser -Name $Account -ErrorAction SilentlyContinue) {
  Set-LocalUser -Name $Account -Password $secure -PasswordNeverExpires $true
} else {
  New-LocalUser -Name $Account -Password $secure -PasswordNeverExpires -UserMayNotChangePassword `
    -Description 'Runs the WeFlow benchmark runner (bench.yml)' | Out-Null
}
Write-Host "account $Account ready"

# ---- 文件夹 ----
foreach ($dir in @($BenchDir, $RunnerDir)) {
  New-Item -ItemType Directory -Force $dir | Out-Null
  icacls $dir /grant "${Account}:(OI)(CI)F" /T /Q | Out-Null
}
foreach ($dir in $Protect) {
  if (Test-Path $dir) {
    icacls $dir /deny "${Account}:(OI)(CI)F" /Q | Out-Null
    Write-Host "denied $Account on $dir"
  }
}
# Git 的文件夹可能被别的工具的沙箱去掉了 Users 组的权限：按账户名授予它读取和运行的权限
icacls 'C:\Program Files\Git' /grant "${Account}:(OI)(CI)RX" /T /Q | Out-Null
Add-MpPreference -ExclusionPath $BenchDir, (Join-Path $RunnerDir '_work')
Write-Host "Defender exclusions: $BenchDir, $(Join-Path $RunnerDir '_work')"
if ($HighPerformance) {
  powercfg /setactive SCHEME_MIN
  Write-Host 'power plan: High performance'
}

# ---- runner 程序 ----
$cutoff = (Get-Date).ToUniversalTime().AddDays(-3)
# 先存进变量：直接接到管道上时，JSON 数组会作为一个对象传下去
$releases = Invoke-RestMethod 'https://api.github.com/repos/actions/runner/releases?per_page=20'
$release = $releases | Where-Object { -not $_.prerelease -and -not $_.draft -and ([datetime]$_.published_at).ToUniversalTime() -lt $cutoff } |
  Select-Object -First 1
$asset = $release.assets | Where-Object { $_.name -like 'actions-runner-win-x64-*.zip' } | Select-Object -First 1
if (-not $asset) { throw 'no Windows x64 runner found in the releases' }
if (-not (Test-Path (Join-Path $RunnerDir 'config.cmd'))) {
  $zip = Join-Path $env:TEMP $asset.name
  Invoke-WebRequest $asset.browser_download_url -OutFile $zip
  $want = ($asset.digest -replace '^sha256:', '').ToUpper()
  $got = (Get-FileHash $zip -Algorithm SHA256).Hash
  if (-not $want -or $want -ne $got) { Remove-Item $zip; throw "the runner download does not match its digest ($got)" }
  Expand-Archive $zip -DestinationPath $RunnerDir -Force
  Remove-Item $zip
  Write-Host "runner $($release.tag_name) unpacked in $RunnerDir"
}

Push-Location $RunnerDir
try {
  & .\config.cmd --unattended --replace --url "https://github.com/$Repository" --token $Token `
    --name "weflow-bench-$env:COMPUTERNAME" --labels weflow-bench --work _work `
    --runasservice --windowslogonaccount ".\$Account" --windowslogonpassword $password
  if ($LASTEXITCODE) { throw "config.cmd failed ($LASTEXITCODE)" }
  # 作业能看到的：基准文件夹
  Set-Content -Encoding ascii .env "WEFLOW_BENCH_DIR=$BenchDir"
  icacls $RunnerDir /grant "${Account}:(OI)(CI)F" /T /Q | Out-Null
  Get-Service -Name 'actions.runner.*' | Where-Object { $_.BinaryPathName -like "*$RunnerDir*" } | Restart-Service
} finally {
  Pop-Location
}
$password = $null
Write-Host "done: the runner weflow-bench-$env:COMPUTERNAME runs as $Account; check it at https://github.com/$Repository/settings/actions/runners"
