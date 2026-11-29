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
awk -v f="$work/section.md" '
  { sub(/\r$/, "") }
  /^<!-- bench -->$/ { skip = 1; next }
  skip && /^<!-- \/bench -->$/ { skip = 0; after = 1; next }
  skip { next }
  after && $0 == "" { after = 0; next }
  { after = 0 }
  $0 == "<a name=\"weflow-download\"></a>" && !done { while ((getline l < f) > 0) print l; print ""; done = 1 }
  { print }
  END { if (!done) { print ""; while ((getline l < f) > 0) print l } }
' "$work/body.md" |
  # 去掉末尾的空行：读到的正文以空行结尾，每次运行都会再多出几行
  awk 'NF { for (; blank > 0; blank--) print ""; print; next } { blank++ }' > "$work/notes.md"
gh release edit "$tag" --repo "$GITHUB_REPOSITORY" --notes-file "$work/notes.md"
if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
  cat "$work/section.md" >> "$GITHUB_STEP_SUMMARY"
fi
