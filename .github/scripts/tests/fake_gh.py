"""release-*.sh 的测试用的假 `gh`：按 `FAKE_GH_WORLD` 指向的 JSON 回答脚本用到的几种调用，把每次调用记进
`FAKE_GH_LOG`（每行一个 JSON）。`--jq` 交给系统的 jq（`-r -c`，与 gh 内置的 jq 输出相同：文字原样，其余写成一行 JSON）。

世界的形状：
  {"default_branch": "main",
   "releases": [{"tagName", "isPrerelease", "isDraft", "publishedAt"}],
   "prs": {"<号>": {"title", "labels", "merged", "baseRefName", "headRefName", "mergeCommit", "issues": [...]}},
   "issues": [{"number", "title", "labels", "state", "createdAt"}],
   "failures": {"<调用>": n}}
`failures` 让某种调用（如 `graphql 11`、`pr list feat/a`）的前 n 次像 GitHub 出错那样失败。
不在 `prs` 里的编号，像 GitHub 对 issue 的编号那样回答「Could not resolve to a PullRequest」。
"""
import json
import os
import subprocess
import sys


def option(args, name, default=None):
    return args[args.index(name) + 1] if name in args else default


def fields(args):
    """`-f`/`-F` 给出的 GraphQL 变量。"""
    return dict(args[i + 1].split("=", 1) for i, a in enumerate(args) if a in ("-f", "-F"))


def answer(value, args):
    """按 `--jq` 输出 `value`，没有 `--jq` 时输出 JSON。"""
    expr = option(args, "--jq")
    text = json.dumps(value, ensure_ascii=False)
    if expr is None:
        print(text)
        return 0
    done = subprocess.run(["jq", "-r", "-c", expr], input=text, capture_output=True, text=True, encoding="utf-8")
    sys.stdout.write(done.stdout)
    sys.stderr.write(done.stderr)
    return done.returncode


def not_a_pr(number):
    sys.stderr.write(f"GraphQL: Could not resolve to a PullRequest with the number of {number}. "
                     "(repository.pullRequest)\n")
    return 1


def labels(names):
    return {"nodes": [{"name": n} for n in names]}


def main():
    args = sys.argv[1:]
    with open(os.environ["FAKE_GH_WORLD"], encoding="utf-8") as f:
        world = json.load(f)
    prs = world.get("prs", {})
    if args[:2] == ["api", "graphql"]:
        call = f"graphql {fields(args)['number']}"
    elif args[:2] in (["pr", "view"], ["pr", "list"]):
        call = f"pr {args[1]} {args[2] if args[1] == 'view' else option(args, '--head')}"
    else:
        call = " ".join(args[:2])
    log = os.environ["FAKE_GH_LOG"]
    seen = 0
    if os.path.exists(log):
        with open(log, encoding="utf-8") as f:
            seen = sum(1 for line in f if json.loads(line)["call"] == call)
    with open(log, "a", encoding="utf-8") as f:
        f.write(json.dumps({"call": call, "args": args}, ensure_ascii=False) + "\n")
    if seen < world.get("failures", {}).get(call, 0):
        sys.stderr.write("HTTP 502: Bad Gateway (https://api.github.com/graphql)\n")
        return 1

    if call == "repo view":
        return answer({"nameWithOwner": "owner/repo", "defaultBranchRef": {"name": world["default_branch"]}}, args)
    if call == "release list":
        listed = [r for r in world["releases"] if not ("--exclude-drafts" in args and r.get("isDraft"))]
        wanted = option(args, "--json").split(",")
        return answer([{k: r[k] for k in wanted} for r in listed], args)
    if call.startswith("pr view"):
        pr = prs.get(args[2])
        if pr is None:
            return not_a_pr(args[2])
        return answer({"baseRefName": pr["baseRefName"], "mergeCommit": {"oid": pr["mergeCommit"]}}, args)
    if call.startswith("pr list"):
        merged = [{"number": int(n), "baseRefName": pr["baseRefName"], "mergeCommit": {"oid": pr["mergeCommit"]}}
                  for n, pr in prs.items() if pr["headRefName"] == option(args, "--head") and pr["merged"]]
        return answer(merged, args)
    if call.startswith("graphql"):
        number = fields(args)["number"]
        pr = prs.get(number)
        if pr is None:
            print(json.dumps({"data": {"repository": {"pullRequest": None}},
                              "errors": [{"type": "NOT_FOUND", "path": ["repository", "pullRequest"]}]}))
            return not_a_pr(number)
        issues = [{"number": i["number"], "title": i["title"], "labels": labels(i["labels"])} for i in pr["issues"]]
        return answer({"data": {"repository": {"pullRequest": {
            "number": int(number), "title": pr["title"], "merged": pr["merged"], "labels": labels(pr["labels"]),
            "closingIssuesReferences": {"nodes": issues}}}}}, args)
    if call == "issue list":
        since = option(args, "--search").removeprefix("created:>=")
        listed = [{"number": i["number"], "title": i["title"], "labels": [{"name": n} for n in i["labels"]]}
                  for i in world.get("issues", []) if i["state"] == "open" and i["createdAt"] >= since]
        return answer(listed, args)
    sys.stderr.write(f"fake gh does not know {args}\n")
    return 2


if __name__ == "__main__":
    sys.exit(main())
