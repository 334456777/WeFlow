#!/usr/bin/env bash
# 检查工作流和 shell 脚本（#1404），在仓库根目录运行。
# docs-check.yml 的 `actionlint, zizmor, shellcheck` 作业和本地都运行它：
# - actionlint：.github/workflows 的语法、表达式，以及 `run` 里的脚本（交给 shellcheck），
#   配置在 .github/actionlint.yaml
# - zizmor：工作流的安全问题，配置在 .github/zizmor.yml。设了 GH_TOKEN 时另做要联网的审计，
#   如核对固定的提交确实属于 action 的仓库、版本注释与提交相符；CI 里设了
# - shellcheck：参数给出的脚本，没有参数时是 `git ls-files '*.sh'` 列出的全部脚本
#
# 三个工具从各自官方的发布物下载这里固定的版本，核对 SHA-256 后放在 $XDG_CACHE_HOME/weflow-lint
# （默认 ~/.cache/weflow-lint）里复用。支持 Linux、macOS 的 x86_64 和 arm64，Windows 上在 WSL 里运行。
# 三个工具都运行完才退出，有一个报出问题就以 1 退出。
#
# 用法：workflow-lint.sh [<shell 脚本>...]
set -euo pipefail

# 升级时一起改版本和下面各平台的 SHA-256，只用发布满 3 天的版本（skill weflow-upgrade）。各发布物的 SHA-256：
#   gh api repos/<owner>/<repo>/releases/tags/<tag> --jq '.assets[] | "\(.digest) \(.name)"'
ACTIONLINT_VERSION=1.7.12
SHELLCHECK_VERSION=0.11.0
ZIZMOR_VERSION=1.33.1

case "$(uname -s)-$(uname -m)" in
  Linux-x86_64)
    actionlint=linux_amd64 actionlint_sha=8aca8db96f1b94770f1b0d72b6dddcb1ebb8123cb3712530b08cc387b349a3d8
    shellcheck=linux.x86_64 shellcheck_sha=b7af85e41cc99489dcc21d66c6d5f3685138f06d34651e6d34b42ec6d54fe6f6
    zizmor=x86_64-unknown-linux-gnu zizmor_sha=3e6a301c7a820a2501915f5a9de8c0486da82bdec7965f068477538a98743d43
    ;;
  Linux-aarch64 | Linux-arm64)
    actionlint=linux_arm64 actionlint_sha=325e971b6ba9bfa504672e29be93c24981eeb1c07576d730e9f7c8805afff0c6
    shellcheck=linux.aarch64 shellcheck_sha=68a8133197a50beb8803f8d42f9908d1af1c5540d4bb05fdfca8c1fa47decefc
    zizmor=aarch64-unknown-linux-gnu zizmor_sha=aa487c792a7cbbe86e4f8dccd3b66de33b3b51813c090aaa0842d7ea08a3fc35
    ;;
  Darwin-x86_64)
    actionlint=darwin_amd64 actionlint_sha=5b44c3bc2255115c9b69e30efc0fecdf498fdb63c5d58e17084fd5f16324c644
    shellcheck=darwin.x86_64 shellcheck_sha=c2c15e08df0e8fbc374c335b230a7ee958c313fa5714817a59aa59f1aa594f51
    zizmor=x86_64-apple-darwin zizmor_sha=8b609d38243c6dd6ddd29bf93d02d886eb507383fe4735b1cde73e66e4de4f29
    ;;
  Darwin-arm64)
    actionlint=darwin_arm64 actionlint_sha=aba9ced2dee8d27fecca3dc7feb1a7f9a52caefa1eb46f3271ea66b6e0e6953f
    shellcheck=darwin.aarch64 shellcheck_sha=339b930feb1ea764467013cc1f72d09cd6b869ebf1013296ba9055ab2ffbd26f
    zizmor=aarch64-apple-darwin zizmor_sha=68516d45723aac36e9c87c47d56e8418009fcb919c6ceb44514d85b9d0c1c011
    ;;
  *)
    echo "workflow-lint.sh: no prebuilt tools for $(uname -s) $(uname -m); on Windows, run it in WSL" >&2
    exit 2
    ;;
esac

if [ $# -gt 0 ]; then
  scripts=("$@")
else
  listed=$(git ls-files '*.sh')
  scripts=()
  while IFS= read -r path; do
    if [ -n "$path" ]; then scripts+=("$path"); fi
  done <<< "$listed"
fi

cache=${XDG_CACHE_HOME:-$HOME/.cache}/weflow-lint
mkdir -p "$cache"
tmp=$(mktemp -d "$cache/download.XXXXXX")
trap 'rm -rf "$tmp"' EXIT

# 下载 GitHub 仓库 <owner/repo> 的发布 <tag> 里的 <文件>，核对 SHA-256 后解压到 <目录>；目录已经在时直接用
fetch() {
  local repo=$1 tag=$2 asset=$3 sha=$4 dir=$5
  if [ -d "$dir" ]; then return; fi
  # 只加 --retry 时，curl 只重试超时和 HTTP 408、429、500、502、503、504 等暂时性错误。
  # GitHub 的下载偶尔回答别的状态码（如 618，#1509），因此任何错误都重试；重试下载的文件同样核对 SHA-256。
  curl -sSfL --retry 3 --retry-all-errors -o "$tmp/$asset" "https://github.com/$repo/releases/download/$tag/$asset"
  if command -v sha256sum > /dev/null; then
    echo "$sha  $tmp/$asset" | sha256sum -c --quiet
  else
    echo "$sha  $tmp/$asset" | shasum -a 256 -c --quiet
  fi
  mkdir "$tmp/files"
  tar -xzf "$tmp/$asset" -C "$tmp/files"
  mv "$tmp/files" "$dir"
}

fetch rhysd/actionlint "v$ACTIONLINT_VERSION" "actionlint_${ACTIONLINT_VERSION}_$actionlint.tar.gz" "$actionlint_sha" \
  "$cache/actionlint-$ACTIONLINT_VERSION"
fetch koalaman/shellcheck "v$SHELLCHECK_VERSION" "shellcheck-v$SHELLCHECK_VERSION.$shellcheck.tar.gz" "$shellcheck_sha" \
  "$cache/shellcheck-$SHELLCHECK_VERSION"
fetch zizmorcore/zizmor "v$ZIZMOR_VERSION" "zizmor-$zizmor.tar.gz" "$zizmor_sha" "$cache/zizmor-$ZIZMOR_VERSION"
# actionlint 在 PATH 里找 shellcheck，因此用的也是这里的版本
PATH=$cache/actionlint-$ACTIONLINT_VERSION:$PATH
PATH=$cache/shellcheck-$SHELLCHECK_VERSION/shellcheck-v$SHELLCHECK_VERSION:$PATH
PATH=$cache/zizmor-$ZIZMOR_VERSION:$PATH

status=0
echo "== actionlint $ACTIONLINT_VERSION"
# 不用 pyflakes 检查 `shell: python` 的脚本：结果不随本机装没装它而变
actionlint -pyflakes= || status=1
echo "== zizmor $ZIZMOR_VERSION"
zizmor . || status=1
echo "== shellcheck $SHELLCHECK_VERSION: ${#scripts[@]} scripts"
shellcheck "${scripts[@]}" || status=1
exit "$status"
