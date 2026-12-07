"""基准测试的队列（#688）：bench.yml 收到的测量请求，在测完之前保存在 gh-pages 分支上。

用法：
  python bench_queue.py plan --pages DIR --event EVENT [--night] --outputs FILE --summary FILE
    环境变量 COMMITS、RUNS、SEED、GROUP_MESSAGES、CONVERSATIONS、LOAD_SECONDS、ONLY、FORCE、RELEASE_TAG、PR
    由 bench.yml 传入，另外还读 GITHUB_RUN_ID 等
  python bench_queue.py done --pages DIR --results DIR

提交在日本时间的夜间测量（[`NIGHT`]）。白天请求的运行不会一直占着一个作业等到夜间：它的请求在
`<pages>/bench/queue.json` 里等待，bench.yml 的夜间运行从 23:30 起按顺序测量那里的请求（bench-commits.py），
直到夜间结束。夜间运行（`--event night`）是在默认分支上不带提交、手动发起的运行，由 runner 所在的电脑在 23:25
发起（`.github/bench/night.ps1`，#1001），在 GitHub 的机器上由 queue 作业等到 23:30。
队列里的请求不会被取消或替换，在并发组里等待的运行则会。

`plan` 在 queue 作业里，从带历史和 tag 的仓库检出中运行（用来解析提交）：
  - 手动或由 release.yml 发起、关闭了 `night` 的运行立即交给 measure 作业（`mode=now`、`request=<JSON>`），
    队列保持不变；从默认分支以外的分支发起的运行（`OTHER_BRANCH` 是分支名）也一样：
    队列由默认分支的工作流测量和发布，而在分支上的试跑可能关掉了自己的发布
  - 打开 `night` 时，请求排到队列末尾，其中的提交解析成完整的 SHA（分支或 HEAD 保持请求时的提交）；
    已经是夜间时，measure 作业立即接手队列（`mode=drain`），否则由夜间运行接手（`mode=none`）
  - 夜间运行先把上次检查以来合并的带 `bench` 标签的 PR 排进队列，各测合并前后（[`queue_bench_prs`]），
    并带上 PR 号（`pr`），publish 作业在这个 PR 下评论对比；队列的 `labeled` 记着已经检查过的 PR，
    每个 PR 只排一次。从默认分支以外的分支发起的夜间运行不碰队列（`mode=none`）：队列属于默认分支
  - 夜间时段内的夜间运行：队列里有请求时为 `mode=drain`；队列为空时，只在周五的夜间（[`calibration_night`]）
    这样做，让 runner 检查 #605 的校准是否更换了 profile：新的 profile 就是新的环境，bench-commits.py
    `--backfill` 从 23:30 起用整个夜间先测量 [`backfill_requests`] 列出的内容。队列为空的其他夜晚不用 runner
    （`mode=none`）
  - 每晚只有一个 measure 作业接手队列：队列的 `taken` 记下某次运行为之发出 measure 作业的那个夜晚
    （[`night_began`]），同一晚之后的夜间运行不再使用 runner，过了夜间才来的也一样；
    夜间时段内请求的运行仍立即交给 runner，因为之前接手队列的作业看不到它

输出写进 `--outputs`，做了什么（用中文）写进 `--summary`，每次调用都替换这两个文件：推送队列与另一次推送冲突时，
工作流会再调用一次。

`done` 在 publish 作业里运行：measure 作业处理过的每个请求（`<results>/<i>/run.json`）测完后离开队列；
夜间结束时没测完的留下，换成 bench-commits.py 说的下一次要请求的内容（`next`）；没轮到的保持原样。
夜间结束时没测完、本来不在任何队列里的补测排到队列最前面。在队列之外测完的请求（立即测量的，或者补测）
会把队列里请求同样内容的请求（[`asks_alike`]）移出：带 PR 号手动测过的 PR、已经写过发布说明的版本不再测量，
PR 也加进队列的 `labeled`，夜间运行同样不会再排它。单独发布之前没发布的结果的请求（`pending`）不改动队列。
"""

import argparse
import datetime
import json
import os
import re
import subprocess
import sys
import urllib.request

# 测量提交的时段：日本时间 23:30 到 05:00（日本没有夏令时）。bench.yml 等待夜间的步骤和 bench-runner.sh
# 用的是同样的时段。
JST = datetime.timezone(datetime.timedelta(hours=9))
NIGHT = (datetime.time(23, 30), datetime.time(5, 0))
# 请求的选项及其默认值，键名与 bench.yml 的输入相同
OPTIONS = {"runs": "5", "seed": "1", "group_messages": "200000", "conversations": "300", "load_seconds": "90",
           "only": ""}


def at_night(now=None):
    """日本时间现在是否在 NIGHT 时段内。"""
    t = (now or datetime.datetime.now(JST)).astimezone(JST).time()
    return t >= NIGHT[0] or t < NIGHT[1]


def night_began(now=None):
    """`now` 所在的夜间从日本时间哪一天的 23:30 开始：夜间结束之前是前一天（午夜之后的运行仍属于前一晚），
    否则是当天。"""
    now = (now or datetime.datetime.now(JST)).astimezone(JST)
    return now.date() - datetime.timedelta(days=1) if now.time() < NIGHT[1] else now.date()


def calibration_night(now=None):
    """这是否是 #605 的校准（日本时间周五 02:40 运行）之后的那个夜间，即周五 23:30 开始的夜间。"""
    return night_began(now).weekday() == 4


def git(*args):
    return subprocess.run(["git", *args], check=True, capture_output=True, text=True).stdout.strip()


def resolve(ref):
    for name in (ref, f"origin/{ref}"):
        try:
            return git("rev-parse", "--verify", "-q", f"{name}^{{commit}}")
        except subprocess.CalledProcessError:
            continue
    raise SystemExit(f"no commit named {ref!r}")


def is_branch(ref):
    """`ref` 是否是分支名（本地的或 origin 上的）而不是 tag；HEAD 不算分支名。"""
    def has(full):
        return subprocess.run(["git", "show-ref", "--verify", "-q", full]).returncode == 0
    return ref != "HEAD" and not has(f"refs/tags/{ref}") and (has(f"refs/heads/{ref}")
                                                             or has(f"refs/remotes/origin/{ref}"))


def merged_here(sha, into="HEAD"):
    """提交 `sha` 是否在 `into` 的历史里；`into` 默认是检出的 HEAD，夜间运行时就是默认分支。"""
    return subprocess.run(["git", "merge-base", "--is-ancestor", sha, into], capture_output=True).returncode == 0


def resolve_commits(text):
    """把逗号分隔的 `[NAME=]REF` 列表解析成 `[{ref, sha}]`：提交的名称是 NAME，没有时是 REF；
    分支会前进，只写分支名以后会指向别的提交，因此名称里带上提交（`branch@sha`）。"""
    commits = []
    for item in [r.strip() for r in text.split(",") if r.strip()]:
        name, _, rev = item.rpartition("=")
        name, rev = name.strip(), rev.strip()
        sha = resolve(rev)
        if not name and is_branch(rev):
            name = f"{rev}@{sha[:10]}"
        commits.append({"ref": name or rev, "sha": sha})
    return commits


def spec(c):
    """再次请求一个提交时的写法：名称加完整的 SHA，分支或 HEAD 因此保持原来的提交。"""
    says_more = c["ref"] != "HEAD" and not c["sha"].startswith(c["ref"])
    return f"{c['ref']}={c['sha']}" if says_more else c["sha"]


def api(path):
    """对仓库的 REST API 发一个 GET 请求，作业有令牌时带上令牌。"""
    headers = {"Accept": "application/vnd.github+json", "X-GitHub-Api-Version": "2022-11-28"}
    if os.environ.get("GITHUB_TOKEN"):
        headers["Authorization"] = f"Bearer {os.environ['GITHUB_TOKEN']}"
    url = f"https://api.github.com/repos/{os.environ.get('GITHUB_REPOSITORY', '334456777/WeFlow')}{path}"
    with urllib.request.urlopen(urllib.request.Request(url, headers=headers), timeout=60) as reply:
        return json.load(reply)


def merged_bench_prs():
    """已合并的带 `bench` 标签的 PR，最早合并的在前，是 issues API 列出的形式（`number`、
    `pull_request.merged_at`，没有合并提交）：取最近更新的一百个，最近合并或加了标签的 PR 都在其中。"""
    items = api("/issues?labels=bench&state=closed&sort=updated&direction=desc&per_page=100")
    merged = [i for i in items if (i.get("pull_request") or {}).get("merged_at")]
    return sorted(merged, key=lambda i: i["pull_request"]["merged_at"])


def merge_commit(number):
    """已合并的 PR 在 base 分支上产生的提交；一起合并的叠层 PR 共用一个。"""
    return api(f"/pulls/{number}")["merge_commit_sha"]


def pr_commits(number, sha):
    """已合并的 PR 要测的提交：合并前（`#N前`，合并提交的第一父提交）和合并后（`#N后`）。"""
    return f"#{number}前={sha}^,#{number}后={sha}"


def last_merges(count):
    """最后进入检出的 HEAD 的 `count` 个带 `bench` 标签的 PR 合并提交，写成 `[(PR 号, 合并提交)]`，最早的在前。
    一起合并的叠层 PR 共用一个合并提交，只算一次，与 [`queue_bench_prs`] 一样以其中第一个 PR 命名；
    合并到其他分支的 PR，在合并提交进入默认分支后才算。"""
    picked = {}
    for pr in reversed(merged_bench_prs()):
        sha = merge_commit(pr["number"])
        if not sha or not merged_here(sha):
            continue
        if sha not in picked and len(picked) == count:
            break
        # 从最新的往前：同一合并提交里较早的 PR（叠层的第一个）最后写入，合并提交以它命名
        picked[sha] = pr["number"]
    return [(number, sha) for sha, number in reversed(picked.items())]


STABLE = re.compile(r"v(\d+)\.(\d+)\.(\d+)")
# 环境里以 PR 自己的名称保存的合并前（`#N前`）或合并后（`#N后`）
PR_SIDE = re.compile(r"#(\d+)(前|后)")
# 新环境从上一个环境中重新测量的 PR 个数；没有上一个环境时，是它要测量的带 `bench` 标签的 PR 合并提交的个数
AGAIN = 5


def when(stamp):
    """API 的 ISO 8601 时间戳（`...Z`）或结果里的时间戳（`...+00:00`）表示的时间。"""
    return datetime.datetime.fromisoformat(stamp.replace("Z", "+00:00"))


def stable_releases():
    """已发布的正式版（`vX.Y.Z`，不含候选版），写成 `[(tag, published_at)]`，版本号最低的在前。"""
    releases = [r for r in api("/releases?per_page=100")
                if not r["draft"] and not r["prerelease"] and STABLE.fullmatch(r["tag_name"])]
    return sorted(((r["tag_name"], r["published_at"]) for r in releases),
                  key=lambda t: tuple(int(x) for x in STABLE.fullmatch(t[0]).groups()))


def last_measured(env):
    """环境最后测量的提交的 SHA。"""
    return max(env["results"], key=lambda sha: when(env["results"][sha]["measured_at"]))


def previous_env(index, key, finished):
    """`key` 之前补测测完的环境（`finished`）中最后测量过的一个（它最新的结果是这些环境中最新的），没有时为 None。
    补测没测完的环境（没测完就被取代的，或者只有队列测过的提交的）不算：它缺少补测要测的正式版和 PR，
    按它列出的清单会重测更早的环境早已测过的内容（#1700、#1702）。"""
    envs = [e for k, e in index.get("envs", {}).items() if k != key and k in finished and e.get("results")]
    return max(envs, key=lambda e: when(e["results"][last_measured(e)]["measured_at"]), default=None)


def names_held(env):
    """环境保存提交所用的每个名称：tag、`#N前`、`#564–#568后，#569前` 里的各个部分。"""
    return {name for r in env["results"].values() for ref in r.get("refs") or [] for name in ref.split("，")}


def prs_held(env):
    """环境以 PR 自己的名称保存了合并前后的 PR，写成 `{PR 号: (合并前, 合并后)}`；
    以一个名称测量的叠层（`#531–#536前`）不算其中的任何一个 PR。"""
    sides = {}
    for sha, r in env["results"].items():
        for ref in r.get("refs") or []:
            for name in ref.split("，"):
                if m := PR_SIDE.fullmatch(name):
                    sides.setdefault(int(m[1]), {})[m[2]] = sha
    return {n: (s["前"], s["后"]) for n, s in sides.items() if len(s) == 2}


def backfill_requests(index, key, finished, queued=()):
    """新环境 `key` 先测量的内容（#1254），让它立即有可以比较的结果，也能与上一个补测测完的环境
    （[`previous_env`]，`finished` 是补测测完的环境）对照：`[{commits, release_tag, pr}]`，按以下顺序：
      - 正式版：每个主版本中版本号最高的正式版，以及上一个环境最后测量的提交之后（不在它的历史里）、
        上一个环境没有的正式版，各带上它的前一个正式版，作为它发布说明的对比对象。最新的正式版排在最前：
        第一个测量的提交就是锚点。锚点越新，测量工具（由工作流的提交编译的 `serve_bench`）
        用到的路由和参数它认识的越多；不沿用上一个环境的锚点，两个环境的结果本来就不互相比较。
        其余的按版本号从低到高排列。
      - 这些正式版的发布说明（只作为另一个版本的前一个正式版而测量的除外）：各自与前一个正式版对比
        （`release_tag`），改写它的发布说明中「性能基准」一节
      - 上一个环境以 PR 自己的名称保存了合并前后的 PR 中最新的 AGAIN 个，用同样的名称重新测量；
        然后是合并提交在上一个环境最后测量的提交之后、上一个环境没有、队列里也没有请求测量
        （`queued`，PR 号）的每个带 `bench` 标签的 PR，测合并前后（`#N前`、`#N后`），最早合并的在前；
        带上 PR 号（`pr`），publish 作业在这个 PR 下评论对比。一起合并的叠层 PR 共用一个合并提交，
        只为其中第一个 PR 测一次。在那个提交之前合并的不列：上一个环境测过，或者队列会测。
    没有上一个环境时，正式版是每个主版本中版本号最高的，PR 是最后进入默认分支的 AGAIN 个带 `bench` 标签的
    PR 合并提交（[`last_merges`]）。在默认分支的检出（带 tag）中运行。"""
    releases = stable_releases()
    tags = [t for t, _ in releases]
    before = previous_env(index, key, finished)
    newest = {}
    for t in tags:
        newest[STABLE.fullmatch(t)[1]] = t
    noted = set(newest.values())
    if before:
        last, held = last_measured(before), names_held(before)
        noted |= {t for t in tags if t not in held and not merged_here(resolve(t), last)}
    noted = [t for t in tags if t in noted]
    bases = {t: tags[tags.index(t) - 1] for t in noted if tags.index(t) > 0}
    measured = [t for t in tags if t in noted or t in bases.values()]
    items = [{"commits": ",".join([measured[-1]] + measured[:-1])}]
    items += [{"commits": f"{bases[t]},{t}", "release_tag": t} for t in noted if t in bases]
    if not before:
        return items + [{"commits": pr_commits(n, sha), "pr": n} for n, sha in last_merges(AGAIN)]
    prs = prs_held(before)
    items += [{"commits": f"#{n}前={prs[n][0]},#{n}后={prs[n][1]}", "pr": n} for n in sorted(prs)[-AGAIN:]]
    seen = set()
    for pr in merged_bench_prs():
        n = pr["number"]
        if n in prs or n in queued:
            continue
        sha = merge_commit(n)
        if sha and merged_here(sha) and not merged_here(sha, last) and sha not in seen:
            seen.add(sha)
            items.append({"commits": pr_commits(n, sha), "pr": n})
    return items


def queue_path(pages):
    return os.path.join(pages, "bench", "queue.json")


def load_queue(pages):
    try:
        with open(queue_path(pages), encoding="utf-8") as f:
            return json.load(f)
    except FileNotFoundError:
        return {"format": 1, "requests": []}


def save_queue(pages, queue):
    os.makedirs(os.path.dirname(queue_path(pages)), exist_ok=True)
    with open(queue_path(pages), "w", encoding="utf-8") as f:
        json.dump(queue, f, ensure_ascii=False, indent=1)


def new_request(request_id, commits, options, force=False, release_tag="", pr=None):
    """工作流的这次运行请求的、队列里的一个请求，`commits` 是 resolve_commits 给出的提交；`pr` 是它测量合并前后的
    PR 的编号（带 `bench` 标签的，或者由运行的 `pr` 输入指定的），bench.yml 在这个 PR 下评论对比。"""
    server = os.environ.get("GITHUB_SERVER_URL", "https://github.com")
    run_id = os.environ.get("GITHUB_RUN_ID", "0")
    return {
        "id": request_id,
        "asked_at": datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="seconds"),
        "run": f"{server}/{os.environ.get('GITHUB_REPOSITORY', '')}/actions/runs/{run_id}",
        "commits": ",".join(spec(c) for c in commits),
        # 请求的两个提交是 base 和 head，单独保存：强制测量的请求被夜间结束打断时，`commits` 会缩减为剩下的提交
        "pair": [spec(c) for c in commits] if len(commits) == 2 else None,
        **options,
        "force": force,
        "release_tag": release_tag,
        "pr": pr,
    }


def request_from_env():
    """这次运行的请求，取自 bench.yml 通过环境变量传入的值。"""
    commits = resolve_commits(os.environ.get("COMMITS", ""))
    if not commits:
        raise SystemExit("no commits asked for")
    run = f"{os.environ.get('GITHUB_RUN_ID', '0')}-{os.environ.get('GITHUB_RUN_ATTEMPT', '1')}"
    options = {k: (os.environ.get(k.upper()) or default) for k, default in OPTIONS.items()}
    pr = os.environ.get("PR", "").strip().lstrip("#")
    if pr and not pr.isdigit():
        raise SystemExit(f"pr {pr!r} is no PR number")
    return new_request(run, commits, options, os.environ.get("FORCE") == "1", os.environ.get("RELEASE_TAG", ""),
                       int(pr) if pr else None)


def names(request):
    """请求中各个提交的名称，给人看的。"""
    return "，".join(item.rpartition("=")[0] or item[:10] for item in request["commits"].split(","))


def queue_bench_prs(queue):
    """把上次检查以来合并的每个带 `bench` 标签的 PR 排进队列（测合并前后），最早合并的在前，并返回做了什么。
    队列的 `labeled` 记着已经检查过的 PR，每个 PR 只排一次，它的请求测完、离开队列之后也一样；
    第一次检查时还没有 `labeled`，只记下此前合并的 PR，不排队。一起合并的叠层 PR 共用一个合并提交，
    只为其中第一个排一次。
    API 没有回答的 PR，或者合并提交还不在默认分支的检出里的 PR，不记下，下一晚再查。"""
    try:
        merged = merged_bench_prs()
    except (OSError, ValueError, KeyError) as e:
        return [f"- 没能列出带 `bench` 标签的 PR（{e}），下一晚再查"]
    if "labeled" not in queue:
        queue["labeled"] = sorted(pr["number"] for pr in merged)
        return [f"- 第一次检查带 `bench` 标签的 PR：已合并的 {len(merged)} 个只记下，不排队"]
    said, queued = [], {}
    for number in (pr["number"] for pr in merged if pr["number"] not in queue["labeled"]):
        try:
            sha = merge_commit(number)
        except (OSError, ValueError, KeyError) as e:
            said.append(f"- 没能取到 #{number} 的合并提交（{e}），下一晚再查")
            continue
        if not sha or not merged_here(sha):
            said.append(f"- #{number} 的合并提交还不在默认分支上，下一晚再查")
            continue
        if sha in queued:
            said.append(f"- #{number} 与 #{queued[sha]} 是同一个合并提交，不另外排队")
        else:
            request = new_request(f"pr-{number}", resolve_commits(pr_commits(number, sha)), dict(OPTIONS), pr=number)
            queue["requests"].append(request)
            queued[sha] = number
            said.append(f"- 新合并的 `bench` 标签 PR 排入夜间队列，第 {len(queue['requests'])} 位：{names(request)}")
        queue["labeled"].append(number)
    queue["labeled"].sort()
    return said


def plan(args):
    out, said = {"mode": "none"}, []
    night, tonight = at_night(), night_began().isoformat()
    queue = load_queue(args.pages)
    branch = os.environ.get("OTHER_BRANCH", "")
    if args.event == "night":
        if branch:
            # 队列和其中的 PR 属于默认分支
            said.append(f"- 夜间运行：从分支 {branch} 发起，不检查 PR，也不测量队列")
        else:
            said += queue_bench_prs(queue)
            if not night:
                # 过了夜间才手动发起，或者早于 queue 作业等待的时刻（bench.yml）
                said.append("- 夜间运行：开始时不在夜间时段，只检查带 `bench` 标签的 PR，不用基准机器")
            elif queue.get("taken") == tonight:
                said.append("- 夜间运行：今晚已有一次运行在测量队列，这次不用基准机器")
            elif queue["requests"]:
                out["mode"], queue["taken"] = "drain", tonight
                said.append(f"- 夜间运行：队列里有 {len(queue['requests'])} 个请求，按顺序测到日本时间 {NIGHT[1]:%H:%M}")
            elif calibration_night():
                # 让 runner 检查校准是否更换了 profile（bench-runner.sh）
                out["mode"], queue["taken"] = "drain", tonight
                said.append("- 夜间运行：队列为空；今天是校准日（周五），在 runner 上检查 profile 是否更换")
            else:
                said.append("- 夜间运行：队列为空，不用基准机器")
            save_queue(args.pages, queue)
    else:
        request = request_from_env()
        if not args.night or branch:
            out.update(mode="now", request=json.dumps(request, ensure_ascii=False))
            why = f"从分支 {branch} 发起，不进夜间队列" if branch else "关闭了 night"
            said.append(f"- 立即测量（{why}）：{names(request)}")
        else:
            queue["requests"].append(request)
            if night:
                out["mode"], queue["taken"] = "drain", tonight
            save_queue(args.pages, queue)
            place = f"排入夜间队列，第 {len(queue['requests'])} 位：{names(request)}"
            if night:
                said.append(f"- {place}；现在是夜间时段，立即按顺序测量队列")
            else:
                said.append(f"- {place}；日本时间 {NIGHT[0]:%H:%M} 的夜间运行开始测量")
    with open(args.outputs, "w", encoding="utf-8") as f:
        f.write("".join(f"{k}={v}\n" for k, v in out.items()))
    with open(args.summary, "w", encoding="utf-8") as f:
        f.write("## 排队\n\n" + "\n".join(said) + "\n\n")
    print(out["mode"])


def shas(request):
    """请求的各个提交的完整 SHA（`commits` 已经解析过）。"""
    return {item.rpartition("=")[2] for item in request["commits"].split(",")}


def asks_alike(a, b):
    """两个请求是否以相同的选项请求同样的东西：评论到同一个 PR 下的对比、写进同一个版本发布说明的对比，
    或者同样的提交。"""
    if any(str(a.get(k, "")) != str(b.get(k, "")) for k in OPTIONS):
        return False
    if a.get("pr") or b.get("pr"):
        return a.get("pr") == b.get("pr")
    if a.get("release_tag") or b.get("release_tag"):
        return a.get("release_tag") == b.get("release_tag")
    return shas(a) == shas(b)


def done(args):
    queue = load_queue(args.pages)
    by_id = {r["id"]: r for r in queue["requests"]}
    for name in sorted(os.listdir(args.results)):
        file = os.path.join(args.results, name, "run.json")
        if not os.path.exists(file):
            continue
        with open(file, encoding="utf-8") as f:
            run = json.load(f)
        # 单独发布的、之前没发布的结果（bench-commits.py 的 `publish_pending`）不代表队列里的任何请求
        if run["request"].get("pending"):
            continue
        request = by_id.get(run["request"]["id"])
        # 立即测量的运行和补测都不在队列里，别的运行也可能已经把请求移出。夜间结束时没测完的补测排到队列最前面，
        # 下一晚先接着测它；测完的补测与立即测量的请求一样，把队列里请求同样内容的请求移出。
        if request is None:
            if run["request"].get("backfill") and run.get("next"):
                queue["requests"].insert(0, {**run["request"], "commits": run["next"]["commits"],
                                             "force": run["next"]["force"]})
            elif not run.get("next"):
                queue["requests"] = [r for r in queue["requests"] if not asks_alike(r, run["request"])]
                # 带 PR 号测过的 PR 算作已经检查过：夜间运行不再把它排进队列
                pr = run["request"].get("pr")
                if pr and "labeled" in queue and pr not in queue["labeled"]:
                    queue["labeled"] = sorted(queue["labeled"] + [pr])
            continue
        if run.get("next"):
            request.update(commits=run["next"]["commits"], force=run["next"]["force"])
        else:
            queue["requests"].remove(request)
    save_queue(args.pages, queue)


def main():
    sys.stdout.reconfigure(encoding="utf-8")
    p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    modes = p.add_subparsers(dest="mode", required=True)
    pl = modes.add_parser("plan", help="queue the request of this run, or say to measure it now")
    pl.add_argument("--pages", required=True)
    pl.add_argument("--event", required=True, help="what started the run: `night` for a night's run, else its event")
    pl.add_argument("--night", action="store_true")
    pl.add_argument("--outputs", required=True)
    pl.add_argument("--summary", required=True)
    d = modes.add_parser("done", help="take the measured requests out of the queue")
    d.add_argument("--pages", required=True)
    d.add_argument("--results", required=True)
    args = p.parse_args()
    plan(args) if args.mode == "plan" else done(args)


if __name__ == "__main__":
    main()
