"""git 命令行的薄封装：列出某个 rev 或工作区里的文件，
读取 blob 的内容，读取最近的提交。"""
from __future__ import annotations

import hashlib
import os
import subprocess
from dataclasses import dataclass
from typing import Iterator


class GitError(RuntimeError):
    pass


@dataclass
class GitFile:
    path: str
    blob: str  # 判断有没有改动用的键：git blob 的 sha（rev 模式）或内容的 sha1（worktree 模式）
    size: int


@dataclass
class Commit:
    sha: str
    author: str
    date: str
    message: str
    files: list[str]


def git(repo: str, *args: str, input: bytes | None = None) -> bytes:
    cmd = ["git", "-c", "core.quotePath=false", "-C", repo, *args]
    r = subprocess.run(cmd, input=input, capture_output=True)
    if r.returncode != 0:
        raise GitError(f"{' '.join(args[:2])}: {r.stderr.decode(errors='replace').strip()}")
    return r.stdout


def repo_root(path: str) -> str:
    return git(path, "rev-parse", "--show-toplevel").decode().strip()


def git_dir(path: str) -> str:
    return git(path, "rev-parse", "--absolute-git-dir").decode().strip()


def resolve_rev(repo: str, rev: str) -> str:
    return git(repo, "rev-parse", "--verify", f"{rev}^{{commit}}").decode().strip()


def list_rev(repo: str, rev: str) -> list[GitFile]:
    """`rev` 的树里的所有普通文件（跳过符号链接和子模块）。"""
    out = git(repo, "ls-tree", "-r", "-z", "--long", rev)
    files = []
    for rec in out.split(b"\0"):
        if not rec:
            continue
        meta, path = rec.split(b"\t", 1)
        mode, typ, sha, size = meta.split()
        if typ != b"blob" or mode == b"120000":
            continue
        files.append(GitFile(path.decode("utf-8", "replace"), sha.decode(), int(size)))
    return files


def list_worktree(repo: str) -> list[GitFile]:
    """已跟踪的文件，加上未跟踪也未被忽略的文件，取它们现在在磁盘上的样子。"""
    out = git(repo, "ls-files", "-z", "--cached", "--others", "--exclude-standard")
    files, seen = [], set()
    for raw in out.split(b"\0"):
        if not raw or raw in seen:
            continue
        seen.add(raw)
        path = raw.decode("utf-8", "replace")
        full = os.path.join(repo, path)
        if os.path.islink(full) or not os.path.isfile(full):
            continue  # 已从磁盘上删除、子模块的目录或符号链接
        files.append(GitFile(path, "", os.path.getsize(full)))
    return files


def worktree_blob_key(data: bytes) -> str:
    """按原始内容算出的 sha1 blob id（不经过 clean 过滤器）；hash-object 失败时的后备。"""
    return hashlib.sha1(b"blob %d\0" % len(data) + data).hexdigest()


def hash_worktree(repo: str, files: list[GitFile]) -> None:
    """给磁盘上的每个文件填上 `blob`：git 存储这个文件时会用的 id。
    `git hash-object --stdin-paths` 会应用 clean 过滤器（core.autocrlf、.gitattributes 的 eol），
    所以 Windows 上以 CRLF 检出、内容没改的文件得到的 id 与已提交的 LF blob 相同，
    不会重新计算 embedding。"""
    if not files:
        return
    paths = b"".join(f.path.encode("utf-8") + b"\n" for f in files)
    out = git(repo, "hash-object", "--stdin-paths", input=paths).decode().split()
    if len(out) != len(files):
        raise GitError(f"hash-object returned {len(out)} ids for {len(files)} paths")
    for f, sha in zip(files, out):
        f.blob = sha


class BlobReader:
    """通过一个常驻的 `git cat-file --batch` 进程依次读出 blob 的内容。"""

    def __init__(self, repo: str):
        self.p = subprocess.Popen(
            ["git", "-C", repo, "cat-file", "--batch"],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
        )

    def read(self, sha: str) -> bytes:
        assert self.p.stdin and self.p.stdout
        self.p.stdin.write(sha.encode() + b"\n")
        self.p.stdin.flush()
        header = self.p.stdout.readline().split()
        if len(header) < 3 or header[1] == b"missing":
            raise GitError(f"blob {sha} missing")
        size = int(header[2])
        data = self.p.stdout.read(size)
        self.p.stdout.read(1)  # 末尾的换行符
        return data

    def close(self) -> None:
        if self.p.stdin:
            self.p.stdin.close()
        self.p.wait()

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        self.close()


def recent_commits(repo: str, rev: str, n: int) -> Iterator[Commit]:
    fmt = "%x1e%H%x1f%an%x1f%aI%x1f%B%x1d"
    out = git(repo, "log", f"-n{n}", f"--format={fmt}", "--name-only", rev).decode("utf-8", "replace")
    for rec in out.split("\x1e"):
        if not rec.strip():
            continue
        head, _, tail = rec.partition("\x1d")
        sha, author, date, message = (head.split("\x1f") + ["", "", "", ""])[:4]
        files = [f for f in tail.splitlines() if f.strip()]
        yield Commit(sha.strip(), author, date, message.strip(), files)
