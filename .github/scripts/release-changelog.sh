#!/usr/bin/env bash
# 为 release.yml 输出发布说明「更新日志」一节中自动生成的部分（Markdown）。
# 用法：release-changelog.sh <tag> <提交>
# 在含有历史和 tag 的 clone 里运行；需要 gh（带 GH_TOKEN）和 jq。
#
# 把 <提交> 与上一个版本（由 release-previous.sh 选出）比较。PR 取自两者之间的合并提交
# （「Merge pull request #N」或 squash 合并的「(#N)」），以及随同一次合并进来的下面各层：`gh stack merge`
# 只在 main 上留下一个合并提交（最上层的），叠层的每一层都以它为合并提交；每一层的 base 是下一层的 head 分支（#382）。
# 列出：
# - 这些 PR 关闭的 issue，按标签分组（增强/优化、bug/反常、其他）；
# - 没有关闭 issue 的 PR；
# - 上一个版本之后新建、仍然开着的 issue。
# 带「文档」标签而不带「增强」「优化」「bug」「反常」的一律不列。
#
# 不是 PR 的编号（直接推送到 main 的提交可能以 issue 的 (#N) 结尾）跳过。其他读取失败时先重试，仍失败就以一行
# ::error:: 停止脚本：不让任何 PR 悄悄漏出发布说明。
set -euo pipefail

TAG="$1"
SHA="$2"
REPO="${GITHUB_REPOSITORY:-$(gh repo view --json nameWithOwner --jq .nameWithOwner)}"

PREV_JSON="$(bash "$(dirname "$0")/release-previous.sh" "$TAG")"
if [ -z "$PREV_JSON" ]; then
  echo "首个版本。"
  exit 0
fi
PREV="$(jq -r .tagName <<< "$PREV_JSON")"
PREV_DATE="$(jq -r .publishedAt <<< "$PREV_JSON")"

# 只看第一父提交：合并进来的 PR 里的提交可能以 issue 的 (#N) 结尾
MERGES="$(git log --first-parent --format=%s "$PREV..$SHA" |
  sed -nE 's/^Merge pull request #([0-9]+).*/\1/p; s/.*\(#([0-9]+)\)$/\1/p')"

DEFAULT="$(gh repo view "$REPO" --json defaultBranchRef --jq .defaultBranchRef.name)"

# gh_retry <读的是什么> <回答> <gh 的参数>...：输出 `gh <参数>...` 的输出。失败（网络、限流、5xx）时最多再试两次，
# 仍失败就在标准错误上报告一行写明 <读的是什么> 的 ::error::，并返回 1。含有 <回答> 这段文字的消息是 gh 的回答，
# 不是失败：什么也不输出。命令替换里 errexit 不起作用，因此每个调用处都检查状态：OUT="$(gh_retry ...)" || exit 1
gh_retry() {
  local what="$1" answer="$2" out attempt
  shift 2
  for attempt in 1 2 3; do
    if out="$(gh "$@" 2>&1)"; then
      printf '%s\n' "$out"
      return 0
    fi
    if [ -n "$answer" ] && grep -Fq "$answer" <<< "$out"; then
      return 0
    fi
    if [ "$attempt" -lt 3 ]; then
      sleep $((attempt * 5))
    fi
  done
  echo "::error::could not read $what for the changelog: ${out//$'\n'/ }" >&2
  return 1
}

NOT_A_PR='Could not resolve to a PullRequest' # GitHub 对 issue 的编号这样回答

# 叠层中 PR $1 下面的各层：沿着 base 分支往下，找以该分支为 head、合并提交相同的已合并 PR，直到 base 是默认分支
below() {
  local out base merge next
  out="$(gh_retry "the base of #$1" "$NOT_A_PR" pr view "$1" --repo "$REPO" --json baseRefName,mergeCommit \
    --jq '"\(.baseRefName) \(.mergeCommit.oid)"')" || return 1
  read -r base merge <<< "$out"
  [ -n "$base" ] || return 0 # $1 不是 PR
  while [ "$base" != "$DEFAULT" ]; do
    out="$(gh_retry "the pull request merged from branch $base" '' pr list --repo "$REPO" --state merged --head "$base" \
      --json number,baseRefName,mergeCommit \
      --jq ".[] | select(.mergeCommit.oid == \"$merge\") | \"\(.number) \(.baseRefName)\"")" || return 1
    read -r next base <<< "$out"
    [ -n "$next" ] || break
    echo "$next"
  done
}

# PR $1，写成一行 JSON；不是 PR 或没有合并时什么也不输出
pr_json() {
  local out
  # 单引号里的 `$owner` 等是 GraphQL 查询的变量，由 gh 交给 GitHub，不由 shell 展开
  # shellcheck disable=SC2016
  out="$(gh_retry "#$1" "$NOT_A_PR" api graphql -f owner="${REPO%/*}" -f name="${REPO#*/}" -F number="$1" -f query='
    query($owner: String!, $name: String!, $number: Int!) {
      repository(owner: $owner, name: $name) {
        pullRequest(number: $number) {
          number title merged
          labels(first: 20) { nodes { name } }
          closingIssuesReferences(first: 20) { nodes { number title labels(first: 20) { nodes { name } } } }
        }
      }
    }')" || return 1
  jq -c '.data.repository.pullRequest | select(. != null and .merged) | {
    number, title,
    labels: [.labels.nodes[].name],
    issues: [.closingIssuesReferences.nodes[] | {number, title, labels: [.labels.nodes[].name]}]
  }' <<< "$out" || { echo "::error::could not read the answer for #$1 for the changelog: ${out//$'\n'/ }" >&2; return 1; }
}

# 循环在主 shell 里运行，不放在管道或命令替换里（那里 errexit 不起作用）：`|| exit 1` 才能停止脚本
ALL=""
for n in $MERGES; do
  LAYERS="$(below "$n")" || exit 1
  ALL+="$n $LAYERS "
done
# ALL 是用空格和换行隔开的 PR 编号：有意不加引号，按空白拆开后每行一个
# shellcheck disable=SC2086
PRS="$(printf '%s\n' $ALL | sort -un)"

PR_LINES=""
for n in $PRS; do
  ONE="$(pr_json "$n")" || exit 1
  PR_LINES+="$ONE"$'\n'
done
PR_JSON="$(jq -s . <<< "$PR_LINES")"

NEW_JSON="$(gh issue list --repo "$REPO" --state open --search "created:>=$PREV_DATE" --limit 100 \
  --json number,title,labels --jq '[.[] | {number, title, labels: [.labels[].name]}]')"

jq -r --argjson new "$NEW_JSON" --arg repo "$REPO" --arg prev "$PREV" --arg tag "$TAG" '
  . as $prs
  | def group:
    if any(.[]; . == "增强" or . == "优化") then "新功能和优化"
    elif any(.[]; . == "bug" or . == "反常") then "修复"
    elif any(.[]; . == "文档") then null
    else "其他" end;
  # 标题是纯文本，放进发布说明后却按 Markdown 解析：GitHub 把代码格式之外的 @name 当成提及，并把那个账号列在
  # release 页面的 Contributors 里（CSS 的 at 规则 @layer 会让账号 layer 成为贡献者），因此每个 @name
  # 都放进代码格式。没有配对的反引号不开始代码格式。
  def unmention:
    split("`") | length as $n | to_entries
    | map(if .key % 2 == 0 or .key == $n - 1
          then .value | gsub("(?<m>(?<![A-Za-z0-9_])@[A-Za-z0-9][A-Za-z0-9-]*(?:/[A-Za-z0-9][A-Za-z0-9_.-]*)?)"; "`\(.m)`")
          else .value end)
    # 反引号是奇数个时最后一个没有配对：转义它，免得它与给 @name 加的反引号配成一对（#1449）
    | if $n % 2 == 0 then (.[:-1] | join("`")) + "\\`" + .[-1] else join("`") end;
  def line: "- #\(.number) \(.title | unmention)";

  ([$prs[] | .number as $pr | .issues[] | . + {pr: $pr}]
    | group_by(.number) | map(.[0] + {prs: map(.pr)})
    | map(. + {group: (.labels | group)}) | map(select(.group))) as $issues
  | [$prs[] | select((.issues | length) == 0) | select(.labels | group)] | sort_by(.number) as $others
  | [$new[] | select(.labels | group)] | sort_by(.number) as $new

  | [
      (if ($issues | length) > 0 then
        "### 完成的 issue\n" + ([
          ("新功能和优化", "修复", "其他") as $g
          | [$issues[] | select(.group == $g)]
          | select(length > 0)
          | "**\($g)**\n" + (map(line + "（" + (.prs | map("#\(.)") | join("、")) + "）") | join("\n"))
        ] | join("\n\n"))
      else empty end),
      (if ($others | length) > 0 then "### 其他改动\n" + ($others | map(line) | join("\n")) else empty end),
      (if ($new | length) > 0 then "### 新登记的 issue\n" + ($new | map(line) | join("\n")) else empty end),
      "**完整对比**：[\($prev)...\($tag)](https://github.com/\($repo)/compare/\($prev)...\($tag))"
    ]
  | join("\n\n")' <<< "$PR_JSON"
