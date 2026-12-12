import os
import subprocess
import textwrap

import pytest

from repovec import RepoIndex
from repovec.chunker import chunk_text
from repovec.index import _match


def sh(repo, *cmd):
    subprocess.run(cmd, cwd=repo, check=True, capture_output=True)


def write(repo, path, text):
    full = os.path.join(repo, path)
    os.makedirs(os.path.dirname(full), exist_ok=True)
    with open(full, "w", encoding="utf-8") as f:
        f.write(textwrap.dedent(text))


def commit(repo, msg):
    sh(repo, "git", "add", "-A")
    sh(repo, "git", "-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", msg)


@pytest.fixture
def repo(tmp_path):
    r = str(tmp_path / "r")
    os.makedirs(r)
    sh(r, "git", "init", "-q")
    write(r, "src/retry.rs", """
        /// Retry an operation with exponential backoff.
        pub fn retry_with_backoff<F: Fn() -> bool>(op: F, attempts: u32) -> bool {
            let mut delay = 100;
            for _ in 0..attempts {
                if op() { return true; }
                std::thread::sleep(std::time::Duration::from_millis(delay));
                delay *= 2;
            }
            false
        }
    """)
    write(r, "web/login.tsx", """
        export const LoginForm = () => {
          const submit = async (password: string) => {
            await fetch('/api/login', { method: 'POST', body: password })
          }
          return <form onSubmit={() => submit('x')}><input type="password" /></form>
        }
    """)
    write(r, "docs/guide.md", "# Guide\n\n## Install\n\nRun cargo build.\n\n## Usage\n\nCall the CLI.\n")
    write(r, "Cargo.lock", "# lockfile\n")
    write(r, "vendor/lib.c", "int vendored(void) { return 1; }\n")
    with open(os.path.join(r, "logo.png"), "wb") as f:
        f.write(b"\x89PNG\0\0binary")
    commit(r, "initial import of retry helper and login form")
    return r


def make(repo):
    return RepoIndex(repo, backend="hash")


def test_build_selects_and_searches(repo):
    idx = make(repo)
    res = idx.build(log=lambda m: None)
    assert res["files_selected"] == 3  # 跳过了 lockfile、png 和 vendor
    assert res["skipped"] == {"lockfile": 1, "binary/media": 1, "excluded": 1}
    hits = idx.search("retry backoff", k=3)
    assert hits[0].path == "src/retry.rs"
    assert "retry_with_backoff" in hits[0].symbols
    assert hits[0].start_line >= 1 and hits[0].end_line >= hits[0].start_line
    hits = idx.search("LoginForm password", k=3, mode="fts")
    assert hits[0].path == "web/login.tsx"
    assert idx.search("retry", langs=["typescript", "tsx"], k=3)[0].lang == "tsx"
    assert all(h.path.startswith("docs/") for h in idx.search("install", path="docs/*"))


def test_incremental_update_and_delete(repo):
    idx = make(repo)
    idx.build(log=lambda m: None)
    again = idx.build(log=lambda m: None)
    assert again["files_embedded"] == 0 and again["files_unchanged"] == 3

    write(repo, "src/retry.rs", "pub fn circuit_breaker_open() -> bool { true }\n")
    os.remove(os.path.join(repo, "docs/guide.md"))
    commit(repo, "replace retry with circuit breaker")
    res = idx.build(log=lambda m: None)
    assert res["files_embedded"] == 1 and res["files_removed"] == 1
    paths = {h.path for h in idx.search("guide install usage", k=20)}
    assert "docs/guide.md" not in paths
    assert idx.search("circuit breaker", k=1)[0].path == "src/retry.rs"
    # 没有留下孤立的向量和 FTS 行
    db = idx.store.db
    assert db.execute("SELECT COUNT(*) FROM vectors").fetchone() == db.execute("SELECT COUNT(*) FROM chunks").fetchone()
    assert db.execute("SELECT COUNT(*) FROM chunks_fts WHERE chunks_fts MATCH '\"Guide\"'").fetchone()[0] == 0


def test_worktree_mode_sees_uncommitted(repo):
    idx = make(repo)
    idx.build(log=lambda m: None)
    write(repo, "src/new_feature.py", "def compute_invoice_total(items):\n    return sum(items)\n")
    res = idx.build(worktree=True, log=lambda m: None)
    assert res["files_embedded"] == 1  # 只有新文件；其他文件与各自的 blob 键一致
    assert idx.search("invoice total", k=1)[0].path == "src/new_feature.py"


def test_worktree_crlf_checkout_is_unchanged(repo):
    # Windows 上开着 core.autocrlf=true 检出时，磁盘上是 CRLF，blob 里是 LF
    sh(repo, "git", "config", "core.autocrlf", "true")
    idx = make(repo)
    idx.build(log=lambda m: None)
    full = os.path.join(repo, "src/retry.rs")
    with open(full, "rb") as f:
        data = f.read()
    with open(full, "wb") as f:
        f.write(data.replace(b"\r\n", b"\n").replace(b"\n", b"\r\n"))
    res = idx.build(worktree=True, log=lambda m: None)
    assert res["files_embedded"] == 0 and res["files_unchanged"] == 3


def test_commits_indexed(repo):
    idx = make(repo)
    idx.build(commits=10, log=lambda m: None)
    hits = idx.search("initial import login form", kind="commit", k=1)
    assert hits and hits[0].kind == "commit" and "src/retry.rs" in hits[0].content


def test_settings_mismatch_requires_rebuild(repo):
    make(repo).build(log=lambda m: None)
    with pytest.raises(SystemExit, match="--rebuild"):
        RepoIndex(repo, backend="hash", model="hash-256").build(log=lambda m: None)
    with pytest.raises(SystemExit, match="--rebuild"):
        make(repo).build(max_chars=900, log=lambda m: None)
    res = RepoIndex(repo, backend="hash", model="hash-256").build(rebuild=True, log=lambda m: None)
    assert res["files_embedded"] == 3


def test_search_reuses_saved_embedder(repo):
    make(repo).build(log=lambda m: None)
    idx = RepoIndex(repo)  # 没给 backend 时不能退回默认的 st 模型
    assert idx.embedder().backend == "hash"


def test_numpy_fallback_matches_sqlite_vec(repo):
    idx = make(repo)
    idx.build(log=lambda m: None)
    q = idx.embedder().embed_query("retry backoff")
    a = idx.store.vector_search(q, 5)
    idx.store.has_vec = False
    b = idx.store.vector_search(q, 5)
    assert [i for i, _ in a] == [i for i, _ in b]
    assert all(abs(x - y) < 1e-5 for (_, x), (_, y) in zip(a, b))


def test_chunker_covers_file_and_respects_size():
    src = "\n".join(f"fn f{i}() -> u32 {{\n    let x = {i};\n    x * 2\n}}\n" for i in range(300))
    chunks = chunk_text("a.rs", src, "rust", max_chars=800, min_chars=200)
    assert all(len(c.text) <= 800 for c in chunks)
    assert all(a.end_line < b.start_line for a, b in zip(chunks, chunks[1:]))
    assert chunks[0].start_line == 1 and chunks[-1].end_line >= src.count("\n") - 1
    assert "f0" in chunks[0].symbols


def test_selection_settings_are_remembered(repo):
    idx = make(repo)
    assert idx.build(include=["src"], commits=5, log=lambda m: None)["files_selected"] == 1
    write(repo, "src/more.rs", "fn more() {}\n")
    write(repo, "web/other.ts", "export const other = 1\n")
    commit(repo, "more")
    res = idx.build(log=lambda m: None)  # 不带参数的 build 保持 include=src 和 commits=5
    assert res["files_selected"] == 2 and res["commits_embedded"] == 1
    assert idx.build(include=["*"], log=lambda m: None)["files_selected"] == 5
    assert idx.search("retry backoff", kind="commit", k=1)  # 能搜到提交
    assert all(h.kind == "code" for h in idx.search("retry backoff", k=20))  # 默认只搜代码


def test_concurrent_build_is_refused(repo):
    a, b = make(repo), make(repo)
    with a._lock():
        with pytest.raises(SystemExit, match="already updating"):
            b.build(log=lambda m: None)
    assert b.build(log=lambda m: None)["files_embedded"] == 3


def test_failed_build_releases_write_lock(repo):
    # 更新中途出错的进程（如常驻的 MCP 服务）不能一直持有 SQLite 的写锁
    a = make(repo)
    real_put = a.store.put_file

    def put_then_fail(*args, **kw):
        real_put(*args, **kw)
        raise RuntimeError("boom")

    a.store.put_file = put_then_fail
    with pytest.raises(RuntimeError, match="boom"):
        a.build(log=lambda m: None)
    assert not a.store.db.in_transaction
    b = make(repo)
    b.store.db.execute("PRAGMA busy_timeout=500")
    assert b.build(log=lambda m: None)["files_embedded"] == 3


def _mcp_call(app, **args):
    import asyncio
    res = asyncio.run(app.call_tool("search", args))
    # mcp 2.x 返回 CallToolResult；1.x 返回内容块的列表，或者 (blocks, structured)
    blocks = res.content if hasattr(res, "content") else res[0] if isinstance(res, tuple) else res
    return "".join(b.text for b in blocks)


def test_mcp_search_survives_failed_refresh(repo, monkeypatch):
    pytest.importorskip("mcp")
    import sqlite3
    from repovec.mcp_server import build_app

    make(repo).build(log=lambda m: None)
    app = build_app(repo, backend="hash", refresh_secs=0, idle_secs=0, name="demo")
    write(repo, "src/breaker.rs", "pub fn circuit_breaker_open() -> bool { true }\n")
    commit(repo, "add breaker")

    def locked(self, **kw):
        raise sqlite3.OperationalError("database is locked")

    monkeypatch.setattr(RepoIndex, "build", locked)
    out = _mcp_call(app, query="retry backoff", k=2)
    assert "index not refreshed" in out and "database is locked" in out and "src/retry.rs:" in out


def test_mcp_search_failure_tells_model_what_to_do(repo, monkeypatch):
    pytest.importorskip("mcp")
    import sqlite3
    from repovec.mcp_server import build_app

    make(repo).build(log=lambda m: None)
    app = build_app(repo, backend="hash", refresh_secs=0, idle_secs=0, name="demo")

    def broken(self, *a, **kw):
        raise sqlite3.OperationalError("database is locked")

    monkeypatch.setattr(RepoIndex, "search", broken)
    out = _mcp_call(app, query="retry backoff")
    assert out.startswith("search failed: OperationalError: database is locked")
    assert "Grep" in out and "repovec stats" in out and "repovec.db" in out


def test_mcp_search_refreshes_when_rev_moves(repo):
    pytest.importorskip("mcp")
    from repovec.mcp_server import build_app

    make(repo).build(log=lambda m: None)
    app = build_app(repo, backend="hash", refresh_secs=0, idle_secs=0, name="demo")

    def call(**args):
        return _mcp_call(app, **args)

    out = call(query="retry backoff", k=2)
    assert "src/retry.rs:" in out and "retry_with_backoff" in out and "index updated" not in out
    write(repo, "src/breaker.rs", "pub fn circuit_breaker_open() -> bool { true }\n")
    commit(repo, "add breaker")
    out = call(query="circuit breaker", k=1)
    assert "index updated" in out and "src/breaker.rs:" in out
    assert "kind must be" in call(query="x", kind="nope")


def test_glob_matching():
    assert _match("a/vendor/x.c", "vendor")
    assert _match("x/y.svg", "*.svg")
    assert _match("docs/a/b.md", "docs/*")
    assert _match("crates/foo/src/lib.rs", "crates/foo")
    assert not _match("crates/foobar/lib.rs", "crates/foo")
    assert _match("web/dist/a.js", "dist/")
    assert not _match("dist.py", "dist/")
