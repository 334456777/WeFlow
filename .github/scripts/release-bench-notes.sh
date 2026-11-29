#!/usr/bin/env bash
# 已发布版本的说明里的「性能基准」一节（#516、#519、#601）：基准查看页里对比的链接，以及对比的 highlights.md
# 里的几行（`.github/bench/cli.mjs`），放在下载的锚点（`weflow-download`）之前，说明里没有这个锚点时放在最后。
# 这一节夹在两个标记之间，再次运行时替换这一节，而不是再加一节。bench.yml 在发版后（release.yml 带 `bench`）
# 或事后测量旧版本时使用。
# 用法：release-bench-notes.sh <tag> <base> <查看页的地址> <highlights.md>
# 环境变量：GH_TOKEN、GITHUB_REPOSITORY；设了 GITHUB_STEP_SUMMARY 时，这一节也显示在运行的页面上。
set -euo pipefail

tag=$1 base=$2 url=$3 highlights=$4
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

{
  echo "<!-- bench -->"
  echo "## 性能基准"
  echo
  echo "与 \`$base\` 对比。两个版本在同一台自托管 Windows x64 机器上、以合成的基准账号分别测得：**[在基准测试页查看]($url)**"
  echo
  cat "$highlights"
  echo
  echo "<!-- /bench -->"
} > "$work/section.md"
gh release view "$tag" --repo "$GITHUB_REPOSITORY" --json body -q .body > "$work/body.md"
# 读两遍正文：第一遍只看有没有结束标记（#1474）
awk -v f="$work/section.md" -v anchor='<a name="weflow-download"></a>' '
  function flush() { for (; blank > 0; blank--) print "" }
  { sub(/\r$/, "") }
  pass == 1 { if ($0 == "<!-- /bench -->") closed = 1; next }
  # 旧的一节有结束标记时整节去掉；只有开始标记（说明被改坏了）时只去掉这个标记，不删它后面的内容
  /^<!-- bench -->$/ { skip = closed; next }
  skip && /^<!-- \/bench -->$/ { skip = 0; after = 1; next }
  # 去掉旧的一节时遇到下载的锚点就停下，下载一节不随它删掉
  skip && $0 == anchor { skip = 0 }
  skip { next }
  after && $0 == "" { after = 0; next }
  { after = 0 }
  # 空行等到后面有内容时才写出：正文末尾的空行不写，这一节前面每次都只空一行
  $0 == "" { blank++; next }
  $0 == anchor && !done { flush(); while ((getline l < f) > 0) print l; print ""; done = 1 }
  { flush(); print; printed = 1 }
  END { if (!done) { if (printed) print ""; while ((getline l < f) > 0) print l } }
' pass=1 "$work/body.md" pass=2 "$work/body.md" > "$work/notes.md"
gh release edit "$tag" --repo "$GITHUB_REPOSITORY" --notes-file "$work/notes.md"
if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
  cat "$work/section.md" >> "$GITHUB_STEP_SUMMARY"
fi
