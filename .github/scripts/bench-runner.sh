#!/usr/bin/env bash
# bench.yml 在基准 runner 上的 measure 作业（#601、#603），由 Git 的 bash 在作业检出的根目录运行。
# runner 在两次运行之间保留 $WEFLOW_BENCH_DIR（来自它的 .env），之前的运行准备好的东西直接复用，不再安装、下载或重写：
# Rust（cargo/、rustup/）、编译缓存（target/）、uv 和它安装的 Python、装有 psutil 的 venv（不用 PowerShell：
# runner 的账户可能不允许运行脚本），以及 bench-commits.py 放在那里的东西（账号、二进制、编译各个提交用的 clone）。
#
# 用法：
#   bench-runner.sh measure
#     环境变量 MODE 和 REQUEST 由 bench.yml 的 queue 作业给出。MODE=now 时立即测量 REQUEST（bench_queue.py
#     写出的一个请求）。MODE=drain 时按顺序测量 gh-pages 分支上队列里的请求，只在夜间（bench_queue.py 的 NIGHT，
#     日本时间 23:30 到 05:00）进行：过了夜间就什么也不准备、不编译，并在 results/summary.md 里说明；
#     开始前先在新 profile 的环境里补测正式版和带 bench 标签的 PR（bench-commits.py --backfill）。队列为空时，
#     只有 profile 与 profile-seen 记下的不同，或者之前开始的补测还没测完，才会补测。
#   bench-runner.sh clean
#     删除下一次运行用不到的东西：既不是这个提交用的、最近 TOOLCHAIN_DAYS 天里也没用过的 Rust 工具链
#     （在这里编译的旧提交带着自己的工具链，跨几次运行的补测期间会保留它；bench-commits.py 在
#     toolchains-used.txt 里记下每个工具链用过的时间）、超过 TARGET_LIMIT_MIB 的编译缓存、
#     clone 里已经不可达的对象，以及这次运行留在检出目录里的文件（二进制和账号已由 bench-commits.py 删掉）。
set -euo pipefail

: "${WEFLOW_BENCH_DIR:?the runner has no WEFLOW_BENCH_DIR in its .env}"
dir=$(cygpath -m "$WEFLOW_BENCH_DIR")
export CARGO_HOME="$dir/cargo" RUSTUP_HOME="$dir/rustup" CARGO_TARGET_DIR="$dir/target"
# 用 POSIX 路径：PATH 按冒号分割，而盘符路径（X:/...）里有冒号
PATH="$(cygpath -u "$CARGO_HOME/bin"):$PATH"
target=x86_64-pc-windows-msvc
tmp=$(cygpath -m "$RUNNER_TEMP")
venv="$dir/venv-psutil-7.2.2"
UV_VERSION=0.12.19
UV_SHA256=6dbb02d79e419522f1c500f0adb1cddcff0cda7d59b0d66ea7f5e3b4a1b2f5f0
export UV_PYTHON_INSTALL_DIR="$dir/python" UV_CACHE_DIR="$dir/uv-cache"
TARGET_LIMIT_MIB=30720
TOOLCHAIN_DAYS=14

case "${1:-}" in
  measure)
    git fetch -q origin gh-pages
    git show origin/gh-pages:bench/data/index.json > index.json 2>/dev/null || rm -f index.json
    night=()
    if [ "$MODE" = drain ]; then
      git show origin/gh-pages:bench/queue.json > requests.json 2>/dev/null || echo '{"requests": []}' > requests.json
      night=(--night --backfill)
      mkdir -p results
      # 过了夜间才拿到 runner 的队列运行（之前 runner 被另一个运行占着）不测量，队列保持原样
      now=$(( ($(date -u +%s) + 9 * 3600) % 86400 ))  # 日本时间当天已过的秒数（日本没有夏令时）
      if [ "$now" -ge $(( 5 * 3600 )) ] && [ "$now" -lt $(( 23 * 3600 + 30 * 60 )) ]; then
        printf '## 运行情况\n\n- 拿到 runner 时夜间时段已过，没有测量，队列留到下一个夜间时段\n' > results/summary.md
        exit 0
      fi
      # 队列为空时，只有两种情况要测量：新的 profile（#605 的校准）要补测新环境（bench-commits.py --backfill），
      # 或者之前的运行没测完的补测，bench-commits.py 把它的清单保存在 backfill/ 里。
      # profile-seen 保存上一次队列运行处理过的 profile 的哈希；profile 还是那一个、也没有这样的清单时，不必编译工具。
      profile_sha=$( { cat "$dir/profile/profile.json" 2>/dev/null || true; } | sha256sum | cut -d' ' -f1)
      if ! grep -q '"id"' requests.json && [ "$profile_sha" = "$(cat "$dir/profile-seen" 2>/dev/null || true)" ] \
        && ! ls "$dir"/backfill/*.json > /dev/null 2>&1; then
        printf '## 运行情况\n\n- 队列为空，profile 没有更换，也没有没测完的补测，不测量\n' > results/summary.md
        exit 0
      fi
    else
      printf '{"requests": [%s]}' "$REQUEST" > requests.json
    fi

    if [ ! -x "$CARGO_HOME/bin/rustup.exe" ]; then
      curl -sSfLo "$tmp/rustup-init.exe" https://static.rust-lang.org/rustup/dist/x86_64-pc-windows-msvc/rustup-init.exe
      "$tmp/rustup-init.exe" -y --no-modify-path --default-toolchain none --profile minimal
    fi
    uv="$dir/uv-$UV_VERSION/uv.exe"
    if [ ! -x "$uv" ]; then
      curl -sSfLo "$tmp/uv.zip" "https://github.com/astral-sh/uv/releases/download/$UV_VERSION/uv-x86_64-pc-windows-msvc.zip"
      echo "$UV_SHA256  $tmp/uv.zip" | sha256sum -c --quiet
      unzip -oq "$tmp/uv.zip" -d "$dir/uv-$UV_VERSION"
    fi
    if [ ! -x "$venv/Scripts/python.exe" ]; then
      "$uv" venv --quiet --python 3.13 "$venv"
      "$uv" pip install --quiet --python "$venv/Scripts/python.exe" psutil==7.2.2
    fi

    echo "::group::build the tools"
    rustup show active-toolchain || rustup toolchain install
    rustup target add "$target"
    cargo build --release -p weflow-cli --target "$target" --bin weflow --example bench_account --example serve_bench
    mkdir -p tools
    cp "$CARGO_TARGET_DIR/$target/release/weflow.exe" "$CARGO_TARGET_DIR/$target/release/examples/bench_account.exe" \
      "$CARGO_TARGET_DIR/$target/release/examples/serve_bench.exe" tools/
    echo "::endgroup::"

    "$venv/Scripts/python.exe" .github/scripts/bench-commits.py --requests requests.json --bench-dir "$dir" \
      --tools tools --index index.json --out results "${night[@]}"
    # 记下这次队列运行处理过的 profile（它的环境的补测已经开始或者不需要）；
    # 补测清单没能列出时不记，留给下一次运行再看
    if [ "$MODE" = drain ] && [ ! -f results/backfill-unlisted ]; then echo "$profile_sha" > "$dir/profile-seen"; fi
    ;;
  clean)
    keep=$(rustup show active-toolchain 2>/dev/null | cut -d' ' -f1 || true)
    used="$dir/toolchains-used.txt"
    since=$(( $(date +%s) - TOOLCHAIN_DAYS * 86400 ))
    recent=$( [ -f "$used" ] && awk -v s="$since" '$2 >= s { print $1 }' "$used" | sort -u || true)
    if [ -n "$keep" ]; then
      for t in $(rustup toolchain list | cut -d' ' -f1); do
        [ "$t" = "$keep" ] && continue
        # 1.95.0 这样的 channel 对应的工具链名为 1.95.0-x86_64-pc-windows-msvc
        if printf '%s\n' "$recent" | grep -qxF "${t%-x86_64-pc-windows-msvc}"; then continue; fi
        rustup toolchain uninstall "$t"
      done
    fi
    # 只留下最近用过的记录
    if [ -f "$used" ]; then
      awk -v s="$since" '$2 >= s' "$used" > "$used.tmp" && mv "$used.tmp" "$used"
    fi
    if [ -d "$CARGO_TARGET_DIR" ]; then
      size=$(du -sm "$CARGO_TARGET_DIR" | cut -f1)
      if [ "$size" -gt "$TARGET_LIMIT_MIB" ]; then
        echo "the build cache holds $size MiB, past $TARGET_LIMIT_MIB: removed"
        rm -rf "$CARGO_TARGET_DIR"
      fi
    fi
    if [ -d "$dir/src/.git" ]; then
      git -C "$dir/src" reflog expire --expire=now --all
      git -C "$dir/src" gc --quiet --prune=now
    fi
    rm -rf tools results index.json requests.json
    ;;
  *)
    echo "usage: $0 measure | clean" >&2
    exit 2
    ;;
esac
