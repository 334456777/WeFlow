#!/usr/bin/env bash
# test_wait_pr.py 用的假 `gh`，测试把它复制成 PATH 里的 `gh`，用法见那个文件开头的说明。
# 第 i 步的回答在 `$FAKE_GH` 目录的 `view-<i>.json`、`checks-<i>.json` 里，`fail-<i>` 存在时这一步查 PR 的状态失败。
dir=$FAKE_GH
expr='' prev=''
for a in "$@"; do
  if [ "$prev" = -q ] || [ "$prev" = --jq ]; then expr=$a; fi
  prev=$a
done
echo "$*" >> "$dir/calls"
step=0
[ -e "$dir/step" ] && read -r step < "$dir/step"
read -r last < "$dir/last"
case "$1 $2" in
  "pr view")
    if [[ " $* " == *" --json baseRefName "* ]]; then
      answer='{"baseRefName":"main"}'
    else
      echo $((step + 1)) > "$dir/step"
      i=$((step < last ? step : last))
      [ -e "$dir/fail-$i" ] && exit 1
      read -r answer < "$dir/view-$i.json"
    fi ;;
  "pr checks")
    i=$((step - 1 < last ? step - 1 : last))
    read -r answer < "$dir/checks-$i.json" ;;
  "api repos/owner/repo/rules/branches/main")
    read -r answer < "$dir/rules.json" ;;
  *)
    echo "fake gh does not know $*" >&2
    exit 2 ;;
esac
printf '%s' "$answer" | jq -r -c "$expr"
