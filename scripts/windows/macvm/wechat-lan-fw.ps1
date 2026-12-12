# 要管理员权限（sudo pwsh -File 本文件 -Add|-Remove）：加上或删掉一条 Windows 防火墙入站规则，
# 只放行本地网段对 TCP 8050 的连接，供 wechat-lan-mode.ps1 让同一个 Wi-Fi 里的手机直连客户机的微信。
# 结果写进工作区 temp\macvm\wechat-lan-fw.log（sudo 的输出回不到调用方）。
param([switch]$Add, [switch]$Remove)
$name = 'macvm WeChat LAN verify (TCP 8050)'
$log = Join-Path $PSScriptRoot '..\..\..\temp\macvm\wechat-lan-fw.log'
Get-NetFirewallRule -DisplayName $name -ErrorAction SilentlyContinue | Remove-NetFirewallRule
if ($Add) {
  New-NetFirewallRule -DisplayName $name -Direction Inbound -Action Allow -Protocol TCP -LocalPort 8050 -RemoteAddress LocalSubnet -Profile Any | Out-Null
}
$rule = Get-NetFirewallRule -DisplayName $name -ErrorAction SilentlyContinue
$(if ($rule) { "防火墙规则已加上：$name" } else { "防火墙规则不存在：$name" }) | Set-Content $log
