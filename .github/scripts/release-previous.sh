#!/usr/bin/env bash
# 以 JSON（{tagName, publishedAt}）输出 <tag> 之前的版本，没有时什么也不输出：按 SemVer 的顺序，比它低的最高版本。
# 正式版的 tag（vX.Y.Z）只在正式版中找，预发布版在全部版本中找。
# 用法：release-previous.sh <tag>
# 需要 gh（带 GH_TOKEN）。
set -euo pipefail

TAG="$1"
REPO="${GITHUB_REPOSITORY:-$(gh repo view --json nameWithOwner --jq .nameWithOwner)}"

if [[ "$TAG" =~ ^v[0-9]+[.][0-9]+[.][0-9]+$ ]]; then
  KIND='select(.isPrerelease | not)'
else
  KIND='.'
fi
# 排序键：主、次、修订版本号，接着正式版为 1，预发布版为 0 加上预发布标识的各段（数字段按数值比较），
# 因此 rc.2 排在 rc.10 之前，两者都排在正式版本身之前
KEY='ltrimstr("v") | split("+")[0]
  | capture("^(?<core>[0-9]+[.][0-9]+[.][0-9]+)[-.]?(?<pre>.*)$")
  | (.core | split(".") | map(tonumber))
    + (if .pre == "" then [1] else [0] + (.pre | split(".") | map(if test("^[0-9]+$") then tonumber else . end)) end)'
gh release list --repo "$REPO" --exclude-drafts --limit 100 --json tagName,isPrerelease,publishedAt --jq "
  def key: $KEY;
  (\"$TAG\" | key) as \$tag
  | [.[] | select(.tagName | test(\"^v[0-9]+[.][0-9]+[.][0-9]+\")) | $KIND | select((.tagName | key) < \$tag)]
  | sort_by(.tagName | key) | last // empty | {tagName, publishedAt}"
