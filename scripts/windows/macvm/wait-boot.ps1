# 等虚拟机 macos26 走过纯黑的阶段（装系统、开机时的苹果标志和进度条）：每 30 秒截一次屏，
# 画面连续两次不再以纯黑为主（进了设置助理、桌面，或回到了恢复环境）就退出；
# 画面长时间不变（可能卡在 OpenCore 的引导菜单或内核报错）或总共等得太久也退出，截屏看是哪种。
param([double]$DarkShare = 0.7, [int]$StuckMinutes = 15, [int]$MaxMinutes = 75)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
$qmp = Join-Path $PSScriptRoot 'qmp.ps1'
$probe = Join-Path $PSScriptRoot '..\..\..\temp\macvm\shots\probe.png'   # qmp.ps1 hash 的截屏
$start = Get-Date
$lastHash = ''
$lastChange = $start
$lightRuns = 0
while ($true) {
  try {
    $hash = & $qmp hash | Select-Object -Last 1
  } catch {
    Write-Output "$(Get-Date -Format HH:mm:ss) 截屏失败：$_"
    Start-Sleep 30
    continue
  }
  $bmp = [System.Drawing.Bitmap]::new($probe)
  try {
    $n = 0
    $dark = 0
    for ($y = 5; $y -lt $bmp.Height; $y += 20) {
      for ($x = 5; $x -lt $bmp.Width; $x += 20) {
        $p = $bmp.GetPixel($x, $y)
        $n++
        if (0.2126 * $p.R + 0.7152 * $p.G + 0.0722 * $p.B -lt 12) { $dark++ }
      }
    }
  } finally {
    $bmp.Dispose()
  }
  $share = $dark / $n
  $now = Get-Date
  if ($hash -ne $lastHash) {
    $lastHash = $hash
    $lastChange = $now
  }
  Write-Output ('{0} 纯黑 {1:P0}' -f $now.ToString('HH:mm:ss'), $share)
  if ($share -lt $DarkShare) { $lightRuns++ } else { $lightRuns = 0 }
  if ($lightRuns -ge 2) { Write-Output '画面不再以纯黑为主'; exit 0 }
  if (($now - $lastChange).TotalMinutes -ge $StuckMinutes) { Write-Output "画面 $StuckMinutes 分钟没有变化"; exit 2 }
  if (($now - $start).TotalMinutes -ge $MaxMinutes) { Write-Output "已经等了 $MaxMinutes 分钟"; exit 3 }
  Start-Sleep 30
}
