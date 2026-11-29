#!/usr/bin/env bash
# release.yml 的检查。它们放在这里而不是工作流里，是因为 Actions 在运行每个步骤之前会打印步骤的脚本：
# 写在步骤里的拒绝信息会出现在每一次的日志里，看起来就像真的被拒绝了一样。
# 用法：
#   release-check.sh tag <tag>
#     在有 `origin` 的 clone 里运行；把 tag、sha、new、test 写进 GITHUB_OUTPUT
#   release-check.sh package <tag> <名称> <ext>
#     在放着下载的发布包的文件夹里运行
#   release-check.sh bench-base <tag> [<base>]
#     需要 gh；把 bench_base 写进 GITHUB_OUTPUT
set -euo pipefail

case "${1:-}" in
  tag)
    TAG="$2"
    # 测试 tag（test.<名称>）像发版一样构建和测试提交，但不发布任何东西。已推送的 tag（两种都一样）指定它的提交；
    # 用不存在的测试 tag 手动运行时，用运行所在的分支。
    if [[ "$TAG" =~ ^test\.[0-9A-Za-z._-]+$ ]]; then
      REFS="$(git ls-remote origin "refs/tags/$TAG" "refs/tags/$TAG^{}")"
      SHA="$(grep -F "refs/tags/$TAG^{}" <<< "$REFS" | cut -f1 || true)"
      [ -n "$SHA" ] || SHA="$(cut -f1 <<< "$REFS" | head -n 1)"
      [ -n "$SHA" ] || SHA="$GITHUB_SHA"
      echo "$TAG: test run at $SHA, nothing is published"
      echo "$TAG · test run @ $SHA: built and tested, nothing is published" >> "$GITHUB_STEP_SUMMARY"
      {
        echo "tag=$TAG"
        echo "sha=$SHA"
        echo "new=false"
        echo "test=true"
      } >> "$GITHUB_OUTPUT"
      exit 0
    fi
    if [[ ! "$TAG" =~ ^v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?(\+[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?$ ]]; then
      echo "::error::'$TAG' is not a release tag such as v1.2.3 or v1.2.3-beta.1, nor a test tag such as test.1"
      exit 1
    fi
    # 发版只用附注 tag。已有的 tag 保留它的提交，即 `<tag>^{}` 那一行（不带 `^{}` 的那一行是 tag 对象）；
    # 轻量 tag 没有这一行，拒绝。
    REFS="$(git ls-remote origin "refs/tags/$TAG" "refs/tags/$TAG^{}")"
    if [ -z "$REFS" ]; then
      NEW=true
      SHA="$GITHUB_SHA"
      echo "$TAG: new, will be tagged at $SHA"
      echo "$TAG · new tag from $GITHUB_REF_NAME @ $SHA" >> "$GITHUB_STEP_SUMMARY"
    else
      NEW=false
      SHA="$(grep -F "refs/tags/$TAG^{}" <<< "$REFS" | cut -f1 || true)"
      if [ -z "$SHA" ]; then
        echo "::error::$TAG is a lightweight tag; releases use annotated tags (git tag -a $TAG -m \"WeFlow $TAG\" <commit>)"
        exit 1
      fi
      echo "$TAG: annotated tag at $SHA"
      echo "$TAG · existing tag @ $SHA" >> "$GITHUB_STEP_SUMMARY"
    fi
    {
      echo "tag=$TAG"
      echo "sha=$SHA"
      echo "new=$NEW"
      echo "test=false"
    } >> "$GITHUB_OUTPUT"
    ;;
  package)
    TAG="$2" NAME="$3" EXT="$4"
    DIR="weflow-${TAG}-${NAME}"
    if command -v sha256sum >/dev/null; then sha256sum -c ./*.sha256; else shasum -a 256 -c ./*.sha256; fi
    if [ "${RUNNER_OS:-}" = "Windows" ]; then 7z x -y "$DIR.zip" > /dev/null; else tar -xzf "$DIR.tar.gz"; fi
    for f in "weflow$EXT" README.md README.zh-CN.md LICENSE licenses/THIRD-PARTY-LICENSES.html; do
      [ -f "$DIR/$f" ] || { echo "::error::$f is missing from the package"; exit 1; }
    done
    echo "the package holds weflow$EXT, README.md, README.zh-CN.md, LICENSE and the third-party licenses"
    BIN="$DIR/weflow$EXT"
    OUT="$("$BIN" --version)"
    echo "$OUT"
    if [[ "$TAG" == test.* ]]; then
      echo "a test tag: the version is not compared"
    elif [[ "$OUT" != "weflow ${TAG#v} ("* ]]; then
      echo "::error::weflow --version does not match the tag $TAG"
      exit 1
    else
      echo "weflow --version matches $TAG"
    fi
    "$BIN" config path
    if [ "${RUNNER_OS:-}" = "Windows" ]; then
      # C 运行时是静态链接的（#676）；构建时设置的 RUSTFLAGS 会悄悄替换 .cargo/config.toml 里的参数，
      # 程序就要装了 Visual C++ Redistributable 才能启动。
      rustup component add llvm-tools > /dev/null
      HOST="$(rustc -vV | sed -n 's/^host: //p')"
      OBJDUMP="$(rustc --print sysroot)/lib/rustlib/$HOST/bin/llvm-objdump.exe"
      DLLS="$("$OBJDUMP" -p "$BIN" | sed -n 's/^ *DLL Name: //p' | tr -d '\r')"
      echo "weflow$EXT imports: $(tr '\n' ' ' <<< "$DLLS")"
      if grep -qiE '^(vcruntime|msvcp|api-ms-win-crt)' <<< "$DLLS"; then
        echo "::error::weflow$EXT imports the Visual C++ runtime: it is not linked statically (+crt-static)"
        exit 1
      fi
    fi
    ;;
  bench-base)
    # 发版后基准测试的 base（#516）：指定了就用指定的，否则用上一个版本（由 release-previous.sh 选出）。
    # 没有上一个版本（第一次发版）时不做基准测试。
    TAG="$2" BASE="${3:-}"
    if [ -z "$BASE" ]; then
      PREV="$(bash "$(dirname "$0")/release-previous.sh" "$TAG")"
      BASE="$(jq -r '.tagName // empty' <<< "${PREV:-null}")"
      [ -n "$BASE" ] || echo "::warning::no earlier release to compare $TAG with: the benchmark is skipped"
    fi
    [ -z "$BASE" ] || echo "benchmark after the release: $BASE → $TAG" | tee -a "$GITHUB_STEP_SUMMARY"
    echo "bench_base=$BASE" >> "$GITHUB_OUTPUT"
    ;;
  *)
    echo "usage: $0 tag <tag> | package <tag> <name> <ext> | bench-base <tag> [<base>]" >&2
    exit 2
    ;;
esac
