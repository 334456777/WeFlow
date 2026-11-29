#!/usr/bin/env bash
# 等到 PR 的必需检查全部通过或有一项失败，或者 PR 被合并或关闭，然后输出结果。
#
# 用法：wait-pr.sh <PR 号> [owner/repo]
# 合并后或必需检查全部通过时以 0 退出；没有合并就关闭、必需检查失败或被取消时以 1 退出；90 分钟后仍在等待时以 2 退出。
# 必需检查从目标分支的规则里读取：汇总检查要等它的作业开始后才出现，
# `gh pr checks --watch --required` 只看已经出现的检查，会在它们全部运行完之前返回。
set -u

n=${1:?usage: wait-pr.sh <PR number> [owner/repo]}
repo=${2:-334456777/WeFlow}
base=$(gh pr view "$n" -R "$repo" --json baseRefName -q .baseRefName)
required=$(gh api "repos/$repo/rules/branches/$base" \
  --jq '[.[] | select(.type == "required_status_checks") | .parameters.required_status_checks[].context] | unique | join(",")')
state=OPEN
failed=
passed=

for _ in $(seq 180); do
  state=$(gh pr view "$n" -R "$repo" --json state -q .state 2>/dev/null) || state=UNKNOWN
  if [ "$state" = MERGED ] || [ "$state" = CLOSED ]; then
    break
  fi
  # 两行：第一行是失败或被取消的必需检查，第二行是已通过的必需检查。
  checks=$(gh pr checks "$n" -R "$repo" --required --json name,bucket --jq '
    ([.[] | select(.bucket == "fail" or .bucket == "cancel") | .name] | join(", ")),
    ([.[] | select(.bucket == "pass") | .name] | unique | join(","))' 2>/dev/null) || checks=
  { read -r failed; read -r passed; } <<< "$checks"
  if [ -n "$failed" ]; then
    break
  fi
  if [ -n "$required" ] && [ "$passed" = "$required" ]; then
    break
  fi
  sleep 30
done

if [ "$state" = MERGED ]; then
  echo "PR #$n: merged"
  exit 0
fi
if [ "$state" = CLOSED ]; then
  echo "PR #$n: closed without merging"
  exit 1
fi
if [ -n "$failed" ]; then
  echo "PR #$n: failed: $failed"
  exit 1
fi
if [ -n "$required" ] && [ "$passed" = "$required" ]; then
  echo "PR #$n: every required check passed ($required)"
  exit 0
fi
echo "PR #$n: still waiting after 90 minutes"
exit 2
