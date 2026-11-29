"""把 WeFlow 的配置复制到一个隔离的 WEFLOW_HOME：清空每个档案的缓存路径，关掉会访问账号文件以外资源的设置。

用法：isolated_home.py [--weflow <weflow 二进制>] <新的目录> [<配置文件>]

不给 <配置文件> 时，读取 weflow 自己读的那份配置（weflow-core 的 `config.rs`）：weflow 的目录里的 `config_path`
文件写了路径时，读它指向的文件，否则读 `config.json`。WEFLOW_HOME 不为空时，weflow 的目录就是它，否则是平台配置目录
（Windows 上为 %APPDATA%，macOS 上为 ~/Library/Application Support，其他平台为 $XDG_CONFIG_HOME 或 ~/.config）
下的 `weflow`。给了 --weflow 时先问这个二进制（`weflow --json config path`），它答不出来时才用上面的规则。
配置可以是 JSON 或 TOML，与 weflow 相同。

之后带 WEFLOW_HOME=<新的目录> 运行的命令读的是同样的账号，真实的配置和缓存不受影响：缓存放在复制出的配置旁边。
副本在 Linux 和 macOS 上只有所有者能读（其中有密钥），并关掉了会访问账号文件以外资源的设置：
`serve.image_auto_download`（挂钩正在运行的微信）、`serve.insight` 和每个档案的 `ai_insight_enabled`（调用模型接口）。
需要其中某项的检查自己在副本里打开它。
"""
import argparse
import json
import os
import subprocess
import sys
from pathlib import Path

POSIX = os.name == "posix"


def platform_folder():
    """平台配置目录下的 `weflow`：没有设置 WEFLOW_HOME 时，weflow 把文件放在这里。"""
    if sys.platform == "win32":
        base = Path(os.environ["APPDATA"])
    elif sys.platform == "darwin":
        base = Path.home() / "Library" / "Application Support"
    else:
        base = Path(os.environ.get("XDG_CONFIG_HOME") or Path.home() / ".config")
    return base / "weflow"


def read_pointer(pointer):
    """`config_path` 文件里去掉首尾空白后的路径；没有这个文件或文件为空时为 None。"""
    try:
        text = pointer.read_text(encoding="utf-8").strip()
    except (OSError, ValueError):
        return None
    return Path(text) if text else None


def ask_weflow(binary):
    """`weflow --json config path` 给出的配置文件；这个二进制答不出来时为 None。"""
    if os.path.dirname(binary):
        # Windows 上带 `/` 的相对路径在哪里都找不到，因此转成绝对路径；只有名字时交给 PATH 的搜索
        binary = os.path.abspath(binary)
    try:
        done = subprocess.run([binary, "--json", "config", "path"], capture_output=True, timeout=60)
        answer = json.loads(done.stdout)
    except (OSError, subprocess.SubprocessError, ValueError):
        return None
    path = answer.get("data") if isinstance(answer, dict) else None
    return Path(path) if done.returncode == 0 and isinstance(path, str) and path else None


def default_config(weflow=None):
    """weflow 读的配置文件，以及说明怎样找到它的几个词（其中不含路径）。"""
    if weflow:
        asked = ask_weflow(weflow)
        if asked:
            return asked, "named by weflow"
        print("weflow did not name its config; using the rules of this script", file=sys.stderr)
    custom = os.environ.get("WEFLOW_HOME", "")
    if custom.strip():
        folder, where = Path(custom), "WEFLOW_HOME"
    else:
        folder, where = platform_folder(), "the platform's config folder"
    chosen = read_pointer(folder / "config_path")
    if chosen:
        return chosen, f"named by config_path in {where}"
    return folder / "config.json", f"config.json in {where}"


def read_config(path):
    """读取 `path` 里的配置：以 `{` 开头时按 JSON，否则按 TOML，与 weflow 的读法相同。"""
    text = path.read_text(encoding="utf-8-sig")
    if text.lstrip().startswith("{"):
        return json.loads(text)
    try:
        import tomllib
    except ImportError:
        sys.exit("a TOML config needs Python 3.11 or newer")
    return tomllib.loads(text)


def clear_caches(node):
    """把每个 `cache_path`（或 `cachePath`）设为 null，让每个档案的缓存放在新配置的旁边。"""
    if isinstance(node, dict):
        for key in list(node):
            if key in ("cache_path", "cachePath"):
                node[key] = None
            else:
                clear_caches(node[key])
    elif isinstance(node, list):
        for value in node:
            clear_caches(value)


def switch_off(config):
    """把会让 `weflow serve` 挂钩微信或调用模型接口的设置设为 false，返回设置了的键，用于输出的报告。

    档案的 `extra` 里还留着桌面版的键名 `aiInsightEnabled` 时，也把它设为 false。
    """
    serve = config.get("serve")
    if serve is None:
        serve = config["serve"] = {}
    if not isinstance(serve, dict):
        sys.exit("`serve` in the config is not a table")
    serve["image_auto_download"] = False
    serve["insight"] = False
    keys = ["serve.image_auto_download", "serve.insight"]
    named = config.get("profiles")
    profiles = [p for p in named.values() if isinstance(p, dict)] if isinstance(named, dict) else []
    for profile in profiles:
        profile["ai_insight_enabled"] = False
        if isinstance(profile.get("extra"), dict) and "aiInsightEnabled" in profile["extra"]:
            profile["extra"]["aiInsightEnabled"] = False
    if profiles:
        keys.append(f"ai_insight_enabled (in {len(profiles)} profiles)")
    return keys


def make_private_dir(path):
    """创建 `path` 和缺少的上级目录，在 Linux 和 macOS 上与 weflow 建的目录一样只有所有者能访问；`path`
    已经存在时收紧它的权限。在 Windows 上，目录沿用所在位置的访问权限。"""
    for folder in reversed([p for p in (path, *path.parents) if not p.exists()]):
        folder.mkdir(mode=0o700, exist_ok=True)
    if POSIX:
        path.chmod(0o700)


def write_private(target, config):
    """把 `config` 写到 `target`，在 Linux 和 macOS 上只有所有者能读写：文件已经存在时，先收紧权限再写入密钥。"""
    fd = os.open(target, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, "w", encoding="utf-8") as f:
        if POSIX:
            os.fchmod(f.fileno(), 0o600)
        json.dump(config, f, ensure_ascii=False, indent=2)


def main():
    sys.stdout.reconfigure(encoding="utf-8")
    parser = argparse.ArgumentParser(usage="%(prog)s [--weflow BINARY] home [config]", description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--weflow", metavar="BINARY", help="ask this weflow which config it reads")
    parser.add_argument("home", help="the new WEFLOW_HOME")
    parser.add_argument("config", nargs="?", help="the config file to copy, instead of the one weflow reads")
    args = parser.parse_args()
    if args.config and args.weflow:
        parser.error("--weflow finds the config; it is no use with a config file")
    home = Path(args.home)
    source, how = (Path(args.config), "given on the command line") if args.config else default_config(args.weflow)
    if not source.is_file():
        sys.exit(f"there is no config file {source.name} ({how})")
    if home.resolve() == source.parent.resolve():
        sys.exit("the new home must be another folder than the config's own")
    if read_pointer(home / "config_path"):
        sys.exit("the new home holds a config_path pointer, which sends weflow to another config")
    try:
        config = read_config(source)
    except ValueError as err:
        sys.exit(f"{source.name} is not a config file: {err}")
    if not isinstance(config, dict):
        sys.exit(f"{source.name} is not a config file: its top level is not a table")
    clear_caches(config)
    switched = switch_off(config)
    make_private_dir(home)
    write_private(home / "config.json", config)
    print(f"isolated home ready, copied {source.name} ({how})")
    print("set to false: " + ", ".join(switched))


if __name__ == "__main__":
    main()
