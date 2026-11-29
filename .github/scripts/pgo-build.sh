#!/usr/bin/env bash
# 为一个目标平台做 `weflow` 的 PGO 发布版构建（#500），在该平台的 runner 上运行：
#   1. 在 target/pgo-gen 编译插桩的 `weflow` 和 `bench_account`；
#   2. 用 `bench_account` 生成一个小的合成账号（固定种子，带媒体；真实数据从不进入 CI）；
#   3. 用插桩的 `weflow` 在这个账号上训练：各种格式和带媒体的导出、CLI 的读取，以及 `weflow serve`
#      命令 API 的每种读取（pgo-serve.py）；
#   4. 合并 profile，用它编译 `weflow`，放在 target/<target>/release，与普通 release 构建的位置相同。
# 训练没有运行到的代码按很少用到来优化。aarch64-pc-windows-msvc 只做普通的 release 构建：
# 那里插桩的程序一启动就崩溃（rustc 在那个平台上的 profiler 运行时）。
# 用法：pgo-build.sh <目标三元组> <可执行文件的后缀："" 或 .exe>
set -euo pipefail
TARGET=$1
EXT=$2
# PGO 的参数用 `--config` 传入，追加到 .cargo/config.toml 的 rustflags 后面（环境变量 RUSTFLAGS 会替换它们）。
# TOML 的字面量字符串保留 Windows 路径里的反斜杠。
rustflag() { printf "target.%s.rustflags=['%s']" "$TARGET" "$1"; }
if [ "$TARGET" = aarch64-pc-windows-msvc ]; then
  cargo build --release -p weflow-cli --bin weflow --target "$TARGET"
  exit
fi
GEN=target/pgo-gen
WORK=target/pgo-work
rm -rf "$WORK"
mkdir -p "$WORK"
# 用绝对路径：rustc 和训练的程序在别的目录里运行
abs() { if command -v cygpath >/dev/null; then cygpath -aw "$1"; else realpath "$1"; fi; }
RAW=$(abs "$WORK")/raw
if [ -n "$EXT" ]; then PYTHON=python; else PYTHON=python3; fi

rustup component add llvm-tools
SYSROOT=$(rustc --print sysroot)
HOST=$(rustc -vV | sed -n 's/^host: //p')
PROFDATA="$SYSROOT/lib/rustlib/$HOST/bin/llvm-profdata$EXT"

GEN_FLAG=$(rustflag "-Cprofile-generate=$RAW")
cargo build --release -p weflow-cli --bin weflow --target "$TARGET" --target-dir "$GEN" --config "$GEN_FLAG"
cargo build --release -p weflow-cli --example bench_account --target "$TARGET" --target-dir "$GEN" --config "$GEN_FLAG"
WEFLOW="$GEN/$TARGET/release/weflow$EXT"

# 生成账号时用的也是插桩的程序：这期间记下的计数丢掉
HOME_DIR=$(LLVM_PROFILE_FILE="$(abs "$WORK")/discard-%p.profraw" \
  "$GEN/$TARGET/release/examples/bench_account$EXT" "$WORK/account" --weflow "$WEFLOW" --seed 7 \
  --group-messages 30000 --conversations 60 | tail -n 1 | tr -d '\r')
rm -rf "$RAW" "$WORK"/discard-*.profraw
export WEFLOW_HOME=$HOME_DIR WEFLOW_LANG=en
manifest="$WORK/account/manifest.json"
GROUP=$(sed -n 's/.*"username": *"\([^"]*@chatroom\)".*/\1/p' "$manifest" | head -n 1)
FRIEND=$(sed -n 's/.*"username": *"\([^"@]*\)".*/\1/p' "$manifest" | head -n 1)
# 选一个不是微信支付的公众号：微信支付以外的公众号都有消息（#1068）
BIZ=$(sed -n 's/.*"username": *"\(gh_[^"]*\)".*/\1/p' "$manifest" | grep -vx gh_3dfda90e39d6 | head -n 1)
test -n "$GROUP" && test -n "$FRIEND" && test -n "$BIZ"

# 这里的命令都不联网：`--media` 里不含 emoji，不导出朋友圈的媒体和 HTML（头像），不用 AI。
# 一次运行失败只是让它的代码不进 profile，构建继续进行。
run() { "$WEFLOW" --json "$@" > /dev/null || echo "::warning::PGO training run failed: $*"; }
OUT=$WORK/out
for format in json chatlab chatlab-jsonl txt html excel sql weclone arkme-json; do
  run export messages "$GROUP" --format "$format" --out "$OUT/$format"
done
run export messages "$GROUP" --format json --media image,voice,video --out "$OUT/media"
run export messages "$FRIEND" --format html --media image,voice,video --out "$OUT/friend"
run export media --session "$GROUP" --out "$OUT/media-only"
run export sessions --out "$OUT/sessions.json"
run export contacts --out "$OUT/contacts.json"
run export footprint --out "$OUT/footprint.json"
run export media --session "$FRIEND" --type voice --out "$OUT/voice"
run chat sessions
run chat contacts
run chat detail "$GROUP"
run chat messages "$GROUP" --limit 5000
run chat messages "$GROUP" --limit 5000 --parsed
run chat search 好 --limit 500
run chat search 好 --session "$GROUP" --limit 500 --parsed
run chat dates "$GROUP"
run chat date-counts "$GROUP"
run chat images "$GROUP"
run chat voice-messages "$GROUP"
run chat resources --limit 2000
# 不给会话时这三条命令回答 `{}`，什么也不读
run chat export-stats "$GROUP" "$FRIEND"
run chat counts "$GROUP" "$FRIEND"
run chat statuses "$GROUP" "$FRIEND"
run analytics overall
run analytics rankings
run analytics time
run group list
run group members "$GROUP" --counts
run group ranking "$GROUP"
run group hours "$GROUP"
run group media "$GROUP"
run report annual years
run report annual generate
run report dual generate --friend "$FRIEND"
run sns timeline
run sns export --format json --out "$OUT/sns"
run biz accounts
run biz messages "$BIZ" --limit 0
run biz pay-records --limit 0
"$PYTHON" .github/scripts/pgo-serve.py "$WEFLOW" "$GROUP" "$FRIEND" || echo "::warning::PGO serve training failed"

"$PROFDATA" merge -o "$WORK/weflow.profdata" "$RAW"
cargo build --release -p weflow-cli --bin weflow --target "$TARGET" \
  --config "$(rustflag "-Cprofile-use=$(abs "$WORK")/weflow.profdata")"
# 保留 target/pgo-gen：rust-cache 会保存它，下一次运行的插桩构建只需编译 workspace 里的 crate
rm -rf "$WORK"
