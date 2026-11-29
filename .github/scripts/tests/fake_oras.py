"""web-release-check.sh 的测试用的假 `oras`，把每次调用记进 `FAKE_ORAS_LOG`（每行一个 JSON）。

`FAKE_ORAS` 指向的 JSON 决定它怎样回答：
- `fetch`：`[[退出码, 输出], ...]`，第 i 次 `manifest fetch` 的回答，用完后重复最后一个；退出码不为 0 时写到标准错误
- `pull`：一个文件，`pull <引用> -o <目录>` 把它放成 `<目录>/weflow-web.zip`；没有时像没登录那样失败
"""
import json
import os
import shutil
import sys


def main():
    args = sys.argv[1:]
    with open(os.environ["FAKE_ORAS"], encoding="utf-8") as f:
        config = json.load(f)
    log = os.environ["FAKE_ORAS_LOG"]
    calls = []
    if os.path.exists(log):
        with open(log, encoding="utf-8") as f:
            calls = [json.loads(line) for line in f]
    with open(log, "a", encoding="utf-8") as f:
        f.write(json.dumps(args) + "\n")
    if args[:2] == ["manifest", "fetch"]:
        answers = config["fetch"]
        code, text = answers[min(sum(c[:2] == args[:2] for c in calls), len(answers) - 1)]
        print(text, file=sys.stderr if code else sys.stdout)
        return code
    if args[:1] == ["logout"]:
        print(f"Removed login credentials for {args[1]}")
        return 0
    if args[:1] == ["pull"]:
        if not config.get("pull"):
            print(f"Error: failed to resolve {args[1]}: response status code 401: unauthorized", file=sys.stderr)
            return 1
        shutil.copyfile(config["pull"], os.path.join(args[args.index("-o") + 1], "weflow-web.zip"))
        return 0
    print(f"fake oras does not know {args}", file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main())
