#!/usr/bin/env bash
# 发布包里附带的、构建发布版所用代码的许可（release.yml，#1111）：THIRD-PARTY-LICENSES.html 由 cargo-about 按
# .github/about/ 生成（每个 crate 和它的许可文本）；cargo-about 看不到的许可文件，按 THIRD-PARTY-LICENSES.html
# 链接的文件名复制进来。后者是本 workspace 的 crate 里取自其他项目的代码的许可（cargo-about 只看 crate
# 自己声明的许可），以及内置在程序里的 C 库的许可（内置它们的 crate 不列出这些许可，crate 自己的许可只管绑定代码）。
# 用法：third-party-licenses.sh <输出目录>   （PATH 里要有 cargo-about 和 jq；在仓库根目录运行）
set -euo pipefail
OUT=$1
mkdir -p "$OUT"

cargo about generate --fail \
  --config .github/about/about.toml \
  --manifest-path crates/weflow-cli/Cargo.toml \
  --output-file "$OUT/THIRD-PARTY-LICENSES.html" \
  .github/about/licenses.hbs

META=$(cargo metadata --format-version 1 --locked)
# copy <crate> <在它源码里的路径，可以带通配符> <在 OUT 里的文件名>
copy() {
  local dir file
  dir=$(jq -r --arg name "$1" '[.packages[] | select(.name == $name)][0].manifest_path // empty' <<< "$META")
  if [ -z "$dir" ]; then
    echo "$1 is not a dependency any more: drop it from $0 and from licenses.hbs" >&2
    exit 1
  fi
  dir=$(dirname "$dir")
  file=$(compgen -G "$dir/$2" | head -n 1 || true)
  if [ -z "$file" ]; then
    echo "no $2 in $1 ($dir)" >&2
    exit 1
  fi
  cp "$file" "$OUT/$3"
}
cp crates/weflow-silk/vendor/LICENSE-SKYPE.txt "$OUT/silk.txt"
cp crates/weflow-native/src/windows_db_key/LICENSE "$OUT/wx_key.txt"
# linux_key_helper/LICENSE 与它是同一份文件
cp crates/weflow-native/src/macos_key_helper/LICENSE "$OUT/weflow-desktop.txt"
copy zstd-sys 'zstd/LICENSE' zstd.txt
copy bzip2-sys 'bzip2-*/LICENSE' bzip2.txt
copy lzma-sys 'xz-*/COPYING' xz.txt
copy libmimalloc-sys 'c_src/mimalloc/v2/LICENSE' mimalloc.txt
ls -l "$OUT"
