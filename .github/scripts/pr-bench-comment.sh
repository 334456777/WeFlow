#!/usr/bin/env bash
# 一次运行测完已合并 PR 的合并前后之后，在 PR 下发的评论。PR 来自队列或新环境的补测（带 bench 标签，
# 见 bench_queue.py），或者由运行的 `pr` 输入指定。评论里有 BENCH-<base>-<head> 引用
# （仓库的自动链接把它变成基准查看页里的对比）和对比的 highlights.md 里的几行（`.github/bench/cli.mjs`）。
# 每次对比单独一条评论（#1254）：重新测量的 PR（如在新环境里）再多一条，之前的评论保持不变；已经有同样的评论时
# （重新运行 publish 作业）不重复发。评论以一个标记开头。bench.yml 的 publish 作业使用。
# 用法：pr-bench-comment.sh <PR 号> <base 的 SHA> <head 的 SHA> <highlights.md>
# 环境变量：GH_TOKEN（pull-requests: write）、GITHUB_REPOSITORY；设了 GITHUB_STEP_SUMMARY 时，运行的页面上链接到 PR。
set -euo pipefail

pr=$1 base=$2 head=$3 highlights=$4
marker="<!-- bench -->"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

{
  echo "$marker"
  echo "## 性能基准"
  echo
  # 不放进代码格式里：自动链接不处理代码格式中的文字
  echo "BENCH-${base:0:10}-${head:0:10}"
  echo
  cat "$highlights"
} > "$work/comment.md"
gh api --paginate "repos/$GITHUB_REPOSITORY/issues/$pr/comments" \
  --jq ".[] | select(.user.login == \"github-actions[bot]\" and (.body | startswith(\"$marker\"))) | .body | @json" \
  > "$work/before.jsonl"
said=posted
if python3 - "$work/comment.md" "$work/before.jsonl" <<'EOF'
import json
import sys

body = open(sys.argv[1], encoding="utf-8").read().strip()
with open(sys.argv[2], encoding="utf-8") as f:
    sys.exit(0 if any(json.loads(line).strip() == body for line in f if line.strip()) else 1)
EOF
then
  said=held
else
  gh api "repos/$GITHUB_REPOSITORY/issues/$pr/comments" -F "body=@$work/comment.md" > /dev/null
fi
if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
  url="${GITHUB_SERVER_URL:-https://github.com}/$GITHUB_REPOSITORY/pull/$pr"
  if [ "$said" = held ]; then
    printf -- '- PR 下已有同样的对比评论，不再重复：%s\n' "$url" >> "$GITHUB_STEP_SUMMARY"
  else
    printf -- '- 对比已评论到 PR：%s\n' "$url" >> "$GITHUB_STEP_SUMMARY"
  fi
fi
