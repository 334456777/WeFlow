"""release-*.sh、pr-bench-comment.sh 的测试用的假 `gh`：按 `FAKE_GH_WORLD` 指向的 JSON 回答脚本用到的几种调用，
把每次调用记进 `FAKE_GH_LOG`（每行一个 JSON）。`--jq`（`-q`）交给系统的 jq（`-r -c`，与 gh 内置的 jq 输出相同：
文字原样，其余写成一行 JSON）。

世界的形状：
  {"default_branch": "main",
   "releases": [{"tagName", "isPrerelease", "isDraft", "publishedAt", "body"}],
   "prs": {"<号>": {"title", "labels", "merged", "baseRefName", "headRefName", "mergeCommit", "issues": [...]}},
   "issues": [{"number", "title", "labels", "state", "createdAt"}],
   "comments": {"<号>": [{"user": {"login"}, "body"}]},
   "failures": {"<调用>": n}}
`failures` 让某种调用（如 `graphql 11`、`pr list feat/a`、`release edit`，`gh api` 的 REST 调用写成
`POST repos/owner/repo/issues/7/comments` 这样的方法和路径）的前 n 次像 GitHub 出错那样失败。
不在 `prs` 里的编号，像 GitHub 对 issue 的编号那样回答「Could not resolve to a PullRequest」。

`release edit` 和发评论（REST 的 POST）改动世界，写回 `FAKE_GH_WORLD`：再运行一次脚本时读到的是改过的。
评论的作者是 `github-actions[bot]`（publish 作业的 GITHUB_TOKEN）。列评论时每页 30 条（GitHub 的默认），
`--paginate` 时像 gh 那样逐页套用 `--jq` 再接起来，否则只有第一页。
调用给出的文件（`-F <键>=@<文件>`、`--notes-file`）在脚本退出时就删掉了，所以调用时按原样（不转换换行符）读出，
记进日志的 `file`。
"""
import json
import os
import re
import subprocess
import sys

REPO = "owner/repo"
BOT = "github-actions[bot]"
PER_PAGE = 30


def option(args, name, default=None):
    return args[args.index(name) + 1] if name in args else default


def fields(args):
    """`-f`/`-F` 给出的 GraphQL 变量。"""
    return dict(args[i + 1].split("=", 1) for i, a in enumerate(args) if a in ("-f", "-F"))


def answer(value, args):
    """按 `--jq` 输出 `value`，没有 `--jq` 时输出 JSON。jq 的输出按字节转交：文字里的 `\\r\\n` 原样留着。"""
    expr = option(args, "--jq", option(args, "-q"))
    text = json.dumps(value, ensure_ascii=False)
    if expr is None:
        print(text)
        return 0
    done = subprocess.run(["jq", "-r", "-c", expr], input=text.encode("utf-8"), capture_output=True)
    sys.stdout.buffer.write(done.stdout)
    sys.stderr.buffer.write(done.stderr)
    return done.returncode


def rest(args):
    """`gh api` 的 REST 调用的方法和路径：没有 `-X` 时，有 `-f`、`-F` 或 `--input` 是 POST，否则是 GET，与 gh 相同。"""
    valued = {"-X", "--method", "-f", "--raw-field", "-F", "--field", "-H", "--header", "-q", "--jq", "--input"}
    path, i = None, 1
    while i < len(args):
        if args[i] in valued:
            i += 2
            continue
        if path is None and not args[i].startswith("-"):
            path = args[i]
        i += 1
    posting = any(a in ("-f", "--raw-field", "-F", "--field", "--input") for a in args)
    return option(args, "-X", option(args, "--method", "POST" if posting else "GET")).upper(), path


def named_file(args):
    """调用给出的文件（`-F <键>=@<文件>` 或 `--notes-file <文件>`）的内容，没有时为 None。"""
    for i, a in enumerate(args[:-1]):
        value = args[i + 1]
        if a in ("-F", "--field") and value.partition("=")[2].startswith("@"):
            path = value.partition("=")[2][1:]
        elif a == "--notes-file":
            path = value
        else:
            continue
        with open(path, encoding="utf-8", newline="") as f:
            return f.read()
    return None


def sent_fields(args, read):
    """REST 调用的字段：`-f` 的值是原样的文字，`-F` 的 `@<文件>` 换成文件的内容 `read`。"""
    sent = {}
    for i, a in enumerate(args[:-1]):
        if a in ("-f", "--raw-field", "-F", "--field"):
            key, _, value = args[i + 1].partition("=")
            sent[key] = read if a in ("-F", "--field") and value.startswith("@") else value
    return sent


def save(world):
    with open(os.environ["FAKE_GH_WORLD"], "w", encoding="utf-8") as f:
        json.dump(world, f, ensure_ascii=False, indent=1)


def comments(world, method, path, args, read):
    """`repos/owner/repo/issues/<号>/comments`：GET 按页列出 PR 下的评论，POST 发一条新评论。"""
    match = re.fullmatch(rf"repos/{REPO}/issues/(\d+)/comments", path or "")
    if match is None or method not in ("GET", "POST"):
        sys.stderr.write("gh: Not Found (HTTP 404)\n")
        return 1
    thread = world.setdefault("comments", {}).setdefault(match[1], [])
    if method == "POST":
        thread.append({"user": {"login": BOT}, "body": sent_fields(args, read)["body"]})
        save(world)
        return answer(thread[-1], args)
    pages = [thread[i:i + PER_PAGE] for i in range(0, len(thread), PER_PAGE)] or [[]]
    for page in pages if "--paginate" in args else pages[:1]:
        code = answer(page, args)
        if code:
            return code
    return 0


def releases(world, call, args, read):
    """`release view <tag> --json <字段>` 和 `release edit <tag> --notes-file <文件>`。"""
    tag = args[2]
    found = next((r for r in world.get("releases", []) if r["tagName"] == tag), None)
    if found is None or option(args, "--repo", REPO) != REPO:
        sys.stderr.write("release not found\n")
        return 1
    if call == "release view":
        return answer({k: found.get(k, "") for k in option(args, "--json").split(",")}, args)
    found["body"] = read
    save(world)
    print(f"https://github.com/{REPO}/releases/tag/{tag}")
    return 0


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
    method = path = None
    if args[:2] == ["api", "graphql"]:
        call = f"graphql {fields(args)['number']}"
    elif args[:1] == ["api"]:
        method, path = rest(args)
        call = f"{method} {path}"
    elif args[:2] in (["pr", "view"], ["pr", "list"]):
        call = f"pr {args[1]} {args[2] if args[1] == 'view' else option(args, '--head')}"
    else:
        call = " ".join(args[:2])
    read = named_file(args)
    log = os.environ["FAKE_GH_LOG"]
    seen = 0
    if os.path.exists(log):
        with open(log, encoding="utf-8") as f:
            seen = sum(1 for line in f if json.loads(line)["call"] == call)
    with open(log, "a", encoding="utf-8") as f:
        entry = {"call": call, "args": args, **({} if read is None else {"file": read})}
        f.write(json.dumps(entry, ensure_ascii=False) + "\n")
    if seen < world.get("failures", {}).get(call, 0):
        sys.stderr.write("HTTP 502: Bad Gateway (https://api.github.com/graphql)\n")
        return 1

    if method is not None:
        return comments(world, method, path, args, read)
    if call in ("release view", "release edit"):
        return releases(world, call, args, read)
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
