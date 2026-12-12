# 截下虚拟机 macos26 里微信的登录框（二维码），放大两倍存成工作区 temp\macvm\wechat-qr.png，打印路径，
# 再用 SendUserFile 发给用户扫码。微信每隔几分钟会自己换一张二维码，所以要现截现发。
# 登录框在 1920×1080 画面正中（820,290）-（1100,670）；窗口挪过或大小不同时用 -Rect 指定。
param([int[]]$Rect = @(820, 290, 1100, 670))
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
$shot = (& (Join-Path $PSScriptRoot 'qmp.ps1') shot | Select-Object -Last 1).Split(' ')[0]
$src = [System.Drawing.Bitmap]::new($shot)
try {
  $w = $Rect[2] - $Rect[0]
  $h = $Rect[3] - $Rect[1]
  $crop = $src.Clone([System.Drawing.Rectangle]::new($Rect[0], $Rect[1], $w, $h), $src.PixelFormat)
  $big = [System.Drawing.Bitmap]::new($w * 2, $h * 2)
  $g = [System.Drawing.Graphics]::FromImage($big)
  # 最近邻放大，二维码的边缘保持清楚
  $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::NearestNeighbor
  $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::Half
  $g.DrawImage($crop, 0, 0, $w * 2, $h * 2)
  $out = Join-Path $PSScriptRoot '..\..\..\temp\macvm\wechat-qr.png'
  $big.Save($out, [System.Drawing.Imaging.ImageFormat]::Png)
  $g.Dispose()
  $big.Dispose()
  $crop.Dispose()
  $out
} finally {
  $src.Dispose()
}
