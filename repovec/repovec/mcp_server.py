"""MCP 服务（stdio）：在两次查询之间让 embedding 模型一直加载着，提供对一个仓库的索引的搜索，
所以一次查询约 0.2 秒，不用每次都加载模型。

每个客户端会话各自启动一个 stdio 服务，所以模型在第一次搜索时才加载（`warm=True` 时在启动时加载），
连续 `idle_secs` 秒没有搜索就再卸载；空闲的会话不占显存。

搜索之前检查 `rev` 是否指向了新的提交（至多每 `refresh_secs` 秒检查一次），
指向了新的提交就在进程内增量更新索引，不需要 git 钩子。
"""
from __future__ import annotations

import sys
import threading
import time

from . import gitio
from .index import RepoIndex

INSTRUCTIONS = """\
Semantic + keyword search over the code of {name}, indexed at {rev}.
Use it for concept questions where you do not know the identifier yet
("where are messages de-duplicated", "how is the database key validated",
"which page shows the job list"). For an exact identifier, error string or
regex, Grep is faster and exhaustive. Results are chunks with path and line
range as of {rev}; open the file before editing, a branch may differ.
If a search fails or says "index not refreshed", carry on with Grep and Glob."""

# 搜索失败时返回给模型的文字：只在失败时出现，所以写全该怎么做
SEARCH_FAILED = """\
search failed: {err}

The {name} code index could not be searched. Do not retry this tool in a loop:
continue the task with Grep and Glob. Tell the user once that the
{name} code search MCP failed, with the error above. Likely causes:
- "database is locked": a repovec MCP server left behind by a session that
  has ended still holds the index's write lock; that process needs to be
  stopped (the user decides).
- the index is stale or broken: `repovec stats` shows last_rev, compare it
  with `git rev-parse {rev}`; `repovec index . --rev {rev}` updates it.
Index file: {db}"""


def _log(msg: str) -> None:
    print(msg, file=sys.stderr, flush=True)


def _format(hits, max_lines: int) -> str:
    out = []
    for n, h in enumerate(hits, 1):
        where = h.path if h.kind == "commit" else f"{h.path}:{h.start_line}-{h.end_line}"
        scope = " > ".join(x for x in (h.context, h.symbols) if x)
        head = f"## {n}. {where}"
        if scope:
            head += f"  [{scope[:160]}]"
        lines = h.content.split("\n")
        body = "\n".join(lines[:max_lines])
        if len(lines) > max_lines:
            body += f"\n... (+{len(lines) - max_lines} lines)"
        lang = h.lang if h.lang and h.kind == "code" else ""
        out.append(f"{head}\n```{lang}\n{body}\n```")
    return "\n\n".join(out) if out else "no results"


def _unload(idx: RepoIndex) -> bool:
    emb = idx._embedder
    if emb is None or getattr(emb, "_st", None) is None:
        return False
    emb._st = None
    import gc
    gc.collect()
    try:
        import torch
        if torch.cuda.is_available():
            torch.cuda.empty_cache()
    except Exception:
        pass
    return True


def build_app(repo: str = ".", db: str | None = None, rev: str = "HEAD", refresh_secs: int = 60,
              name: str | None = None, idle_secs: int = 900, warm: bool = False, **embed_opts):
    try:  # mcp 2.x 把 FastMCP 改名为 MCPServer；这里用到的部分两者相同
        from mcp.server.mcpserver import MCPServer as Server
    except ImportError:
        from mcp.server.fastmcp import FastMCP as Server

    idx = RepoIndex(repo, db=db, **embed_opts)
    label = name or idx.root.replace("\\", "/").rstrip("/").split("/")[-1]
    lock = threading.Lock()  # 只有一个模型、一个 sqlite 连接：所有操作都串行执行
    state = {"checked": 0.0, "used": time.time()}

    def warm_up():
        with lock:
            try:
                idx.embedder().embed_query("warm up")
                _log(f"[repovec] model ready: {idx.embedder().model}")
            except BaseException as e:  # 也包括缺少后端时的 SystemExit
                _log(f"[repovec] warm-up failed: {e}")

    def reaper():
        while True:
            time.sleep(min(60, max(idle_secs, 1)))
            with lock:
                if time.time() - state["used"] >= idle_secs and _unload(idx):
                    _log(f"[repovec] model unloaded after {idle_secs}s idle")

    def refresh() -> str:
        now = time.time()
        if now - state["checked"] < refresh_secs:
            return ""
        state["checked"] = now
        try:
            head = gitio.resolve_rev(idx.root, rev)
        except gitio.GitError as e:
            return f"(index not refreshed: {e})\n\n"
        if head == idx.store.get("last_rev"):
            return ""
        try:
            res = idx.build(rev=rev, log=_log)
        except (SystemExit, Exception) as e:
            # 别的进程在更新（SystemExit）、库被锁住或更新中途出错：都用已有的索引回答，
            # 下一次检查时再试
            _log(f"[repovec] refresh failed: {type(e).__name__}: {e}")
            return (f"(index not refreshed, results are from the last indexed commit: "
                    f"{type(e).__name__}: {e})\n\n")
        return (f"(index updated to {rev} {head[:12]}: {res['files_embedded']} files re-embedded, "
                f"{res['files_removed']} removed)\n\n")

    app = Server(f"repovec-{label}", instructions=INSTRUCTIONS.format(name=label, rev=rev))

    @app.tool(description=(
        f"Search the {label} codebase by meaning (vector) and keywords (BM25), fused. "
        "Best for natural-language questions about where or how something is done; "
        "English queries rank code best, Chinese works too. Returns code chunks with "
        f"path:start-end as of {rev}. Use Grep instead for exact identifiers or regexes."))
    def search(query: str, k: int = 8, path: str | None = None, lang: list[str] | None = None,
               kind: str = "code", mode: str = "hybrid", max_lines: int = 40) -> str:
        """
        Args:
            query: 要找的东西，用文字描述（如 "retry with backoff when the model API is rate limited"）。
            k: 返回多少个块（1-30）。
            path: 对仓库内相对路径做 SQLite GLOB 匹配，如 "crates/weflow-core/*" 或 "web/src/*"。
            lang: 只搜这些语言，如 ["rust"] 或 ["typescript", "tsx"]。
            kind: "code"（默认）、"commit"（提交信息和改动的文件）或 "all"。
            mode: "hybrid"（默认）、"vector"（只按语义）或 "fts"（只按关键词）。
            max_lines: 每个块显示多少行。
        """
        k = max(1, min(int(k), 30))
        if kind not in ("code", "commit", "all"):
            return "kind must be code, commit or all"
        if mode not in ("hybrid", "vector", "fts"):
            return "mode must be hybrid, vector or fts"
        with lock:
            note = ""
            try:
                note = refresh()
                hits = idx.search(query, k=k, mode=mode, kind=None if kind == "all" else kind,
                                  langs=lang or None, path=path or None)
            except (SystemExit, Exception) as e:
                # 不让异常传给 MCP 框架：那样模型只看到 "Error executing tool search"
                _log(f"[repovec] search failed: {type(e).__name__}: {e}")
                return note + SEARCH_FAILED.format(err=f"{type(e).__name__}: {e}", name=label,
                                                   rev=rev, db=idx.db_path)
            state["used"] = time.time()
        return note + _format(hits, max(1, int(max_lines)))

    if warm:
        threading.Thread(target=warm_up, daemon=True).start()
    if idle_secs > 0:
        threading.Thread(target=reaper, daemon=True).start()
    return app


def serve(repo: str = ".", **kw) -> None:
    build_app(repo, **kw).run()
