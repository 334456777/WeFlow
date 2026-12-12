#!/usr/bin/env bash
# 等虚拟机 macos26 开机到 SSH 能连上：每 5 秒试一次，最多等 $1 分钟（默认 10）。
# 开机后约 1 分钟能连上；这时 weflow 已经自动登录（或马上登录），图形界面的操作再截屏确认
C="$(dirname "$0")/ssh_config"
limit=$(( ${1:-10} * 12 ))
for _ in $(seq 1 "$limit"); do
  if ssh -F "$C" -o BatchMode=yes macos26 true 2>/dev/null; then
    echo "$(date +%T) SSH 能连上了"
    exit 0
  fi
  sleep 5
done
echo "等了 ${1:-10} 分钟还连不上"
exit 3
