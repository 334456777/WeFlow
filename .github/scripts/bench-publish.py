"""把一次基准运行中一个请求的结果放进 gh-pages 分支（#601、#603、#688）。

用法：python bench-publish.py --pages DIR --results DIR --viewer DIR --outputs FILE --summary FILE

`--pages` 是 gh-pages 分支的检出，`--results` 是 bench-commits.py 为一个请求写出的文件夹（其中有 run.json 和
`<sha>/result.json`），`--viewer` 是查看页的文件所在的文件夹（`.github/bench`）。在 `<pages>/bench/` 下写出：
  - `data/<环境键>/<sha>.json`：测得的每份结果，替换同一提交的旧结果
  - `data/index.json`：每个环境（是什么、它的锚点）和其中的提交，带着请求测量时用的名称（tag 或分支；
    同一提交以别的名称再次请求时加上那个名称）和测量的时间；查看页从这里列出它们。新的环境有了结果才加进来。
  - 查看页 `index.html` 和 `compare.mjs`，与 `--viewer` 里的相同

输出环境键，用于提交信息；并把推到 gh-pages 的内容写进 `--summary`：多少份结果、查看页，以及每个提交与锚点对比的
`BENCH-<anchor>-<commit>` 引用。请求恰好指定了两个提交、环境里两者都有时，它们是 base 和 head：
摘要里加上两者对比的引用和查看页的地址，`--outputs` 写入 `key`、`url`、`base` 和 `head`（完整的 SHA）、
`base_name`，以及请求的 `release_tag` 和 `pr`，供发布说明和 PR 下的评论使用。每次调用都替换这两个文件：
推送与另一次推送冲突时，工作流会再调用一次。
"""

import argparse
import json
import os
import shutil
import sys
from urllib.parse import quote


def says_more(c):
    """请求测量时给提交起的名称是否比提交本身（SHA、SHA 的开头或 HEAD）更有信息。"""
    return c["ref"] != "HEAD" and not c["sha"].startswith(c["ref"])


def link_name(c):
    """查看页的地址里怎样写一个提交：名称更有信息时写名称，否则写 SHA。"""
    return quote(c["ref"] if says_more(c) else c["sha"][:12], safe="")


def main():
    sys.stdout.reconfigure(encoding="utf-8")
    p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    p.add_argument("--pages", required=True)
    p.add_argument("--results", required=True)
    p.add_argument("--viewer", required=True)
    p.add_argument("--outputs", required=True)
    p.add_argument("--summary", required=True)
    args = p.parse_args()

    with open(os.path.join(args.results, "run.json"), encoding="utf-8") as f:
        run = json.load(f)
    env, key = run["env"], run["env"]["key"]
    root = os.path.join(args.pages, "bench")
    data = os.path.join(root, "data")
    os.makedirs(os.path.join(data, key), exist_ok=True)
    index_path = os.path.join(data, "index.json")
    index = {"format": 1, "envs": {}}
    if os.path.exists(index_path):
        with open(index_path, encoding="utf-8") as f:
            index = json.load(f)
    # 还没有测过任何提交的环境（每个提交都推迟了）在有结果之前不列出
    if key in index["envs"] or any(c["measured"] for c in run["commits"]):
        held = index["envs"].setdefault(key, {k: v for k, v in env.items() if k != "key"})
    else:
        held = {}
    held.setdefault("results", {})
    if run.get("anchor"):
        held.setdefault("anchor", run["anchor"])

    for c in run["commits"]:
        sha = c["sha"]
        entry = held["results"].get(sha)
        if c["measured"]:
            with open(os.path.join(args.results, sha, "result.json"), encoding="utf-8") as f:
                result = json.load(f)
            if result["env"]["key"] != key:
                raise SystemExit(f"{sha}: measured in {result['env']['key']}, not {key}")
            shutil.copyfile(os.path.join(args.results, sha, "result.json"), os.path.join(data, key, f"{sha}.json"))
            entry = {"refs": (entry or {}).get("refs", []), "version": result["version"],
                     "measured_at": result["measured_at"], "only": result["only"], "quiet": result["quiet"]}
        if entry is None:
            continue
        if says_more(c) and c["ref"] not in entry["refs"]:
            entry["refs"].append(c["ref"])
        held["results"][sha] = entry

    with open(index_path, "w", encoding="utf-8") as f:
        json.dump(index, f, ensure_ascii=False, indent=1)
    for name in ("index.html", "compare.mjs"):
        shutil.copyfile(os.path.join(args.viewer, name), os.path.join(root, name))
    published = [c for c in run["commits"] if c["measured"]]
    anchor = held.get("anchor", "")
    owner = os.environ.get("GITHUB_REPOSITORY_OWNER", "334456777").lower()
    repo = os.environ.get("GITHUB_REPOSITORY", "334456777/WeFlow").split("/")[-1]
    viewer = f"https://{owner}.github.io/{repo}/bench/?env={key}"
    lines = [f"- {len(published)} 份结果推到 gh-pages，环境 `{key}`；查看页：{viewer}"]
    refs = [f"  - {c['ref']}：`BENCH-{anchor[:10]}-{c['sha'][:10]}`" for c in published if c["sha"] != anchor]
    if refs:
        lines += ["- 和锚点的对比（在 issue、PR 和提交说明里写这个引用，会自动链接到查看页）："] + refs
    outputs = {}
    # 恰好指定了两个提交的请求把它们记为 pair（bench_queue.py）：base 和 head。环境里两者都有结果时就比较，
    # 不论这次运行测了其中的哪些
    pair = []
    for item in run["request"].get("pair") or []:
        name, _, sha = item.rpartition("=")
        pair.append({"ref": name or sha, "sha": sha})
    if len(pair) == 2 and all(c["sha"] in held["results"] for c in pair):
        base, head = pair
        url = f"{viewer}&base={link_name(base)}&head={link_name(head)}"
        lines.append(f"- base 对 head：`BENCH-{base['sha'][:10]}-{head['sha'][:10]}`，查看页：{url}")
        outputs = {"key": key, "url": url, "base": base["sha"], "head": head["sha"], "base_name": base["ref"],
                   "release_tag": run["request"].get("release_tag", ""), "pr": run["request"].get("pr") or ""}
    if run.get("next"):
        waiting = sum(1 for c in run["commits"] if c.get("postponed"))
        lines.append(f"- {waiting} 个提交留在队列里，下一个夜间时段再测")
    with open(args.outputs, "w", encoding="utf-8") as f:
        f.write("".join(f"{k}={v}\n" for k, v in outputs.items()))
    with open(args.summary, "w", encoding="utf-8") as f:
        f.write("\n".join(lines) + "\n\n")
    print(key)


if __name__ == "__main__":
    main()
