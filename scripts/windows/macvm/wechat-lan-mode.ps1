# 切换虚拟机 macos26 的「局域网模式」，用来通过微信的同网络验证。
# 微信的这项验证要手机和电脑真的在同一个局域网里（Tailscale 隧道不行）：手机连主机所在的 Wi-Fi，
# 由手机直连电脑上报的局域网 IP 的 TCP 8050。虚拟机平时在 QEMU 用户网络的 10.0.2.15 上，手机够不着。
# 顺序：停机 → -On → 启动 → -Routes → 扫码、验证 → 停机 → -Off → 启动。
# -On（虚拟机要停着）：关掉 reims-ctl 自带的网卡（--network false），用 --extra-args 加一块同 MAC、同 PCI 地址的网卡，
#      把用户网络的网段换成主机 Wi-Fi 的网段、DHCP 起始地址设成主机自己的 Wi-Fi 地址，
#      客户机拿到的地址就是主机的地址，微信上报它；再把主机这个地址的 8050 转进客户机。
#      QEMU 自己没有放行入站的程序规则时，再经 UAC 加一条只放行本地网段的入站规则（wechat-lan-fw.ps1）。
#      主机 Wi-Fi 地址变了就要重跑。
# -Routes（虚拟机开着，每次开机后都要跑）：客户机把整个 /24 当成直连网段，回给手机的包要先用 ARP 查手机的 MAC，
#      而 QEMU 用户网络只回答网关和 DNS 的 ARP，握手就断了。所以给网段里其余每个地址加经网关的主机路由，
#      不绑定网卡的和绑定 en0 的（-ifscope）各一份：macOS 回复连进来的连接时按收包的网卡做绑定查找，
#      残留的绑定 ARP 项（netstat -rn 里的 UHLWIi !）会盖过不绑定的路由，所以先删掉它们。
# -Off（虚拟机要停着）：还原 reims-ctl 自带的网卡（客户机回到 10.0.2.15），加过入站规则就经 UAC 删掉。
# -Mac：客户机网卡的 MAC，与 reims-ctl 给这台虚拟机的网卡相同（QEMU 命令行里 virtio-net-pci 的 mac=，
#      可以用 reims-ctl command macos26 查看），客户机才会把它当成原来那块网卡
param([switch]$On, [switch]$Routes, [switch]$Off, [string]$Mac)
$ErrorActionPreference = 'Stop'
if ([int]$On.IsPresent + [int]$Routes.IsPresent + [int]$Off.IsPresent -ne 1) { throw '用 -On、-Routes、-Off 之一' }
$running = [bool](Get-Process -Name qemu-system-x86_64 -ErrorAction SilentlyContinue)
if ($Routes -and -not $running) { throw '虚拟机没在运行：先 reims-ctl start macos26' }
if (-not $Routes -and $running) { throw '虚拟机还在运行：先 reims-ctl stop macos26' }
$fw = Join-Path $PSScriptRoot 'wechat-lan-fw.ps1'
$fwLog = Join-Path $PSScriptRoot '..\..\..\temp\macvm\wechat-lan-fw.log'
$fwRule = 'macvm WeChat LAN verify (TCP 8050)'
$mac = $Mac
if ($On -and -not $mac) { throw '用 -Mac 给出客户机网卡的 MAC（reims-ctl command macos26 里 virtio-net-pci 的 mac=）' }

# 主机 Wi-Fi 的 /24 网段和主机在其中的地址，以及用户网络的网关、DNS 用的末位
# （默认 .2、.3，跟主机地址撞上时换到 .253、.254）
function Get-LanPlan {
  $ip = Get-NetIPAddress -InterfaceAlias 'Wi-Fi' -AddressFamily IPv4 | Where-Object { $_.PrefixOrigin -ne 'WellKnown' } | Select-Object -First 1
  if (-not $ip) { throw '主机的 Wi-Fi 没有 IPv4 地址' }
  if ($ip.PrefixLength -ne 24) { throw "只处理 /24 的 Wi-Fi 网段，现在是 /$($ip.PrefixLength)" }
  $b = $ip.IPAddress.Split('.') | ForEach-Object { [int]$_ }
  $gw, $dns = if ($b[3] -in 2, 3) { 253, 254 } else { 2, 3 }
  [pscustomobject]@{ Net = "$($b[0]).$($b[1]).$($b[2])"; Self = $b[3]; Gw = $gw; Dns = $dns; Ip = $ip.IPAddress }
}

# reims-ctl 现用的 QEMU 有没有放行 TCP 入站、覆盖 Wi-Fi 当前网络类别的程序规则。
# 这种规则是 QEMU 第一次在非回环地址上监听时，在 Windows 安全警报里点「允许访问」建的；
# reims-ctl 换了 QEMU 的版本目录，规则里的路径就对不上了。
function Test-QemuAllowed {
  $cur = Get-Item "$env:USERPROFILE\.local\share\reims-ctl\qemu\current" -ErrorAction SilentlyContinue
  if (-not $cur -or -not $cur.Target) { return $false }
  $exe = Join-Path $cur.Target 'bin\qemu-system-x86_64.exe'
  $cat = (Get-NetConnectionProfile -InterfaceAlias 'Wi-Fi').NetworkCategory.ToString() -replace 'Authenticated$', ''
  $rules = Get-NetFirewallApplicationFilter | Where-Object { $_.Program -eq $exe } | Get-NetFirewallRule |
    Where-Object {
      $_.Enabled -eq 'True' -and $_.Direction -eq 'Inbound' -and $_.Action -eq 'Allow' -and
      ($_.Profile -eq 'Any' -or $_.Profile.ToString() -match $cat) -and
      (($_ | Get-NetFirewallPortFilter).Protocol -in 'TCP', 'Any')
    }
  [bool]$rules
}

if ($On) {
  $p = Get-LanPlan
  $netdev = "user,id=net0,ipv6=off,net=$($p.Net).0/24,host=$($p.Net).$($p.Gw),dns=$($p.Net).$($p.Dns)," +
    "dhcpstart=$($p.Ip),hostfwd=tcp:127.0.0.1:2222-:22,hostfwd=tcp:$($p.Ip):8050-:8050"
  $device = "virtio-net-pci,netdev=net0,id=net0,mac=$mac,addr=0x3"
  & reims-ctl set macos26 --network false --extra-args "-netdev $netdev -device $device"
  if ($LASTEXITCODE) { throw 'reims-ctl set 失败' }
  if (Test-QemuAllowed) {
    '防火墙：QEMU 已有放行入站的程序规则，不另加端口规则'
  } else {
    & sudo pwsh -NoProfile -ExecutionPolicy Bypass -File $fw -Add
    Get-Content $fwLog
  }
  "已切到局域网模式：客户机启动后的地址应是 $($p.Ip)（主机 Wi-Fi 的地址），开机后再跑 -Routes；手机要连同一个 Wi-Fi"
} elseif ($Routes) {
  $p = Get-LanPlan
  $remote = ('sudo sh -c ''for i in $(seq 1 254); do case $i in {1}) continue;; esac; a={0}.$i; ' +
    'arp -d $a >/dev/null 2>&1; arp -d $a ifscope en0 >/dev/null 2>&1; ' +
    'route -n add -host $a {0}.{2} >/dev/null 2>&1; route -n add -host $a {0}.{2} -ifscope en0 >/dev/null 2>&1; done''; ' +
    'ipconfig getifaddr en0; netstat -rn -f inet | grep -c UGHS') -f $p.Net, "$($p.Gw)|$($p.Dns)|$($p.Self)", $p.Gw
  $out = & ssh -o BatchMode=yes macos $remote
  if ($LASTEXITCODE) { throw 'ssh 失败' }
  if ($out[0] -ne $p.Ip) { throw "客户机的地址是 $($out[0])，不是主机的 Wi-Fi 地址 $($p.Ip)：先停机跑 -On" }
  "客户机地址 $($out[0])；经网关 $($p.Net).$($p.Gw) 的主机路由 $($out[1]) 条（不绑定和绑定 en0 各一份，应为 2×251=502）"
} else {
  & reims-ctl set macos26 --network true --extra-args ''
  if ($LASTEXITCODE) { throw 'reims-ctl set 失败' }
  if (Get-NetFirewallRule -DisplayName $fwRule -ErrorAction SilentlyContinue) {
    & sudo pwsh -NoProfile -ExecutionPolicy Bypass -File $fw -Remove
    Get-Content $fwLog
  }
  '已还原：客户机启动后回到 10.0.2.15'
}
