# 给虚拟机 macos26 换一个关掉 SIP 的 OpenCore 镜像（虚拟机要先 reims-ctl stop macos26）。
# reims-util 生成的镜像在 NVRAM 里写 csr-active-config=0 并列入 Delete，每次启动都重设，
# 所以客户机里 csrutil disable 无效，只能换镜像。做法：从现有镜像的 config.plist 读出它扮演的 Mac
# （型号、序列号、MLB、UUID、ROM）和 Kernel > Add 的 kext 及其内核版本范围，用 reims-util 以同样的身份、
# 同样的 kext 和安装语言重新生成，加 --disable-sip（csr-active-config=0x67）。原镜像留作 opencore.sipon.qcow2。
# 新旧镜像只差 csr-active-config 和 ProcessorType；后者由 reims-ctl start 写回（About This Mac 的处理器名）。
# reims-ctl 的 update-opencore、换显卡或 kext 更新会按自己的参数重新生成镜像（SIP 又开），之后要再运行一次。
# -DryRun：只读出身份和 kext 参数并打印，不生成、不替换（虚拟机运行时也能用）
param([switch]$DryRun)
$ErrorActionPreference = 'Stop'
$vm = "$env:USERPROFILE\.local\share\reims-ctl\vms\macos26"
$work = Join-Path $PSScriptRoot '..\..\..\temp\macvm\oc'   # 仓库工作区的 temp\macvm\oc
$qemuImg = "$env:USERPROFILE\.local\share\reims-ctl\qemu\current\bin\qemu-img.exe"
$util = "$env:USERPROFILE\.cargo\bin\reims-util.exe"
$prebuilt = "$env:USERPROFILE\.local\share\reims-ctl\prebuilt"

if (-not $DryRun -and (Get-Process -Name qemu-system-x86_64 -ErrorAction SilentlyContinue)) { throw '虚拟机还在运行：先 reims-ctl stop macos26' }

New-Item -ItemType Directory -Force $work | Out-Null
Remove-Item "$work\opencore.raw", "$work\config.plist" -ErrorAction SilentlyContinue
& $qemuImg convert -U -O raw "$vm\opencore.qcow2" "$work\opencore.raw"
if ($LASTEXITCODE) { throw 'qemu-img 转换失败' }
& 7z e -y "-o$work" "$work\opencore.raw" 'EFI\OC\config.plist' | Out-Null
if ($LASTEXITCODE) { throw '取不出 config.plist' }

# plist 是 key 与值交替的 dict；去掉 DOCTYPE 再解析
[xml]$plist = (Get-Content "$work\config.plist" -Raw) -replace '<!DOCTYPE[^>]*>', ''
function Get-DictValue($dict, [string]$key) {
  $children = @($dict.ChildNodes | Where-Object { $_.NodeType -eq 'Element' })
  for ($i = 0; $i -lt $children.Count - 1; $i++) {
    if ($children[$i].Name -eq 'key' -and $children[$i].InnerText -eq $key) { return $children[$i + 1] }
  }
  throw "config.plist 里没有 $key"
}
$root = $plist.plist.dict
$generic = Get-DictValue (Get-DictValue $root 'PlatformInfo') 'Generic'
$model = (Get-DictValue $generic 'SystemProductName').InnerText
$serial = (Get-DictValue $generic 'SystemSerialNumber').InnerText
$mlb = (Get-DictValue $generic 'MLB').InnerText
$uuid = (Get-DictValue $generic 'SystemUUID').InnerText
$rom = ([Convert]::FromBase64String((Get-DictValue $generic 'ROM').InnerText.Trim()) | ForEach-Object { $_.ToString('X2') }) -join ''
$lang = [Text.Encoding]::ASCII.GetString([Convert]::FromBase64String((Get-DictValue (Get-DictValue (Get-DictValue (Get-DictValue $root 'NVRAM') 'Add') '7C436110-AB2A-4BBB-A880-FE41995C9F82') 'prev-lang:kbd').InnerText.Trim()))

# Kernel > Add 的 kext：按原顺序、原版本范围，从 reims-ctl 的 prebuilt 里找同名的包
$kextArgs = @()
foreach ($entry in (Get-DictValue (Get-DictValue $root 'Kernel') 'Add').ChildNodes) {
  if ($entry.NodeType -ne 'Element') { continue }
  $bundle = (Get-DictValue $entry 'BundlePath').InnerText
  $min = (Get-DictValue $entry 'MinKernel').InnerText
  $max = (Get-DictValue $entry 'MaxKernel').InnerText
  $found = Get-ChildItem $prebuilt -Directory -Recurse -Filter $bundle | Sort-Object LastWriteTime -Descending | Select-Object -First 1
  if (-not $found) { throw "prebuilt 里找不到 $bundle" }
  $v = $found.FullName
  if ($max) { $v += ',' + ($(if ($min) { $min } else { '0.0.0' })) + ",$max" } elseif ($min) { $v += ",$min" }
  $kextArgs += '--add-kext', $v
}
"型号 $model，语言 $lang，kext：$(($kextArgs | Where-Object { $_ -ne '--add-kext' } | ForEach-Object { Split-Path $_ -Leaf }) -join '、')"
if ($DryRun) {
  "序列号 $($serial.Length) 位、MLB $($mlb.Length) 位、UUID $($uuid.Length) 字符、ROM $($rom.Length / 2) 字节（值不打印）"
  Remove-Item "$work\opencore.raw", "$work\config.plist" -ErrorAction SilentlyContinue
  return
}

$new = "$vm\opencore.sipoff.qcow2"
Remove-Item $new -ErrorAction SilentlyContinue
# reims-util 的下载缓存在 XDG_CACHE_HOME（没有时用 HOME 的 .cache，PowerShell 里没有 HOME 就报错退出）；
# 与 reims-ctl 调用它时一样，指到用户目录的 .cache，用上建虚拟机时已下载的 OpenCore
$env:XDG_CACHE_HOME = "$env:USERPROFILE\.cache"
& $util opencore -o $new --model $model --serial $serial --mlb $mlb --uuid $uuid --rom $rom --prev-lang $lang --no-ovmf --disable-sip @kextArgs
if ($LASTEXITCODE) { throw 'reims-util 生成镜像失败' }

# 核对新镜像：身份不变、csr-active-config 不再是 0
Remove-Item "$work\config.plist" -ErrorAction SilentlyContinue
& $qemuImg convert -O raw $new "$work\opencore.raw"
& 7z e -y "-o$work" "$work\opencore.raw" 'EFI\OC\config.plist' | Out-Null
[xml]$check = (Get-Content "$work\config.plist" -Raw) -replace '<!DOCTYPE[^>]*>', ''
$g2 = Get-DictValue (Get-DictValue $check.plist.dict 'PlatformInfo') 'Generic'
if ((Get-DictValue $g2 'SystemSerialNumber').InnerText -ne $serial -or (Get-DictValue $g2 'SystemUUID').InnerText -ne $uuid) { throw '新镜像的身份与原来不同' }
$csr = [Convert]::FromBase64String((Get-DictValue (Get-DictValue (Get-DictValue (Get-DictValue $check.plist.dict 'NVRAM') 'Add') '7C436110-AB2A-4BBB-A880-FE41995C9F82') 'csr-active-config').InnerText.Trim())
"新镜像的 csr-active-config：0x$([BitConverter]::ToUInt32($csr, 0).ToString('X'))"
if ([BitConverter]::ToUInt32($csr, 0) -eq 0) { throw '新镜像仍然开着 SIP' }

Move-Item -Force "$vm\opencore.qcow2" "$vm\opencore.sipon.qcow2"
Move-Item $new "$vm\opencore.qcow2"
Remove-Item "$work\opencore.raw", "$work\config.plist" -ErrorAction SilentlyContinue
'已换成关掉 SIP 的镜像；原镜像是 opencore.sipon.qcow2；开机后 ssh 里 csrutil status 核对'
