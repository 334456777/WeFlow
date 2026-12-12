# 经 QMP 操作 reims-vgpu 虚拟机 macos26：截屏、移动和点击鼠标、按美式键盘键入文字、按组合键。
# 虚拟机里是 USB 平板（绝对坐标 0..32767）和 USB 键盘。每次运行连一次 QMP，做完一组动作就断开。
# 不需要 QEMU 的窗口：reims-ctl start macos26 --headless 时同样可用。
# 用法（可以在一次运行里接连写多组动作，用 + 隔开）：
#   qmp.ps1 shot                     截屏到工作区 temp\macvm\shots\NNN.png，打印路径和屏幕大小
#   qmp.ps1 hash                     截屏到 shots\probe.png，只打印 SHA256（判断画面变没变）
#   qmp.ps1 click X Y                在屏幕像素 (X,Y) 处单击左键（屏幕大小取上一次截屏的）
#   qmp.ps1 rclick X Y | dclick X Y  右键单击 | 双击
#   qmp.ps1 move X Y                 只移动鼠标
#   qmp.ps1 scroll X Y up|down N     在 (X,Y) 滚动 N 格（设置助理的列表里无效，那里用方向键）
#   qmp.ps1 type 文字                按美式键盘键入 ASCII 文字
#   qmp.ps1 key ret | key meta_l-q   按键或组合键（QEMU 的 qcode，用 - 连接；Command 是 meta_l）
#   qmp.ps1 wait 秒数
#   qmp.ps1 raw JSON                 发送任意 QMP 命令，打印返回值
param([Parameter(ValueFromRemainingArguments)][string[]]$Argv)
$ErrorActionPreference = 'Stop'
# reims-ctl 把 QMP 套接字放在 %TEMP%\reims-ctl\<虚拟机目录路径的 FNV-1a 哈希>.qmp，目录不变它就不变；
# 运行中的 QEMU 命令行里 -qmp unix:... 就是它。只开着一台虚拟机时取最新的那个，否则用 $env:MACVM_QMP 指定
$sock = $env:MACVM_QMP
if (-not $sock) {
  $sock = Get-ChildItem (Join-Path $env:TEMP 'reims-ctl') -Filter *.qmp -ErrorAction SilentlyContinue |
    Sort-Object LastWriteTime -Descending | Select-Object -First 1 -ExpandProperty FullName
}
if (-not $sock) { throw '找不到 QMP 套接字：虚拟机没有在运行？先 reims-ctl start macos26 --headless' }
# 截屏放在仓库工作区的 temp\macvm\shots（脚本在仓库的 scripts\windows\macvm 下）
$dir = Join-Path $PSScriptRoot '..\..\..\temp\macvm\shots'
$sizeFile = Join-Path $dir 'last-size.txt'
New-Item -ItemType Directory -Force $dir | Out-Null

$ep = [System.Net.Sockets.UnixDomainSocketEndPoint]::new($sock)
$s = [System.Net.Sockets.Socket]::new([System.Net.Sockets.AddressFamily]::Unix, [System.Net.Sockets.SocketType]::Stream, [System.Net.Sockets.ProtocolType]::Unspecified)
try {
  $s.Connect($ep)
} catch {
  throw "连不上 QMP（$sock）：虚拟机 macos26 没有在运行？先 reims-ctl start macos26 --headless"
}
$ns = [System.Net.Sockets.NetworkStream]::new($s, $true)
$reader = [System.IO.StreamReader]::new($ns, [System.Text.UTF8Encoding]::new($false))
$writer = [System.IO.StreamWriter]::new($ns, [System.Text.UTF8Encoding]::new($false))
$writer.AutoFlush = $true
$null = $reader.ReadLine()

function Invoke-Qmp($obj) {
  $writer.WriteLine(($obj | ConvertTo-Json -Depth 10 -Compress))
  while ($true) {
    $line = $reader.ReadLine()
    if ($null -eq $line) { throw 'QMP 连接断开了' }
    $o = $line | ConvertFrom-Json
    $names = $o.PSObject.Properties.Name
    if ($names -contains 'error') { throw "QMP 报错：$($o.error.desc)" }
    if ($names -contains 'return') { return $o.return }
  }
}
Invoke-Qmp @{ execute = 'qmp_capabilities' } | Out-Null

function Send-Events($events) {
  Invoke-Qmp @{ execute = 'input-send-event'; arguments = @{ events = @($events) } } | Out-Null
}
function Get-ScreenSize {
  if (-not (Test-Path $sizeFile)) { throw '还没有截过屏，不知道屏幕大小：先运行 shot' }
  $w, $h = (Get-Content $sizeFile).Split(' ')
  return [int]$w, [int]$h
}
function Move-Pointer([double]$x, [double]$y) {
  $w, $h = Get-ScreenSize
  $ax = [int][math]::Round($x * 32767 / ($w - 1))
  $ay = [int][math]::Round($y * 32767 / ($h - 1))
  Send-Events @(@{ type = 'abs'; data = @{ axis = 'x'; value = $ax } }, @{ type = 'abs'; data = @{ axis = 'y'; value = $ay } })
  Start-Sleep -Milliseconds 80
}
function Send-Button([string]$button) {
  Send-Events @(@{ type = 'btn'; data = @{ down = $true; button = $button } })
  Start-Sleep -Milliseconds 70
  Send-Events @(@{ type = 'btn'; data = @{ down = $false; button = $button } })
  Start-Sleep -Milliseconds 70
}
function Send-Combo([string[]]$codes) {
  foreach ($k in $codes) {
    Send-Events @(@{ type = 'key'; data = @{ down = $true; key = @{ type = 'qcode'; data = $k } } })
    Start-Sleep -Milliseconds 20
  }
  for ($i = $codes.Count - 1; $i -ge 0; $i--) {
    Send-Events @(@{ type = 'key'; data = @{ down = $false; key = @{ type = 'qcode'; data = $codes[$i] } } })
    Start-Sleep -Milliseconds 20
  }
  Start-Sleep -Milliseconds 30
}
function Save-Screen([string]$png) {
  Remove-Item $png -ErrorAction SilentlyContinue
  Invoke-Qmp @{ execute = 'screendump'; arguments = @{ filename = $png; format = 'png' } } | Out-Null
  for ($t = 0; $t -lt 50 -and -not (Test-Path $png); $t++) { Start-Sleep -Milliseconds 100 }
  Start-Sleep -Milliseconds 200
}

# 美式键盘：字符 -> qcode 和是否按住 Shift；区分大小写
$keymap = [System.Collections.Generic.Dictionary[char, object]]::new()
foreach ($c in 'abcdefghijklmnopqrstuvwxyz'.ToCharArray()) {
  $keymap[$c] = @([string]$c, $false)
  $keymap[[char]::ToUpperInvariant($c)] = @([string]$c, $true)
}
foreach ($c in '0123456789'.ToCharArray()) { $keymap[$c] = @([string]$c, $false) }
$shiftDigits = ')!@#$%^&*('
for ($i = 0; $i -lt 10; $i++) { $keymap[$shiftDigits[$i]] = @([string]$i, $true) }
$plain = @{ '-' = 'minus'; '=' = 'equal'; '[' = 'bracket_left'; ']' = 'bracket_right'; '\' = 'backslash'; ';' = 'semicolon'; "'" = 'apostrophe'; '`' = 'grave_accent'; ',' = 'comma'; '.' = 'dot'; '/' = 'slash'; ' ' = 'spc' }
$shifted = @{ '_' = 'minus'; '+' = 'equal'; '{' = 'bracket_left'; '}' = 'bracket_right'; '|' = 'backslash'; ':' = 'semicolon'; '"' = 'apostrophe'; '~' = 'grave_accent'; '<' = 'comma'; '>' = 'dot'; '?' = 'slash' }
foreach ($k in $plain.Keys) { $keymap[[char]$k] = @($plain[$k], $false) }
foreach ($k in $shifted.Keys) { $keymap[[char]$k] = @($shifted[$k], $true) }
$keymap[[char]"`n"] = @('ret', $false)
$keymap[[char]"`t"] = @('tab', $false)

# 把参数按 + 分成几组动作
$groups = [System.Collections.Generic.List[object]]::new()
$cur = [System.Collections.Generic.List[string]]::new()
foreach ($a in $Argv) {
  if ($a -eq '+') { if ($cur.Count) { $groups.Add($cur.ToArray()) }; $cur = [System.Collections.Generic.List[string]]::new() }
  else { $cur.Add($a) }
}
if ($cur.Count) { $groups.Add($cur.ToArray()) }

try {
  foreach ($g in $groups) {
    $op = $g[0]
    switch ($op) {
      'shot' {
        # 编号接着已有的 NNN.png（-Filter 只认 * 和 ?，所以用正则挑）
        $n = (Get-ChildItem $dir -Filter '*.png' | Where-Object { $_.Name -match '^\d{3}\.png$' } | Measure-Object).Count + 1
        $png = Join-Path $dir ('{0:d3}.png' -f $n)
        Save-Screen $png
        $bytes = [System.IO.File]::ReadAllBytes($png)
        # PNG 的 IHDR：宽、高各 4 字节，大端；先转成 int 再移位，byte 移位会溢出
        $w = ([int]$bytes[16] -shl 24) -bor ([int]$bytes[17] -shl 16) -bor ([int]$bytes[18] -shl 8) -bor [int]$bytes[19]
        $h = ([int]$bytes[20] -shl 24) -bor ([int]$bytes[21] -shl 16) -bor ([int]$bytes[22] -shl 8) -bor [int]$bytes[23]
        "$w $h" | Set-Content $sizeFile
        "$png ${w}x${h}"
      }
      'hash' {
        $png = Join-Path $dir 'probe.png'
        Save-Screen $png
        (Get-FileHash $png -Algorithm SHA256).Hash
      }
      'click' { Move-Pointer $g[1] $g[2]; Send-Button 'left' }
      'rclick' { Move-Pointer $g[1] $g[2]; Send-Button 'right' }
      'dclick' { Move-Pointer $g[1] $g[2]; Send-Button 'left'; Send-Button 'left' }
      'move' { Move-Pointer $g[1] $g[2] }
      'scroll' {
        Move-Pointer $g[1] $g[2]
        $b = if ($g[3] -eq 'up') { 'wheel-up' } else { 'wheel-down' }
        for ($i = 0; $i -lt [int]$g[4]; $i++) { Send-Button $b }
      }
      'type' {
        $text = ($g[1..($g.Count - 1)] -join ' ')
        foreach ($c in $text.ToCharArray()) {
          if (-not $keymap.ContainsKey($c)) { throw "不能用美式键盘键入的字符：$c" }
          $code, $shift = $keymap[$c]
          if ($shift) { Send-Combo @('shift', $code) } else { Send-Combo @($code) }
        }
      }
      'key' { foreach ($combo in $g[1..($g.Count - 1)]) { Send-Combo $combo.Split('-') } }
      'wait' { Start-Sleep -Milliseconds ([int]([double]$g[1] * 1000)) }
      'raw' { Invoke-Qmp (($g[1..($g.Count - 1)] -join ' ') | ConvertFrom-Json -AsHashtable) | ConvertTo-Json -Depth 10 }
      default { throw "不认识的动作：$op" }
    }
  }
} finally {
  $s.Dispose()
}
