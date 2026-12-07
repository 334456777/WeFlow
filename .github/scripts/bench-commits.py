"""在基准 runner 上逐个测量一组请求里的提交（#601、#603、#688），跳过已经测过的。

用法：python bench-commits.py --requests FILE --bench-dir DIR --tools DIR --index FILE --out DIR [--night]
          [--backfill]

在测量工具所属的提交（即工作流的提交）的检出中运行，工具已经编译到 `--tools` 里（`weflow.exe`、
`bench_account.exe`、`serve_bench.exe`）。`--bench-dir` 是 runner 自己的、比作业保留得更久的文件夹，
之前的运行已经有的东西不再安装、下载或重写：账号（`accounts/`）、测过的各提交的 weflow 二进制（`bin/<sha>/`）、
编译它们用的 clone（`src/`）、编译缓存（`target/`）、Rust 和 Python 的包（由 bench-runner.sh 准备）；
`profile/profile.json` 存在时，是在这台机器上校准出的账号 profile（#605），账号按它而不是默认的 profile 生成。
`--index` 是 gh-pages 分支的 `bench/data/index.json`（没有时表示还没有测过任何东西），说明每个环境已有哪些提交、
哪个是锚点。

`--requests` 是一个 JSON 对象，其中的 `requests` 是 bench_queue.py 由 bench.yml 的运行整理出的请求：
提交和选项（`runs`、`seed`、`group_messages`、`conversations`、`load_seconds`、`only`、`force`），依次测量。
提交写成 ref（SHA、tag、分支、`abc123^`），或者写成 `NAME=REF`，给它一个查看页上显示的名称（如
`#424前=c054035f^`）。对每个提交：解析成完整的 SHA；环境里已有它的完整结果时跳过（只测了 `only`
部分的结果会被完整的运行重测），除非带了 `force`；否则编译（保留了二进制时不编译），由 bench.py 与锚点一起测量。
还没有锚点的环境以第一个测量的提交为锚点。用两个名称请求两次的提交只测一次，两个名称都保留。

每份结果一测完就同时保存在 `<bench dir>/pending/<env key>/<sha>/`，直到 gh-pages 上有了它：
结果没能推到 gh-pages 的运行（上传或发布失败）不会丢失任何东西，下一次运行把它们与同一环境的第一个请求一起发布，
不再重测；这次没有那个环境的请求时（换了环境，或者别的大小的账号），每个环境单独写成一个只发布它们的请求
（`<out>/<i>/` 接在请求之后，`request` 带 `pending`）。同一次运行中之后的请求也从这里取用。
编译不过或测量中断的提交被略过并给出警告（旧提交可能无法用现在的工具编译），其余的继续；只有锚点失败才会停止运行。

带 `--backfill` 时（23:30 的那次运行），默认选项的环境还没补测过时（#605 的校准得出了新的 profile，
或者换了机器、测法或生成器的布局）先测量正式版、它们的发布说明和 PR（bench_queue.py 的 `backfill_requests`，
用 GITHUB_TOKEN 通过 API 列出），让它立即有可以比较的结果。这些请求只列一次，保存在 `<bench dir>/backfill/` 里，
直到各自测完；在此之前每晚都排在队列前面：之后才出现的正式版和 PR 由队列测量，在发布之前中断的运行（机器关了）
也不会丢掉清单里的任何一项。清单测完的环境记在 `<bench dir>/backfill/finished.txt` 里；
新环境的清单以其中最后测量的环境为上一个环境，清单还没测完就又换了环境的不算。

带 `--night` 时（夜间接手队列），只在 bench_queue.py 的 NIGHT 时段内编译和测量提交：时段结束后不再开始新的提交
（正在测的会测完）。请求里剩下的提交被推迟：它的 run.json 写明下一次要请求的内容（`next`），队列把它留到下一晚，
排在它后面的请求不开始。

对开始的第 i 个请求，写出：每个测过的提交的 `<out>/<i>/<sha>/result.json`（及其日志）；`<out>/<i>/run.json`，
记下请求、环境、锚点、请求的每个提交及其 SHA、名称、是否测过以及没测的原因（失败了、与另一个相同、被推迟）；
`<out>/<i>/summary.md`，记下运行情况（每个提交的结果、编译和测量的用时、机器有多忙、这个版本缺什么或什么失败了）。
`<out>/summary.md` 写明开始了多少个请求。这些摘要也打印到日志里；publish 作业把它们放到运行的 Summary 页面，
那里的网络比 runner 的稳定（runner 上失败的上传不会重试）。
"""

import argparse
import json
import os
import shutil
import subprocess
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import bench  # noqa: E402
from bench_queue import (NIGHT, OPTIONS, at_night, backfill_requests, new_request, resolve_commits,  # noqa: E402
                         spec)

TARGET = "x86_64-pc-windows-msvc"
# 不指定大小时运行使用的账号，不论这次运行用了哪个都保留
DEFAULT_SIZE = "s1-g200000-c300"


def git(*args, cwd=None):
    return subprocess.run(["git", *args], cwd=cwd, check=True, capture_output=True, text=True).stdout.strip()


def build(sha, bench_dir):
    """`sha` 的 weflow 二进制（有 alloc-stats feature 时还有带它的构建），只编译一次并保留。"""
    kept = os.path.join(bench_dir, "bin", sha)
    exe, alloc = os.path.join(kept, "weflow.exe"), os.path.join(kept, "weflow-alloc.exe")
    if os.path.exists(exe):
        os.utime(kept)
        return exe, alloc if os.path.exists(alloc) else None
    # 单独的 clone，比作业的检出保留得更久；仓库是公开的，因此其中不放令牌
    src = os.path.join(bench_dir, "src")
    if not os.path.isdir(os.path.join(src, ".git")):
        shutil.rmtree(src, ignore_errors=True)
        git("init", "-q", src)
        git("remote", "add", "origin", git("remote", "get-url", "origin"), cwd=src)
    git("fetch", "-q", "--depth=1", "origin", sha, cwd=src)
    git("checkout", "-q", "--detach", "--force", sha, cwd=src)
    git("clean", "-q", "-fdx", cwd=src)
    env = dict(os.environ, CARGO_TARGET_DIR=os.path.join(bench_dir, "target"))
    # 比 rust-toolchain.toml 还早的提交用测量工具自己的工具链编译（这里的 rustup 没有默认工具链）
    if not os.path.exists(os.path.join(src, "rust-toolchain.toml")):
        env["RUSTUP_TOOLCHAIN"] = channel_of(os.getcwd())
    note_toolchain(bench_dir, env.get("RUSTUP_TOOLCHAIN") or channel_of(src))
    cargo = ["cargo", "build", "--release", "-p", "weflow-cli", "--bin", "weflow", "--target", TARGET]
    print(f"== build {sha[:10]}", flush=True)
    subprocess.run(cargo, cwd=src, env=env, check=True)
    built = os.path.join(bench_dir, "target", TARGET, "release", "weflow.exe")
    os.makedirs(kept, exist_ok=True)
    shutil.copy2(built, exe)
    with open(os.path.join(src, "crates", "weflow-cli", "Cargo.toml"), encoding="utf-8") as f:
        has_alloc = any(line.startswith("alloc-stats") for line in f)
    # 有这个 feature 时，再编译同一提交统计分配次数的版本（#513）；只重编 weflow-cli
    if has_alloc:
        subprocess.run([*cargo, "--features", "alloc-stats"], cwd=src, env=env, check=True)
        shutil.copy2(built, alloc)
    return exe, alloc if has_alloc else None


def channel_of(root):
    """`root` 处检出的 rust-toolchain.toml 写的 Rust channel；没有时为 None。"""
    try:
        with open(os.path.join(root, "rust-toolchain.toml"), encoding="utf-8") as f:
            return next(line.split("=", 1)[1].strip().strip('"') for line in f if line.strip().startswith("channel"))
    except (OSError, StopIteration):
        return None


def note_toolchain(bench_dir, channel):
    """在 `toolchains-used.txt` 里记下 Rust 工具链 `channel` 最近一次使用的时间，
    让 bench-runner.sh 的清理保留最近用过的工具链：分散在几次运行里的补测，每个工具链只下载一次。"""
    if not channel:
        return
    with open(os.path.join(bench_dir, "toolchains-used.txt"), "a", encoding="utf-8") as f:
        f.write(f"{channel} {int(time.time())}\n")


def minutes(seconds):
    if seconds is None:
        return "-"
    if seconds < 60:
        return "不到 1 分钟"
    hours, mins = divmod(round(seconds / 60), 60)
    return f"{hours} 小时 {mins} 分钟" if hours else f"{mins} 分钟"


def load_outcome(result):
    """结果里的持续负载有没有运行：「有」、「还没有」（这个版本的 serve 拒绝负载测量要求的参数）或「没跑成」。"""
    if result.get("load"):
        return "有"
    said = result.get("load_failed") or ""
    return "还没有" if any(s in said for s in bench.UNSUPPORTED) else "没跑成"


def request_summary(run, out, elapsed):
    """一个请求的运行情况，用中文写给请求的人：先是环境，然后每个提交一行。"""
    env, anchor, commits, request = run["env"], run["anchor"], run["commits"], run["request"]
    m, acc = env["machine"], env["account"]
    profile = acc.get("profile") or {}
    outcome = {"measured": "测完", "reused": "沿用之前测完、没发布的结果", "held": "已测过，跳过",
               "build": "编译失败，跳过", "measure": "测量中断，跳过", "same": "与前面同名提交相同，一并记名",
               "postponed": "夜间时段已过，留到下一次"}
    short = {"measured": "测完", "held": "已测过", "reused": "沿用", "build": "编译失败", "measure": "测量中断",
             "same": "重复", "postponed": "延后"}
    counts = dict.fromkeys(short, 0)
    rows = []
    for c in commits:
        kind = c.get("failed") or ("same" if c.get("same_as") else "postponed" if c.get("postponed")
                                   else "reused" if c.get("reused") else "measured" if c["measured"] else "held")
        counts[kind] += 1
        quiet = cmds = unsupported = failed_runs = load = "-"
        file = os.path.join(out, c["sha"], "result.json")
        if c["measured"] and os.path.exists(file):
            with open(file, encoding="utf-8") as f:
                r = json.load(f)
            q = r.get("quiet") or {}
            quiet = f"{q.get('p50_pct', '-')}% / {q.get('p95_pct', '-')}%"
            entries = (r.get("commands") or {}).values()
            cmds = str(len(entries))
            unsupported = str(sum(1 for e in entries if e.get("unsupported")))
            failed_runs = str(sum(e.get("failed_runs", 0) for e in entries))
            load = load_outcome(r)
        # 用 SHA 请求的提交（HEAD 以 SHA 排队）没有别的名称可显示，只显示 SHA 的开头
        name = c["ref"][:10] if c["sha"].startswith(c["ref"]) else c["ref"]
        rows.append(f"| {name} | `{c['sha'][:10]}` | {outcome[kind]} | {minutes(c.get('build_s'))} | "
                    f"{minutes(c.get('measure_s'))} | {quiet} | {cmds} | {unsupported} | {failed_runs} | {load} |")
    tally = "，".join(f"{short[k]} {counts[k]}" for k in short)
    postponed = counts["postponed"]
    # 补测请求测的是什么：正式版、某个版本的发布说明，或者一个 PR
    part = (f"{request['release_tag']} 的发布说明" if request.get("release_tag")
            else f"#{request['pr']}" if request.get("pr") else "正式版")
    if request.get("pending"):
        heading = f"### 之前没发布的结果：环境 `{env['key']}`"
    elif request.get("backfill"):
        heading = (f"### 补测：新环境 `{env['key']}`，{part}"
                   + ("（接着之前已有的结果）" if run.get("continued") else "（第一批结果）"))
    else:
        heading = f"### 请求：{request['run']}" if request.get("run") else "### 请求"
    lines = [
        heading,
        "",
        f"- 环境 `{env['key']}`：{m['cpu']}，{m['cpus']} 个逻辑 CPU，{m['memory_gib']} GiB 内存；测法版本 {env['method']}",
        f"- 基准账号：种子 {acc['seed']}，{acc['messages']:,} 条消息，{acc['conversations']} 个会话，"
        + (f"profile `{profile['hash']}`（测于 {profile['measured']}）" if profile else "默认 profile"),
        (f"- 锚点 `{anchor[:10]}`" + ("（这个环境的第一个提交，这次新成为锚点）" if run["new_anchor"]
                                       else "（沿用这个环境原有的锚点）")) if anchor
        else "- 锚点：这个环境还没有，由之后第一个测量的提交担任",
        f"- {len(commits)} 个提交：{tally}；用时 {minutes(elapsed)}",
        *([f"- 夜间时段已过，{postponed} 个提交留在队列里，下一个夜间时段再测"] if postponed else []),
        "",
        "| 名字 | 提交 | 结果 | 编译 | 测量 | 其他进程 CPU（p50 / p95） | 命令 | 还没有 | 失败的运行 | 持续负载 |",
        "|---|---|---|---|---|---|---|---|---|---|",
        *rows,
        "",
    ]
    text = "\n".join(lines)
    with open(os.path.join(out, "summary.md"), "w", encoding="utf-8") as f:
        f.write(text)
    print(text, flush=True)


def clean_up(bench_dir, anchors, accounts):
    """删除下一次运行用不到的东西：锚点以外的二进制（测过的提交不会再测），以及这次运行用过的和默认大小以外的账号。"""
    root = os.path.join(bench_dir, "bin")
    for d in os.listdir(root) if os.path.isdir(root) else []:
        if d not in anchors:
            shutil.rmtree(os.path.join(root, d), ignore_errors=True)
    root = os.path.join(bench_dir, "accounts")
    for d in os.listdir(root) if os.path.isdir(root) else []:
        if d not in accounts | {DEFAULT_SIZE}:
            shutil.rmtree(os.path.join(root, d), ignore_errors=True)


def load_pending(pending_dir, index):
    """`pending/<env key>/<sha>/` 里之前测过、还没有发布的结果，写成 `{环境键: {sha: (文件夹, 结果)}}`；
    gh-pages 上已经有的删掉。结果属于哪个环境以结果自己记的环境为准，不看它放在哪个文件夹里。"""
    pending = {}
    os.makedirs(pending_dir, exist_ok=True)
    folders = []
    for name in os.listdir(pending_dir):
        top = os.path.join(pending_dir, name)
        if os.path.isdir(top):
            folders += [os.path.join(top, sha) for sha in os.listdir(top)]
            if not os.listdir(top):
                os.rmdir(top)
    for folder in folders:
        file = os.path.join(folder, "result.json")
        if not os.path.exists(file):
            shutil.rmtree(folder, ignore_errors=True)
            continue
        with open(file, encoding="utf-8") as f:
            kept = json.load(f)
        key, sha = kept["env"]["key"], kept["commit"]
        if sha in index.get("envs", {}).get(key, {}).get("results", {}):
            shutil.rmtree(folder, ignore_errors=True)
            continue
        pending.setdefault(key, {})[sha] = (folder, kept)
    return pending


class Run:
    """一次运行的各个请求共用的状态：夜间是否已过、还没发布的结果，以及要保留的东西。"""

    def __init__(self, args, index):
        self.args, self.index = args, index
        self.bench_dir, self.tools = os.path.abspath(args.bench_dir), os.path.abspath(args.tools)
        self.pending_dir = os.path.join(self.bench_dir, "pending")
        self.pending = load_pending(self.pending_dir, index)
        # 这次运行中已经由某个请求带上的待发布结果，其他请求不再重复带
        self.carried = set()
        self.late = False
        self.accounts, self.anchors = set(), set()

    def account(self, req):
        """请求大小的基准账号（需要时生成），以及在它上面测量的环境。"""
        seed, group_messages, conversations = (int(req[k]) for k in ("seed", "group_messages", "conversations"))
        # 每种大小一个账号，在两次运行之间保留（光是图片、视频和文件就要写约 2 GB）：
        # 只有生成器的布局、大小或 profile 变了，bench_account 才重新生成
        size = f"s{seed}-g{group_messages}-c{conversations}"
        account = os.path.join(self.bench_dir, "accounts", size)
        self.accounts.add(size)
        # 在这台机器上校准出的 profile（#605），没有时用默认的
        profile = os.path.join(self.bench_dir, "profile", "profile.json")
        subprocess.run([os.path.join(self.tools, "bench_account.exe"), account, "--weflow",
                        os.path.join(self.tools, "weflow.exe"), "--seed", str(seed), "--group-messages",
                        str(group_messages), "--conversations", str(conversations),
                        *(["--profile", profile] if os.path.exists(profile) else [])],
                       check=True, stdout=subprocess.DEVNULL)
        return account, bench.environment_of(account, int(req["load_seconds"]), self.args.load_workers)

    def backfill(self, queued):
        """默认选项的环境还没补测时先测量的请求（bench_queue.backfill_requests，其中不含 `queued` 里要测的 PR），
        不需要时为 []。#605 的校准得出新的 profile 时就是新环境，换了机器、测法或生成器的布局也是。
        补测测完的环境记在 `backfill/finished.txt` 里（[`finished`]）。不在其中、也还没有清单的环境列一次清单，
        不论它已有什么结果：清单没能列出的那一晚测过队列，或者补测之前有过立即测量，都还要补测（#1702）。
        清单保存在 `backfill/backfill-<key>.json` 里，直到某次运行把每个请求都测完（`request`）：
        在此之前每晚接着测清单里剩下的，在发布之前中断、没能把剩下的放回队列的运行之后也一样；
        之后才出现的正式版和带 `bench` 标签的 PR 归队列测量。还留着清单的另一个环境，补测没测完就被取代了：
        删掉它的清单。它不在 finished.txt 里，列出清单时也就不作为上一个环境（#1700），已有的结果照常保留。"""
        req = {**OPTIONS, "force": False, "release_tag": ""}
        key = self.account(req)[1]["key"]
        notes = os.path.join(self.bench_dir, "backfill")
        note = os.path.join(notes, f"backfill-{key}.json")
        finished = self.finished()
        for name in os.listdir(notes) if os.path.isdir(notes) else []:
            if name.startswith("backfill-") and name != os.path.basename(note):
                os.remove(os.path.join(notes, name))
        if os.path.exists(note):
            with open(note, encoding="utf-8") as f:
                return json.load(f)
        if key in finished:
            return []
        # 连不上 API 只影响补测，不影响整晚：照常测量队列，下一次队列运行再列出清单（bench-runner.sh 不更新
        # profile-seen）
        try:
            items = backfill_requests(self.index, key, finished, queued)
        except (OSError, ValueError, KeyError, subprocess.CalledProcessError) as e:
            print(f"::warning::environment {key} is not backfilled yet, but its backfill could not be listed: {e}",
                  flush=True)
            with open(os.path.join(self.args.out, "backfill-unlisted"), "w", encoding="utf-8") as f:
                f.write(f"{e}\n")
            return []
        first = [{**new_request(f"backfill-{key}-{i}", resolve_commits(item["commits"]), dict(OPTIONS),
                                release_tag=item.get("release_tag", ""), pr=item.get("pr")), "backfill": True}
                 for i, item in enumerate(items, 1)]
        print(f"environment {key} is not backfilled yet: measured first on "
              + "; ".join(r["commits"] for r in first), flush=True)
        os.makedirs(notes, exist_ok=True)
        with open(note, "w", encoding="utf-8") as f:
            json.dump(first, f, ensure_ascii=False, indent=1)
        return first

    def finished(self):
        """补测测完的环境的键，记在 `backfill/finished.txt` 里。runner 上还没有这个文件时，
        index.json 里已有结果、这里也没有清单的环境都算测完，先写进文件。"""
        notes = os.path.join(self.bench_dir, "backfill")
        file = os.path.join(notes, "finished.txt")
        if os.path.exists(file):
            with open(file, encoding="utf-8") as f:
                return set(f.read().split())
        listing = {name.removeprefix("backfill-").removesuffix(".json")
                   for name in (os.listdir(notes) if os.path.isdir(notes) else []) if name.startswith("backfill-")}
        done = {k for k, e in self.index.get("envs", {}).items() if e.get("results")} - listing
        self.note_finished(done)
        return done

    def note_finished(self, keys):
        """把补测测完的环境写进 `backfill/finished.txt`，替换原有的内容。"""
        notes = os.path.join(self.bench_dir, "backfill")
        os.makedirs(notes, exist_ok=True)
        with open(os.path.join(notes, "finished.txt"), "w", encoding="utf-8") as f:
            f.write("".join(f"{k}\n" for k in sorted(keys)))

    def let_go(self, key, req):
        """把测完的补测请求从它所在环境的清单里去掉；清单空了就删掉清单，这个环境的补测就测完了。"""
        note = os.path.join(self.bench_dir, "backfill", f"backfill-{key}.json")
        if not os.path.exists(note):
            return
        with open(note, encoding="utf-8") as f:
            left = [r for r in json.load(f) if r["id"] != req["id"]]
        if left:
            with open(note, "w", encoding="utf-8") as f:
                json.dump(left, f, ensure_ascii=False, indent=1)
        else:
            os.remove(note)
            self.note_finished(self.finished() | {key})

    def publish_pending(self, out, first):
        """`pending/` 里这次没有随请求带上的结果，每个环境写成一个只发布它们的请求（`pending`），依次放在
        `<out>/<first>/`、`<out>/<first + 1>/`……，返回写了几个。这些是这次没有请求的环境的结果：
        补测没测完就换了环境，别的大小的账号，或者夜间时段已过、请求没有开始。"""
        n = 0
        for key, waiting in sorted(self.pending.items()):
            left = [(sha, kept) for sha, kept in waiting.items() if (key, sha) not in self.carried]
            if not left:
                continue
            folder = os.path.join(out, str(first + n))
            commits = []
            for sha, (kept, r) in left:
                os.makedirs(os.path.join(folder, sha), exist_ok=True)
                shutil.copyfile(os.path.join(kept, "result.json"), os.path.join(folder, sha, "result.json"))
                commits.append({"ref": r.get("ref") or sha[:10], "sha": sha, "measured": True, "reused": True})
                self.carried.add((key, sha))
            r = left[0][1][1]
            anchor = r["anchor"]["commit"]
            self.anchors.add(anchor)
            run = {"request": {"id": f"pending-{key}", "pending": True}, "env": r["env"], "anchor": anchor,
                   "new_anchor": False, "continued": True, "commits": commits, "next": None}
            with open(os.path.join(folder, "run.json"), "w", encoding="utf-8") as f:
                json.dump(run, f, ensure_ascii=False, indent=1)
            request_summary(run, folder, None)
            n += 1
        return n

    def night_over(self):
        if self.args.night and not self.late and not at_night():
            print(f"the night ({NIGHT[0]:%H:%M}-{NIGHT[1]:%H:%M} JST) is over: what is left is postponed", flush=True)
            self.late = True
        return self.late

    def request(self, req, out):
        """测量一个请求，写进 `out`：run.json 记下的内容。"""
        started = time.time()
        os.makedirs(out, exist_ok=True)
        args, bench_dir, tools = self.args, self.bench_dir, self.tools
        runs, load_seconds, only, force = int(req["runs"]), int(req["load_seconds"]), req["only"], bool(req["force"])
        account, env = self.account(req)
        key = env["key"]
        print(f"environment {key}: {json.dumps(env, ensure_ascii=False)}", flush=True)
        held = self.index.get("envs", {}).get(key, {})
        anchor = held.get("anchor")
        results = held.get("results", {})
        waiting = self.pending.setdefault(key, {})
        # 环境此前是否已有结果；跨几个夜晚的补测从这里接着测
        continued = bool(results or waiting)
        if waiting:
            anchor = anchor or next(iter(waiting.values()))[1]["anchor"]["commit"]

        commits = resolve_commits(req["commits"])
        print("commits: " + ", ".join(f"{c['ref']} = {c['sha'][:10]}" for c in commits), flush=True)
        asked_specs = [spec(c) for c in commits]
        first_name = {}
        for c in commits:
            # 换了名称的同一个提交：只测一次，发布时两个名称都给它
            if c["sha"] in first_name:
                c.update(measured=False, same_as=first_name[c["sha"]])
                print(f"== {c['ref']} ({c['sha'][:10]}): the same commit as {c['same_as']}", flush=True)
                continue
            first_name[c["sha"]] = c["ref"]
            have = results.get(c["sha"])
            c["measured"] = force or not have or (bool(have.get("only")) and not only)
            if not c["measured"]:
                print(f"== {c['ref']} ({c['sha'][:10]}): already measured in {key}", flush=True)
            elif c["sha"] in waiting and not force:
                c["reused"] = True
        # 没有请求要测的待发布结果，跟着同一环境的第一个请求一起发布
        asked_shas = {c["sha"] for c in commits}
        extra = [{"ref": r.get("ref") or sha[:10], "sha": sha, "measured": True, "reused": True}
                 for sha, (_, r) in waiting.items() if sha not in asked_shas and (key, sha) not in self.carried]
        if extra:
            print(f"{len(extra)} results measured before but not published: published with this request", flush=True)
        commits += extra
        for c in commits:
            if c.get("reused"):
                self.carried.add((key, c["sha"]))
                os.makedirs(os.path.join(out, c["sha"]), exist_ok=True)
                shutil.copyfile(os.path.join(waiting[c["sha"]][0], "result.json"),
                                os.path.join(out, c["sha"], "result.json"))
        todo = [c for c in commits if c["measured"] and not c.get("reused")]
        new_anchor = bool(todo) and not anchor
        if new_anchor:
            anchor = todo[0]["sha"]
            print(f"environment {key} has no anchor yet: {anchor[:10]} becomes it", flush=True)

        anchor_exe = anchor_alloc = None
        if todo and any(c["sha"] != anchor for c in todo) and not self.night_over():
            anchor_exe, anchor_alloc = build(anchor, bench_dir)
        for c in todo:
            if self.night_over():
                c.update(measured=False, postponed=True)
                continue
            begin = time.time()
            try:
                exe, alloc = build(c["sha"], bench_dir)
            except subprocess.CalledProcessError as e:
                if c["sha"] == anchor:
                    raise
                print(f"::warning::{c['ref']} ({c['sha'][:10]}) does not build ({e.returncode}): left out",
                      flush=True)
                c.update(measured=False, failed="build")
                continue
            c["build_s"] = time.time() - begin
            argv = [sys.executable, os.path.join(os.path.dirname(os.path.abspath(__file__)), "bench.py"), "measure",
                    "--exe", exe, "--commit", c["sha"], "--ref", c["ref"], "--account", account,
                    "--out", os.path.join(out, c["sha"]), "--runs", str(runs),
                    "--load-seconds", str(load_seconds), "--load-workers", str(args.load_workers),
                    "--serve-bench", os.path.join(tools, "serve_bench.exe")]
            if alloc:
                argv += ["--alloc", alloc]
            if c["sha"] != anchor:
                argv += ["--anchor", anchor_exe, "--anchor-commit", anchor]
                if anchor_alloc:
                    argv += ["--anchor-alloc", anchor_alloc]
            if only:
                argv += ["--only", only]
            print(f"== measure {c['ref']} ({c['sha'][:10]})", flush=True)
            begin = time.time()
            code = subprocess.run(argv).returncode
            c["measure_s"] = time.time() - begin
            if code:
                if c["sha"] == anchor:
                    raise SystemExit(f"the anchor {anchor[:10]} could not be measured ({code})")
                print(f"::warning::measuring {c['ref']} ({c['sha'][:10]}) stopped ({code}): left out", flush=True)
                c.update(measured=False, failed="measure")
                continue
            keep = os.path.join(self.pending_dir, key, c["sha"])
            os.makedirs(keep, exist_ok=True)
            shutil.copyfile(os.path.join(out, c["sha"], "result.json"), os.path.join(keep, "result.json"))
            with open(os.path.join(keep, "result.json"), encoding="utf-8") as f:
                waiting[c["sha"]] = (keep, json.load(f))
            self.carried.add((key, c["sha"]))
        postponed = [c for c in commits if c.get("postponed")]
        # 被推迟的新锚点还不算锚点：之后的运行重新以它测量的第一个提交为锚点
        if new_anchor and any(c["sha"] == anchor for c in postponed):
            anchor, new_anchor = None, False
        if anchor:
            self.anchors.add(anchor)
        # 测完的补测请求从清单里去掉（backfill）；它的结果留在 pending/ 里等待发布
        if req.get("backfill") and not postponed:
            self.let_go(key, req)
        # 队列下一次请求的内容：请求的全部提交（这次测完的到时已经有结果，两个提交仍是 base 和 head）；
        # 带 `force` 时只有被推迟的提交，它们不论已有什么结果都会重测。
        following = None
        if postponed:
            following = {"commits": ",".join(spec(c) for c in postponed) if force else ",".join(asked_specs),
                         "force": force}
        run = {"request": req, "env": env, "anchor": anchor, "new_anchor": new_anchor, "continued": continued,
               "commits": commits, "next": following}
        with open(os.path.join(out, "run.json"), "w", encoding="utf-8") as f:
            json.dump(run, f, ensure_ascii=False, indent=1)
        request_summary(run, out, time.time() - started)


def main():
    sys.stdout.reconfigure(encoding="utf-8")
    p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    p.add_argument("--requests", required=True)
    p.add_argument("--bench-dir", required=True)
    p.add_argument("--tools", required=True)
    p.add_argument("--index", required=True)
    p.add_argument("--out", required=True)
    p.add_argument("--load-workers", type=int, default=4)
    p.add_argument("--night", action="store_true", help="start a commit only during NIGHT, postpone the rest")
    p.add_argument("--backfill", action="store_true",
                   help="a new environment of the default options is measured first on the releases and bench PRs")
    args = p.parse_args()
    # 测量期间机器不能自己进入睡眠：跨过睡眠计时的提交，墙钟时间会多出睡眠的时长。这个设置一直保持到进程结束。
    if sys.platform == "win32":
        import ctypes
        es_continuous, es_system_required = 0x80000000, 0x00000001
        ctypes.windll.kernel32.SetThreadExecutionState(es_continuous | es_system_required)
    out = os.path.abspath(args.out)
    os.makedirs(out, exist_ok=True)
    with open(args.requests, encoding="utf-8") as f:
        requests = json.load(f)["requests"]
    index = {}
    if os.path.exists(args.index):
        with open(args.index, encoding="utf-8") as f:
            index = json.load(f)

    run = Run(args, index)
    # 补测排在队列所有请求之前；其中队列里没有副本的，queue 作业排队时没有算进去
    ahead = 0
    if args.backfill and not run.night_over():
        first = run.backfill({r["pr"] for r in requests if r.get("pr")})
        if first:
            ids = {r["id"] for r in first}
            ahead = sum(1 for r in first if r["id"] not in {q.get("id") for q in requests}) if requests else 0
            requests = first + [r for r in requests if r.get("id") not in ids]
    begun = 0
    for i, req in enumerate(requests):
        # 只在夜间开始请求；被夜间结束打断的请求之后的请求保持原样
        if run.night_over():
            break
        run.request(req, os.path.join(out, str(i)))
        begun += 1
    alone = run.publish_pending(out, len(requests))
    run.anchors |= {e.get("anchor") for e in index.get("envs", {}).values()}
    clean_up(run.bench_dir, run.anchors, run.accounts)
    text = ("## 运行情况\n\n"
            + (f"- 新环境的补测有 {ahead} 个请求不在队列里，排在所有请求之前：队列里各请求的实际位次比排队时说的晚 {ahead} 位\n"
               if ahead else "")
            + f"- {len(requests)} 个请求，开始了 {begun} 个"
            + (f"；夜间时段已过，其余 {len(requests) - begun} 个留在队列里" if begun < len(requests) else "")
            + (f"\n- 另有 {alone} 个环境之前没发布的结果，这次没有它们的请求，单独发布" if alone else "")
            + "\n- 「还没有」是这个版本还没有的命令（命令行不认识它的子命令、选项或取值）；「失败的运行」是各命令运行失败的次数之和；"
            "持续负载「还没有」是这个版本的 `weflow serve` 还不认识测量用的参数，「没跑成」是服务没有启动或中途出错。\n\n")
    with open(os.path.join(out, "summary.md"), "w", encoding="utf-8") as f:
        f.write(text)
    print(text, flush=True)


if __name__ == "__main__":
    main()
