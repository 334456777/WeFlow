"""用两个二进制运行同样的 weflow 命令，比较它们的 JSON 回答。只打印计数。

用法：compare_commands.py <旧二进制> <新二进制> <WEFLOW_HOME> <命令文件>

命令文件每行一条命令，参数按 shell 的规则拆分（如 `analytics rankings --limit 10`）；跳过空行和以 `#` 开头的行。
每条命令都带 `--json`、以英文输出运行。每次运行都可能不同的键（生成的时间、用时）不参与比较；数值保留类型，
`1` 和 `1.0` 算作不同。只打印行号、退出码、计数和用时，不打印回答和命令的参数，因此命令里指定了会话时，输出也可以公开。

命令里可以写占位符 `{group}`、`{friend}`、`{biz}`：先用旧二进制运行 `chat sessions`，按会话的顺序取第一个群聊、
第一个不是系统账号的好友和第一个不是微信支付的公众号代入。命令文件因此不含会话 id，可以提交；取不到时报错退出。
"""
import json
import os
import shlex
import subprocess
import sys
import time

VOLATILE = {"updatedAt", "createdAt", "elapsed_ms", "diagnostics"}
PLACEHOLDERS = ("{group}", "{friend}", "{biz}")
# 不是好友的系统账号
SYSTEM_ACCOUNTS = {"filehelper", "weixin", "fmessage", "floatbottle", "medianote", "newsapp", "notifymessage",
                   "brandsessionholder", "brandservicesessionholder", "qqmail", "qmessage", "tmessage"}
# 微信支付：没有可以读的消息（#1068）
WECHAT_PAY = "gh_3dfda90e39d6"


def strip(value):
    """去掉每次运行都会变的键之后的回答。"""
    if isinstance(value, dict):
        return {k: strip(v) for k, v in value.items() if k not in VOLATILE}
    if isinstance(value, list):
        return [strip(v) for v in value]
    return value


def usernames(value):
    """按出现的顺序列出回答里所有 `username` 键的字符串值。"""
    if isinstance(value, dict):
        for key, item in value.items():
            if key == "username" and isinstance(item, str):
                yield item
            else:
                yield from usernames(item)
    elif isinstance(value, list):
        for item in value:
            yield from usernames(item)


def pick_sessions(names):
    """各占位符取的会话：第一个群聊、第一个不是系统账号的好友、第一个不是微信支付的公众号。"""
    picked = {}
    for name in names:
        if name.endswith("@chatroom"):
            kind = "{group}"
        elif name.startswith("gh_"):
            kind = "{biz}" if name != WECHAT_PAY else None
        elif "@" not in name and name not in SYSTEM_ACCOUNTS:
            kind = "{friend}"
        else:
            kind = None
        if kind:
            picked.setdefault(kind, name)
    return picked


def fill(arg, picked):
    """把参数里的占位符换成挑出的会话。"""
    for placeholder, name in picked.items():
        arg = arg.replace(placeholder, name)
    return arg


def run(binary, args, env):
    """运行一次，返回退出码、可以比较的回答和用时（秒）。"""
    start = time.monotonic()
    done = subprocess.run([binary, "--json", *args], env=env, capture_output=True)
    took = time.monotonic() - start
    try:
        answer = json.dumps(strip(json.loads(done.stdout)), sort_keys=True)
    except ValueError:
        answer = done.stdout
    return done.returncode, answer, took


def main():
    if len(sys.argv) != 5:
        sys.stderr.reconfigure(encoding="utf-8")
        sys.exit(__doc__)
    old, new, home, commands_file = sys.argv[1:]
    env = dict(os.environ, WEFLOW_HOME=home, WEFLOW_LANG="en")
    with open(commands_file, encoding="utf-8") as f:
        commands = [(n, shlex.split(line)) for n, line in enumerate(f, 1)
                    if line.strip() and not line.lstrip().startswith("#")]
    if any(p in arg for _, args in commands for arg in args for p in PLACEHOLDERS):
        listed = subprocess.run([old, "--json", "chat", "sessions"], env=env, capture_output=True)
        try:
            picked = pick_sessions(usernames(json.loads(listed.stdout)))
        except ValueError:
            picked = {}
        missing = [p for p in PLACEHOLDERS if p not in picked
                   and any(p in arg for _, args in commands for arg in args)]
        if missing:
            sys.exit(f"no session for {', '.join(missing)} in `chat sessions` of the old binary")
        commands = [(n, [fill(arg, picked) for arg in args]) for n, args in commands]
    same = differ = 0
    spent = [0.0, 0.0]
    for n, args in commands:
        a, b = run(old, args, env), run(new, args, env)
        spent[0] += a[2]
        spent[1] += b[2]
        if a[:2] == b[:2] and a[0] == 0:
            same += 1
        else:
            differ += 1
            print(f"  line {n} differs (exit {a[0]} / {b[0]})")
    print(f"{len(commands)} commands: {same} identical, {differ} differ; "
          f"time old {spent[0]:.1f}s, new {spent[1]:.1f}s")
    sys.exit(1 if differ else 0)


if __name__ == "__main__":
    main()
