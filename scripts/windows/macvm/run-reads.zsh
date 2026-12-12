#!/bin/zsh
# 在客户机里逐条运行发版对比清单（release_commands.txt）里的读取命令，确认 weflow 能读这台虚拟机里的真实账号。
# 客户机没有可用的 python3（只是触发安装命令行工具的空壳），所以照 compare_commands.py 的规则用 zsh 和 jq 挑占位符；
# 挑出的 id 只在内存里代入，不输出。每条只输出序号、退出码、耗时、回答的字符数、data 的条数或类型和命令模板。
# 用法：zsh run-reads.zsh <weflow 程序> <命令清单>
zmodload zsh/datetime
setopt no_glob
bin=$1 list=$2
errf=$(mktemp)
sys=(filehelper weixin fmessage floatbottle medianote newsapp notifymessage brandsessionholder
  brandservicesessionholder qqmail qmessage tmessage)
typeset -A pick

# 第一个群聊、第一个不是系统账号的好友、第一个不是微信支付的公众号（与 compare_commands.py 相同）
for n in ${(f)"$($bin --json chat sessions | jq -r '.. | objects | .username? | strings')"}; do
  if [[ $n == *@chatroom ]]; then
    : ${pick[group]:=$n}
  elif [[ $n == gh_* ]]; then
    [[ $n != gh_3dfda90e39d6 ]] && : ${pick[biz]:=$n}
  elif [[ $n != *@* && ${sys[(Ie)$n]} -eq 0 ]]; then
    : ${pick[friend]:=$n}
  fi
done
if [[ -n $pick[group] ]]; then
  m=$($bin --json group members $pick[group] | jq -r '[.. | objects | .username? | strings][0] // empty')
  [[ -n $m ]] && pick[member]=$m
  msgs=$($bin --json chat messages $pick[group] --limit 5000)
  read -r a b <<<"$(jq -r '.data[0] // empty | "\(.localId) \(.createTime)"' <<<$msgs)"
  [[ -n $a ]] && pick[message]=$a pick[message_time]=$b
  read -r a b <<<"$(jq -r 'first(.data[] | select(.localType % 4294967296 == 3)) | "\(.localId) \(.createTime)"' <<<$msgs)"
  [[ -n $a ]] && pick[image]=$a pick[image_time]=$b
fi
print "挑到的占位符：${(j: :)${(ok)pick}}"

# 把出错信息里的 id 换成标签
mask() {
  local e=$1 k
  for k in ${(k)pick}; do e=${e//$pick[$k]/<$k>}; done
  print -r -- ${e//$'\n'/ } | sed -E 's/wxid_[A-Za-z0-9_-]+/<wxid>/g; s/[0-9]+@chatroom/<群>/g; s/gh_[0-9a-f]+/<公众号>/g; s#/Users/[^ ]+#<路径>#g'
}

i=0 ok=0 fail=0 skip=0
while IFS= read -r line; do
  line=${line%$'\r'}  # Windows 检出的清单是 CRLF
  [[ -z $line || $line == \#* ]] && continue
  (( ++i ))
  cmd=$line
  for k in ${(k)pick}; do cmd=${cmd//\{$k\}/$pick[$k]}; done
  if [[ $cmd == *\{*\}* ]]; then
    (( ++skip ))
    printf '%2d  跳过：账号里没有可代入的会话  %s\n' $i "$line"
    continue
  fi
  args=(${(z)cmd})
  t0=$EPOCHREALTIME
  out=$($bin --json $args 2>$errf)
  rc=$?
  t=$(( EPOCHREALTIME - t0 ))
  kind=$(jq -r '.data | if type == "array" then "\(length) 条" elif type == "object" then "对象 \(keys | length) 键" else type end' <<<$out 2>/dev/null) || kind=非JSON
  if (( rc == 0 )); then (( ++ok )); else (( ++fail )); fi
  printf '%2d  退出码 %d  %7.2f 秒  %9d 字符  %-14s  %s\n' $i $rc $t ${#out} "$kind" "$line"
  if (( rc != 0 )); then
    print "    $(mask "$(head -c 300 <<<$out) $(head -c 300 $errf)")"
  fi
done < $list
rm -f $errf
print "共 $i 条：成功 $ok，失败 $fail，跳过 $skip"
