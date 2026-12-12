"""高层 API：建立、更新和搜索一个仓库的向量索引。

    from repovec import RepoIndex
    idx = RepoIndex("path/to/repo")            # 索引存放在 .git/repovec.db
    idx.build()                                # 增量更新，只为有改动的 blob 重新计算 embedding
    for hit in idx.search("where are retries handled", k=5):
        print(hit.path, hit.start_line, hit.score)
"""
from __future__ import annotations

import fnmatch
import os
import sys
import time
from contextlib import contextmanager
from typing import Callable, Iterable

from . import gitio
from .chunker import CHUNKER_VERSION, chunk_text, detect_lang
from .embed import Embedder, make_embedder
from .store import Hit, Store

BINARY_EXT = set("""
png jpg jpeg gif webp bmp ico icns tif tiff psd ai sketch fig svg eps heic avif
mp3 mp4 m4a m4v mov avi mkv webm flv wav flac ogg opus aac hevc h264 h265 yuv raw pcm silk amr
ttf otf woff woff2 eot pdf doc docx xls xlsx ppt pptx key numbers pages
zip gz tgz bz2 xz zst 7z rar tar jar war ear apk ipa dmg iso whl egg
o a so dylib dll exe bin obj lib pdb class pyc pyo wasm node
db sqlite sqlite3 mdb parquet arrow feather npy npz pkl pt pth onnx safetensors ckpt h5
""".split())
LOCK_FILES = {"Cargo.lock", "package-lock.json", "pnpm-lock.yaml", "yarn.lock", "poetry.lock", "uv.lock",
              "Gemfile.lock", "composer.lock", "go.sum", "bun.lockb", "Podfile.lock", "Pipfile.lock",
              "flake.lock", "mix.lock", "pubspec.lock", "packages.lock.json", "bun.lock"}
LEGAL_PREFIXES = ("LICENSE", "LICENCE", "COPYING", "NOTICE", "COPYRIGHT")
DATA_EXT = {"json", "yaml", "yml", "csv", "tsv", "xml", "geojson", "jsonl", "ndjson"}
DEFAULT_EXCLUDES = ["node_modules", "vendor", "third_party", "3rdparty", "dist", "build", "target",
                    ".next", ".nuxt", "__pycache__", ".venv", "venv", "*.min.js", "*.min.css", "*.map",
                    "*.snap"]
# 融合排序时关键词排名的权重（向量排名的权重是 1.0）；
# 这个值是在一个真实仓库上用自然语言提问调出来的
FTS_WEIGHT = 1.0
SETTINGS_DEFAULTS = dict(include=[], exclude=[], default_excludes=True, max_chars=2000, min_chars=300,
                         max_file_kb=512, data_max_kb=64, commits=0)


def _match(path: str, pat: str) -> bool:
    pat = pat.strip()
    if not pat:
        return False
    if pat.endswith("/"):
        pat = pat.rstrip("/")
        if "/" not in pat:
            return any(fnmatch.fnmatchcase(p, pat) for p in path.split("/")[:-1])
        return path.startswith(pat.lstrip("/") + "/") or fnmatch.fnmatchcase(path, pat.lstrip("/") + "/*")
    if "/" not in pat:  # 匹配路径中某一段或文件名的模式，在哪一层都能匹配
        return any(fnmatch.fnmatchcase(p, pat) for p in path.split("/"))
    pat = pat.lstrip("/")
    if fnmatch.fnmatchcase(path, pat):
        return True
    # 不含通配符的目录（如 "crates/foo"）匹配它下面的所有文件
    return not any(c in pat for c in "*?[") and path.startswith(pat + "/")


def _read_ignore_file(root: str) -> list[str]:
    p = os.path.join(root, ".repovecignore")
    if not os.path.exists(p):
        return []
    with open(p, encoding="utf-8") as f:
        return [l.strip() for l in f if l.strip() and not l.startswith("#")]


def _log(msg: str) -> None:
    print(msg, file=sys.stderr, flush=True)


class RepoIndex:
    def __init__(self, repo: str = ".", db: str | None = None, embedder: Embedder | None = None,
                 **embed_opts):
        self.root = gitio.repo_root(os.path.expanduser(repo))
        self.db_path = db or os.path.join(gitio.git_dir(self.root), "repovec.db")
        self.store = Store(self.db_path)
        self._embedder = embedder
        self._embed_opts = embed_opts

    # ---------------------------------------------------------------- embedder 的处理
    def embedder(self) -> Embedder:
        if self._embedder is None:
            saved = self.store.get("embedder")
            opts = {k: v for k, v in self._embed_opts.items() if v is not None}
            # 没有另外指定时，沿用建立索引时的设置
            if saved and opts.get("backend") in (None, saved.get("backend")):
                opts.setdefault("backend", saved.get("backend"))
                if saved.get("base_url"):
                    opts.setdefault("base_url", saved["base_url"])
                if opts.get("model") in (None, saved.get("model")):
                    for key in ("model", "query_prefix", "doc_prefix"):
                        if key in saved:
                            opts.setdefault(key, saved[key])
            backend = opts.pop("backend", None) or "st"
            model = opts.pop("model", None)
            self._embedder = make_embedder(backend, model, **opts)
        return self._embedder

    def _check_compat(self, emb: Embedder, chunk_sig: str, rebuild: bool) -> None:
        saved, saved_sig = self.store.get("embedder"), self.store.get("chunker")
        if rebuild:
            self.store.clear()
            return
        if not saved:
            return
        cur = emb.config()
        diff = [k for k in ("backend", "model", "query_prefix", "doc_prefix") if saved.get(k) != cur.get(k)]
        if diff or (saved_sig and saved_sig != chunk_sig):
            what = ", ".join(f"{k}: {saved.get(k)!r} -> {cur.get(k)!r}" for k in diff) or \
                f"chunker: {saved_sig} -> {chunk_sig}"
            raise SystemExit(f"index was built with different settings ({what}).\n"
                             f"re-run with --rebuild to rebuild it from scratch.")

    # ---------------------------------------------------------------- 选择文件
    def _select(self, files, include, exclude, max_kb, data_max_kb):
        kept, skipped = [], {}

        def skip(reason):
            skipped[reason] = skipped.get(reason, 0) + 1

        for f in files:
            base = os.path.basename(f.path)
            ext = os.path.splitext(base)[1].lower().lstrip(".")
            if include and not any(_match(f.path, p) for p in include):
                skip("not included"); continue
            if any(_match(f.path, p) for p in exclude):
                skip("excluded"); continue
            if ext in BINARY_EXT:
                skip("binary/media"); continue
            if base in LOCK_FILES:
                skip("lockfile"); continue
            if base.upper().startswith(LEGAL_PREFIXES) and ext in ("", "md", "txt", "rst"):
                skip("license"); continue
            if f.size > (data_max_kb if ext in DATA_EXT else max_kb) * 1024:
                skip("too large"); continue
            if f.size == 0:
                skip("empty"); continue
            kept.append(f)
        return kept, skipped

    @staticmethod
    def _decode(data: bytes) -> str | None:
        if b"\0" in data[:8000]:
            return None
        text = data.decode("utf-8", "replace")
        if text.count("�") > max(8, len(text) // 50):
            return None
        lines = text.count("\n") + 1
        if len(text) > 5000 and len(text) / lines > 400:  # 压缩过的或生成的文件
            return None
        return text.replace("\r\n", "\n")

    @staticmethod
    def _embed_text(path: str, context: list[str], body: str) -> str:
        head = f"File: {path}\n"
        if context:
            head += "Scope: " + " > ".join(context) + "\n"
        return head + "\n" + body

    # ---------------------------------------------------------------- 建立索引
    @contextmanager
    def _lock(self):
        """一个索引同时只允许一个更新者。POSIX 上用 flock，Windows 上用 LockFileEx 锁住 1 个字节；
        两者都按打开的文件句柄计，所以同一进程里的第二个 RepoIndex 也会被拒绝。"""
        busy = "another `repovec index` is already updating this index"
        with open(self.db_path + ".lock", "a+") as fh:
            if os.name == "nt":
                import msvcrt
                fh.seek(0)
                try:
                    msvcrt.locking(fh.fileno(), msvcrt.LK_NBLCK, 1)
                except OSError:
                    raise SystemExit(busy)
                try:
                    yield
                finally:
                    fh.seek(0)
                    msvcrt.locking(fh.fileno(), msvcrt.LK_UNLCK, 1)
            else:
                import fcntl
                try:
                    fcntl.flock(fh, fcntl.LOCK_EX | fcntl.LOCK_NB)
                except BlockingIOError:
                    raise SystemExit(busy)
                try:
                    yield
                finally:
                    fcntl.flock(fh, fcntl.LOCK_UN)

    def build(self, rev: str = "HEAD", worktree: bool = False, include: Iterable[str] | None = None,
              exclude: Iterable[str] | None = None, default_excludes: bool | None = None,
              max_chars: int | None = None, min_chars: int | None = None, max_file_kb: int | None = None,
              data_max_kb: int | None = None, commits: int | None = None, rebuild: bool = False,
              group_chunks: int = 256, log: Callable[[str], None] = _log) -> dict:
        """建立索引或增量更新索引。可以随时中断：处理完的文件分组提交，下一次运行接着处理剩下的。

        选择文件和切块的设置传 None 时，沿用上一次建立索引时的值（没有时用 SETTINGS_DEFAULTS），
        所以不带参数的 build() 保持同样的范围。"""
        given = dict(include=include, exclude=exclude, default_excludes=default_excludes,
                     max_chars=max_chars, min_chars=min_chars, max_file_kb=max_file_kb,
                     data_max_kb=data_max_kb, commits=commits)
        with self._lock():
            saved = self.store.get("settings") or {}
            s = {k: (list(v) if isinstance(v, (list, tuple)) else v) if v is not None
                 else saved.get(k, SETTINGS_DEFAULTS[k]) for k, v in given.items()}
            try:
                return self._build(rev, worktree, s, rebuild, group_chunks, log)
            except BaseException:
                # 已提交的组保留，下次接着做；没提交的写入要回滚，否则这个连接一直持有
                # SQLite 的写锁，别的进程（其他会话的 MCP 服务）都写不进来
                self.store.rollback()
                raise

    def _build(self, rev, worktree, s, rebuild, group_chunks, log) -> dict:
        t0 = time.time()
        emb = self.embedder()
        max_chars, min_chars = s["max_chars"], s["min_chars"]
        chunk_sig = f"v{CHUNKER_VERSION}:{max_chars}:{min_chars}"
        self._check_compat(emb, chunk_sig, rebuild)
        self.store.set("settings", s)
        self.store.commit()

        excludes = list(s["exclude"]) + _read_ignore_file(self.root) + (DEFAULT_EXCLUDES if s["default_excludes"] else [])
        include, max_file_kb, data_max_kb, commits = s["include"], s["max_file_kb"], s["data_max_kb"], s["commits"]
        if worktree:
            listed = gitio.list_worktree(self.root)
            rev_label = "WORKTREE"
        else:
            sha = gitio.resolve_rev(self.root, rev)
            listed = gitio.list_rev(self.root, sha)
            rev_label = sha
        files, skipped = self._select(listed, [p for p in include if p not in ("*", "**")],
                                      excludes, max_file_kb, data_max_kb)

        if worktree:
            gitio.hash_worktree(self.root, files)
        reader = None if worktree else gitio.BlobReader(self.root)

        def load(f):
            if worktree:
                with open(os.path.join(self.root, f.path), "rb") as fh:
                    return fh.read()
            return reader.read(f.blob)

        known = self.store.file_blobs("code")
        current = {f.path for f in files}
        removed = [p for p in known if p not in current]
        for p in removed:
            self.store.delete_file(p)
        self.store.commit()

        todo = [f for f in files if known.get(f.path) != f.blob]
        log(f"[repovec] {len(files)} files selected ({sum(skipped.values())} skipped), "
            f"{len(todo)} to check/embed, {len(removed)} removed  [{emb.backend}:{emb.model}]")

        n_files = n_chunks = unreadable = 0
        pending: list[tuple] = []  # (path, blob, lang, rows, texts)
        pending_chunks = 0

        def flush():
            nonlocal pending, pending_chunks, n_chunks
            if not pending:
                return
            texts = [t for item in pending for t in item[4]]
            vecs = emb.embed_docs(texts) if texts else []
            if emb.dim and self.store.get("dim") not in (None, emb.dim):
                raise SystemExit("embedding dimension changed; use --rebuild")
            i = 0
            for path, blob, lang, rows, ts in pending:
                self.store.put_file(path, blob, "code", lang, rows, vecs[i:i + len(ts)])
                i += len(ts)
            if emb.dim:
                self.store.set("dim", emb.dim)
            self.store.set("embedder", {**emb.config(), "dim": emb.dim})
            self.store.set("chunker", chunk_sig)
            self.store.commit()
            n_chunks += len(texts)
            pending, pending_chunks = [], 0
            rate = n_chunks / max(time.time() - t0, 1e-6)
            log(f"[repovec] {n_files}/{len(todo)} files, {n_chunks} chunks embedded ({rate:.1f} chunks/s)")

        try:
            for f in todo:
                data = load(f)
                text = self._decode(data)
                n_files += 1
                if text is None:
                    unreadable += 1
                    self.store.put_file(f.path, f.blob, "code", None, [], [])
                    continue
                lang = detect_lang(f.path)
                chunks = chunk_text(f.path, text, lang, max_chars, min_chars)
                rows = [(c.start_line, c.end_line, " > ".join(c.context), ", ".join(c.symbols), c.text)
                        for c in chunks]
                texts = [self._embed_text(f.path, c.context, c.text) for c in chunks]
                pending.append((f.path, f.blob, lang, rows, texts))
                pending_chunks += len(texts)
                if pending_chunks >= group_chunks:
                    flush()
            flush()
        finally:
            if reader:
                reader.close()

        n_commits = self._index_commits(emb, rev, commits, log) if commits else 0
        self.store.set("last_rev", rev_label)
        self.store.set("indexed_at", time.strftime("%Y-%m-%dT%H:%M:%S%z"))
        self.store.set("embedder", {**emb.config(), "dim": emb.dim or self.store.get("dim")})
        self.store.set("chunker", chunk_sig)
        self.store.commit()
        self.store.optimize()
        result = {"files_selected": len(files), "files_embedded": n_files - unreadable,
                  "files_unchanged": len(files) - len(todo), "files_removed": len(removed),
                  "binary_or_minified": unreadable, "chunks_embedded": n_chunks, "commits_embedded": n_commits,
                  "skipped": skipped, "seconds": round(time.time() - t0, 1)}
        log(f"[repovec] done in {result['seconds']}s -> {self.db_path}")
        return result

    def _index_commits(self, emb: Embedder, rev: str, n: int, log) -> int:
        known = self.store.file_blobs("commit")
        new = [c for c in gitio.recent_commits(self.root, rev, n) if f"commit:{c.sha}" not in known]
        for i in range(0, len(new), 64):
            batch = new[i:i + 64]
            texts, rows = [], []
            for c in batch:
                files = c.files[:40]
                more = f"\n... (+{len(c.files) - 40} more)" if len(c.files) > 40 else ""
                body = f"{c.message}\n\nFiles changed:\n" + "\n".join(files) + more
                rows.append((0, 0, f"{c.author} {c.date}", c.sha[:12], body))
                texts.append(f"Commit {c.sha[:12]} by {c.author} on {c.date}\n\n{body}"[:4000])
            vecs = emb.embed_docs(texts)
            for c, row, v in zip(batch, rows, vecs):
                self.store.put_file(f"commit:{c.sha}", c.sha, "commit", "git", [row], [v])
            self.store.commit()
            log(f"[repovec] commits {min(i + 64, len(new))}/{len(new)}")
        return len(new)

    # ---------------------------------------------------------------- 搜索
    def search(self, query: str, k: int = 10, mode: str = "hybrid", kind: str | None = "code",
               langs: list[str] | None = None, path: str | None = None, rrf_k: int = 60,
               fts_weight: float = FTS_WEIGHT) -> list[Hit]:
        filters = {"kind": kind, "langs": langs, "path_glob": path}
        pool = max(k * 5, 50)
        vec, fts = [], []
        if mode in ("hybrid", "vector"):
            qv = self.embedder().embed_query(query)
            vec = self.store.vector_search(qv, pool, **filters)
        if mode in ("hybrid", "fts"):
            fts = self.store.fts_search(query, pool, **filters)
        scores: dict[int, float] = {}
        vec_sim = dict(vec)
        fts_rank = {i: r for r, (i, _) in enumerate(fts, 1)}
        for r, (i, _) in enumerate(vec, 1):
            scores[i] = scores.get(i, 0) + 1 / (rrf_k + r)
        for i, r in fts_rank.items():
            scores[i] = scores.get(i, 0) + fts_weight / (rrf_k + r)
        if mode == "vector":
            scores = {i: s for i, s in vec}
        top = sorted(scores, key=scores.get, reverse=True)[:k]
        hits = self.store.hits(top)
        out = []
        for i in top:
            h = hits[i]
            h.score, h.vec_score, h.fts_rank = round(scores[i], 5), vec_sim.get(i), fts_rank.get(i)
            out.append(h)
        return out

    def stats(self) -> dict:
        s = self.store.stats()
        s.update(db=self.db_path, db_mb=round(os.path.getsize(self.db_path) / 2**20, 1),
                 embedder=self.store.get("embedder"), chunker=self.store.get("chunker"),
                 last_rev=self.store.get("last_rev"), indexed_at=self.store.get("indexed_at"),
                 sqlite_vec=self.store.has_vec)
        return s
