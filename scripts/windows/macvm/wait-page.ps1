# 等虚拟机 macos26 的画面换页：先截一张基准，之后每 3 秒截一次，按网格取样和基准比较；
# 变了的取样点超过一定比例（换了页面或弹了对话框，而不只是输入框里多了几个圆点），
# 且连续两次画面相同（动画放完）就退出。用来等用户在画面里点完按钮、输完密码。
# -Region x0,y0,x1,y1：只比较这个矩形（如微信的登录框），别处的变化（通知横幅）不算
param([double]$ChangedShare = 0.05, [int]$MaxMinutes = 480, [int[]]$Region)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
$qmp = Join-Path $PSScriptRoot 'qmp.ps1'
$probe = Join-Path $PSScriptRoot '..\..\..\temp\macvm\shots\probe.png'   # qmp.ps1 hash 的截屏

function Get-Samples {
  $bmp = [System.Drawing.Bitmap]::new($probe)
  try {
    $list = [System.Collections.Generic.List[int]]::new()
    $x0, $y0, $x1, $y1 = if ($Region) { $Region } else { 0, 0, $bmp.Width, $bmp.Height }
    $step = if ($Region) { 8 } else { 16 }
    for ($y = $y0 + 5; $y -lt [math]::Min($y1, $bmp.Height); $y += $step) {
      for ($x = $x0 + 5; $x -lt [math]::Min($x1, $bmp.Width); $x += $step) {
        $list.Add($bmp.GetPixel($x, $y).ToArgb())
      }
    }
    return , $list.ToArray()
  } finally {
    $bmp.Dispose()
  }
}

$null = & $qmp hash
$base = Get-Samples
$start = Get-Date
$prevHash = ''
while ($true) {
  Start-Sleep 3
  try {
    $hash = & $qmp hash | Select-Object -Last 1
  } catch {
    continue
  }
  $cur = Get-Samples
  $changed = 0
  for ($i = 0; $i -lt $cur.Length; $i++) {
    $a = $base[$i]
    $b = $cur[$i]
    $d = [math]::Abs((($a -shr 16) -band 255) - (($b -shr 16) -band 255)) + [math]::Abs((($a -shr 8) -band 255) - (($b -shr 8) -band 255)) + [math]::Abs(($a -band 255) - ($b -band 255))
    if ($d -gt 30) { $changed++ }
  }
  $share = $changed / $cur.Length
  if ($share -ge $ChangedShare -and $hash -eq $prevHash) {
    Write-Output ('{0} 画面换了（{1:P0} 的取样点变化）' -f (Get-Date -Format HH:mm:ss), $share)
    exit 0
  }
  $prevHash = $hash
  if (((Get-Date) - $start).TotalMinutes -ge $MaxMinutes) { Write-Output "已经等了 $MaxMinutes 分钟"; exit 3 }
}
