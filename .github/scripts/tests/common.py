"""`.github/scripts` 下各个脚本的测试共用的辅助代码。

- `load`：按文件名导入一个脚本。有的文件名里有 `-`，不能直接 `import`；`bench.py` 只在基准 runner（Windows）上运行，
  导入时就要取 kernel32、ntdll 并导入 psutil，在别的平台上用替身代替这几样，测试只调用不碰系统的函数。
- `Repo`：测试自己的 git 仓库，作者和时间固定，不读本机的 git 配置。
- `FakeBin`：放假命令的目录，排在 PATH 的最前面，让脚本调用的 `gh`、`oras`、`sleep` 换成测试写的程序。
- `run_script`：用 bash 运行一个 shell 脚本。

在 `.github/scripts/tests` 里运行 `python -m unittest`，或者在仓库根目录运行
`python -m unittest discover -s .github/scripts/tests`。
"""
import contextlib
import ctypes
import datetime
import importlib.util
import json
import os
import shutil
import subprocess
import sys
import tempfile
import types
import unittest
from pathlib import Path
from unittest import mock

TESTS = Path(__file__).resolve().parent
SCRIPTS = TESTS.parent
ROOT = SCRIPTS.parent.parent
POSIX = os.name == "posix"
# 测试仓库里第一个提交的时间，之后每个提交晚一分钟
EPOCH = datetime.datetime(2026, 1, 1, tzinfo=datetime.timezone.utc)


def load(file):
    """导入 `.github/scripts/<file>`，以去掉 `.py`、`-` 换成 `_` 的名字登记在 `sys.modules` 里：
    之后脚本之间的 `import bench`、`from bench_queue import ...` 拿到的是同一个模块。"""
    name = file.removesuffix(".py").replace("-", "_")
    if name in sys.modules:
        return sys.modules[name]
    if name == "bench_commits":
        load("bench.py")
        load("bench_queue.py")
    spec = importlib.util.spec_from_file_location(name, SCRIPTS / file)
    module = importlib.util.module_from_spec(spec)
    with contextlib.ExitStack() as stack:
        if name == "bench":
            _stand_ins_for_windows(stack)
        spec.loader.exec_module(module)
    sys.modules[name] = module
    return module


def _stand_ins_for_windows(stack):
    """`bench.py` 导入时要用、这个平台上又没有的东西的替身。`ctypes.WinDLL` 只在导入期间替换；
    没装 psutil 时放进一个只有测试用得到的名字的模块，测试再用 `mock.patch` 给出它们的值。"""
    if not hasattr(ctypes, "WinDLL"):
        stack.enter_context(mock.patch.object(ctypes, "WinDLL", mock.MagicMock(), create=True))
    try:
        importlib.import_module("ctypes.wintypes")
    except (ImportError, ValueError):
        # 有的 Python 版本在 Windows 以外导入 `ctypes.wintypes` 时报 ValueError
        wintypes = types.ModuleType("ctypes.wintypes")
        wintypes.HANDLE, wintypes.DWORD, wintypes.LPCWSTR = ctypes.c_void_p, ctypes.c_uint32, ctypes.c_wchar_p
        sys.modules["ctypes.wintypes"] = wintypes
        ctypes.wintypes = wintypes
    try:
        importlib.import_module("psutil")
    except ImportError:
        psutil = types.ModuleType("psutil")
        psutil.Error = OSError
        psutil.virtual_memory = lambda: types.SimpleNamespace(total=0)
        sys.modules["psutil"] = psutil


class TempDir(unittest.TestCase):
    """每个测试一个临时文件夹（`self.tmp`），测试结束后删除。"""

    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.tmp = Path(scratch.name).resolve()


def class_tmp(cls):
    """给 `setUpClass` 用的临时文件夹，这个类的测试都结束后删除。"""
    scratch = tempfile.TemporaryDirectory()
    cls.addClassCleanup(scratch.cleanup)
    return Path(scratch.name).resolve()


def module_tmp():
    """几个测试类共用的临时文件夹，所在模块的测试都结束后删除。"""
    scratch = tempfile.TemporaryDirectory()
    unittest.addModuleCleanup(scratch.cleanup)
    return Path(scratch.name).resolve()


def git_env(home):
    """运行 git 的环境变量：不读系统和用户的配置（签名、换行符、默认分支），作者和提交者固定。"""
    home.mkdir(parents=True, exist_ok=True)
    empty = home / "gitconfig"
    empty.touch()
    return {"GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": str(empty), "GIT_TERMINAL_PROMPT": "0",
            "GIT_AUTHOR_NAME": "test", "GIT_AUTHOR_EMAIL": "test@example.invalid",
            "GIT_COMMITTER_NAME": "test", "GIT_COMMITTER_EMAIL": "test@example.invalid"}


class Repo:
    """测试用的 git 仓库，默认分支是 `main`。提交都是空的（与第一个提交同一个空的 tree），用 `commit-tree`
    直接写出，不切换分支：测试只关心提交之间的关系和提交信息，Windows 上每次运行 git 又要约 0.1 秒。"""

    def __init__(self, root, bare=False):
        self.root = Path(root)
        self.root.mkdir(parents=True, exist_ok=True)
        self.env = git_env(self.root.parent / "git-home")
        self.ticks = 0
        self.git("init", "-q", *(["--bare"] if bare else ["-b", "main"]))
        self.tree = self.git("mktree", stdin="")

    def git(self, *args, cwd=None, stdin=None, check=True):
        """在仓库里运行 git，返回去掉首尾空白的标准输出；失败时测试失败，`check` 为假时返回 None。"""
        done = subprocess.run(["git", *args], cwd=cwd or self.root, env={**os.environ, **self.env}, input=stdin,
                              capture_output=True, text=True, check=False)
        if done.returncode:
            if not check:
                return None
            raise AssertionError(f"git {' '.join(args)}: {done.stderr}")
        return done.stdout.strip()

    def _dated(self):
        self.ticks += 1
        stamp = (EPOCH + datetime.timedelta(minutes=self.ticks)).isoformat()
        self.env.update(GIT_AUTHOR_DATE=stamp, GIT_COMMITTER_DATE=stamp)

    def _write(self, message, parents, onto):
        self._dated()
        sha = self.git("commit-tree", self.tree, *(a for p in parents for a in ("-p", p)), "-m", message)
        if onto:
            self.git("update-ref", onto, sha)
        return sha

    def commit(self, message, onto="HEAD"):
        """在 `onto`（分支的完整 ref 或 HEAD）上提交，返回提交的完整 SHA。"""
        tip = self.git("rev-parse", "-q", "--verify", onto, check=False)
        return self._write(message, [tip] if tip else [], onto)

    def merge(self, number, onto="HEAD", branch=None, side=None):
        """像 GitHub 那样把 PR #number 合并进 `onto`：在它上面以 `side` 为信息提交一次，再以
        `Merge pull request #N from owner/<branch>` 把这个提交合并回来，返回合并提交。`branch` 只用于提交信息，
        仓库里不建这个分支。"""
        tip = self.git("rev-parse", "--verify", onto)
        work = self._write(side or f"PR #{number} 的改动", [tip], None)
        branch = branch or f"pr-{number}"
        return self._write(f"Merge pull request #{number} from owner/{branch}", [tip, work], onto)

    def tag(self, name, ref="HEAD", annotated=True):
        self._dated()
        self.git("tag", *(["-a", "-m", f"WeFlow {name}"] if annotated else []), name, ref)

    def sha(self, ref):
        return self.git("rev-parse", f"{ref}^{{commit}}")

    @contextlib.contextmanager
    def inside(self):
        """在仓库里、带着它的 git 环境变量运行：给在进程里调用 git 的函数用。"""
        with mock.patch.dict(os.environ, self.env), contextlib.chdir(self.root):
            yield self


class FakeBin:
    """排在 PATH 最前面的目录，放测试写的假命令；只用于 Linux 和 macOS（命令是带 `#!` 的脚本）。"""

    def __init__(self, root):
        self.root = Path(root)
        self.root.mkdir(parents=True, exist_ok=True)

    def add(self, name, text):
        path = self.root / name
        path.write_text(text, encoding="utf-8")
        path.chmod(0o755)
        return path

    def sleep(self):
        """不等待、只把参数记进 `<目录>/sleep.log` 的 `sleep`。"""
        log = self.root / "sleep.log"
        self.add("sleep", f'#!/bin/sh\necho "$*" >> "{log}"\n')
        return log

    def path(self):
        """把这个目录放在最前面的 PATH。"""
        return os.pathsep.join([str(self.root), os.environ.get("PATH", "")])


def run_script(script, *args, env=None, cwd=None):
    """用 bash 运行 `.github/scripts/<script>`，返回 `CompletedProcess`（文字），不检查退出码。"""
    return subprocess.run([shutil.which("bash") or "bash", str(SCRIPTS / script), *map(str, args)],
                          env=env, cwd=cwd, capture_output=True, text=True, encoding="utf-8", check=False)


def write_json(path, value):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(value, ensure_ascii=False, indent=1), encoding="utf-8")
    return path


def read_json(path):
    return json.loads(Path(path).read_text(encoding="utf-8"))


def outputs(path):
    """GitHub Actions 的输出文件（`键=值` 每行一个）里的值。"""
    text = Path(path).read_text(encoding="utf-8") if Path(path).exists() else ""
    return dict(line.split("=", 1) for line in text.splitlines() if line)
