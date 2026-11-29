#!/usr/bin/env bash
# web-release.yml 的检查。它们放在这里而不是工作流里，是因为 Actions 在运行每个步骤之前会打印步骤的脚本：
# 写在步骤里的拒绝信息会出现在每一次的日志里，看起来就像真的被拒绝了一样。
# 用法：
#   web-release-check.sh version <要发布的版本，为空时取 tag 里的版本>
#     在仓库根目录运行
#   web-release-check.sh unpublished <镜像>:<版本>
#     最多试 3 次，每次间隔 WEB_RELEASE_RETRY_DELAY 秒（默认 5）
#   web-release-check.sh anonymous <镜像>:<版本> <推送的 zip>
set -euo pipefail

case "${1:-}" in
  version)
    want="${2:-${GITHUB_REF_NAME#web-v}}"
    have=$(bun -p "require('./web/package.json').version")
    if [ "$want" != "$have" ]; then
      echo "::error::asked for $want, but web/package.json is $have"
      exit 1
    fi
    echo "web/package.json is $have, the version asked for"
    {
      echo "version=$have"
      echo "api=$(bun -p "require('./web/package.json').weflow.apiVersion")"
      echo "min=$(bun -p "require('./web/package.json').weflow.minBackendVersion")"
    } >> "$GITHUB_OUTPUT"
    ;;
  unpublished)
    # weflow 认为一个版本永远不会变，所以每个版本只发布一次。只有镜像仓库（registry）本身回答没有这个版本时，
    # 才继续推送：网络错误、5xx 或 429、登录失效或者没有 oras，都说明不了这个版本有没有发布，
    # 这时推送可能会替换已经发布的版本。
    ref="${2:?usage: $0 unpublished <image:version>}"
    if ! command -v oras > /dev/null; then
      echo "::error::oras is not installed, so it cannot be told whether $ref is published"
      exit 1
    fi
    delay="${WEB_RELEASE_RETRY_DELAY:-5}"
    for attempt in 1 2 3; do
      if out=$(oras manifest fetch --descriptor "$ref" 2>&1); then
        echo "::error::$ref is published already; raise the version in web/package.json"
        exit 1
      fi
      # oras（oras-go）把镜像仓库对 manifest 回答的 HTTP 404 变成 `<reference>: not found`，不看正文里的错误码
      # （MANIFEST_UNKNOWN、NAME_UNKNOWN）；其他回答（如 401、403）保留各自的文字。oras 自己会重试 429 和 5xx，
      # 这里的重试针对其余的情况（连接、DNS）。
      if grep -qF -- "$ref: not found" <<< "$out"; then
        echo "$ref is not published yet"
        exit 0
      fi
      printf '%s\n' "attempt $attempt of 3 gave no answer about $ref:" "$out"
      if [ "$attempt" -lt 3 ]; then
        sleep "$delay"
      fi
    done
    echo "::error::cannot tell whether $ref is published, so nothing is pushed: ${out%%$'\n'*}"
    exit 1
    ;;
  anonymous)
    oras logout ghcr.io
    mkdir pulled
    if oras pull "$2" -o pulled; then
      cmp pulled/weflow-web.zip "$3"
      echo "anonymous download: ok"
    else
      echo "::warning::${2%:*} cannot be downloaded without a login; make the package public once (Package settings → Change visibility)"
    fi
    ;;
  *)
    echo "usage: $0 version [version] | unpublished <image:version> | anonymous <image:version> <zip>" >&2
    exit 2
    ;;
esac
