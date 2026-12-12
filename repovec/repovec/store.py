"""SQLite 存储：块的元数据、FTS5（trigram）关键词索引和 float32 向量。
能加载 sqlite-vec 扩展时，向量搜索用它的 C 距离函数，否则退回 numpy，所以同一个 .db 文件在哪里都能用。"""
from __future__ import annotations

import json
import re
import sqlite3
from dataclasses import dataclass

import numpy as np

SCHEMA_VERSION = "1"

_STOPWORDS = set("""
the and for are but not you all any can had her was one our out has have from with this that these those
they them their there then than when where which while who whom whose what why how into onto over under
after before about above below between through during without within again also just only very more most
some such each both other same own its it's does did doing done been being were will would should could
shall may might must let lets use used using get gets make makes made instead back way per via
""".split())

SCHEMA = """
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT);
CREATE TABLE IF NOT EXISTS files (
    path TEXT PRIMARY KEY, blob TEXT NOT NULL, kind TEXT NOT NULL, lang TEXT, n_chunks INTEGER);
CREATE TABLE IF NOT EXISTS chunks (
    id INTEGER PRIMARY KEY, path TEXT NOT NULL, kind TEXT NOT NULL, lang TEXT,
    start_line INTEGER, end_line INTEGER, context TEXT, symbols TEXT, content TEXT);
CREATE INDEX IF NOT EXISTS chunks_path ON chunks(path);
CREATE TABLE IF NOT EXISTS vectors (id INTEGER PRIMARY KEY, emb BLOB NOT NULL);
CREATE VIRTUAL TABLE IF NOT EXISTS chunks_fts USING fts5(
    content, path, symbols, context, content='chunks', content_rowid='id', tokenize='trigram');
CREATE TRIGGER IF NOT EXISTS chunks_ai AFTER INSERT ON chunks BEGIN
    INSERT INTO chunks_fts(rowid, content, path, symbols, context)
    VALUES (new.id, new.content, new.path, new.symbols, new.context);
END;
CREATE TRIGGER IF NOT EXISTS chunks_ad AFTER DELETE ON chunks BEGIN
    INSERT INTO chunks_fts(chunks_fts, rowid, content, path, symbols, context)
    VALUES ('delete', old.id, old.content, old.path, old.symbols, old.context);
    DELETE FROM vectors WHERE id = old.id;
END;
"""


@dataclass
class Hit:
    id: int
    path: str
    kind: str
    lang: str | None
    start_line: int
    end_line: int
    context: str
    symbols: str
    content: str
    score: float = 0.0
    vec_score: float | None = None
    fts_rank: int | None = None

    def to_dict(self):
        return {k: getattr(self, k) for k in self.__dataclass_fields__}


class Store:
    def __init__(self, path: str):
        self.path = path
        # MCP 服务可能从工作线程调用进来；它自己负责把访问串行化
        self.db = sqlite3.connect(path, timeout=30, check_same_thread=False)
        self.db.execute("PRAGMA journal_mode=WAL")
        self.db.execute("PRAGMA synchronous=NORMAL")
        # 语句日志和排序放在内存里：%TEMP% 写不了时（沙箱里的 shell）SQLite 建不了临时文件，
        # 事务里的多行删除会报 "unable to open database file"
        self.db.execute("PRAGMA temp_store=MEMORY")
        self.has_vec = self._load_vec()
        self.db.executescript(SCHEMA)
        if self.get("schema") is None:
            self.set("schema", SCHEMA_VERSION)
            self.db.commit()

    def _load_vec(self) -> bool:
        try:
            import sqlite_vec
            self.db.enable_load_extension(True)
            sqlite_vec.load(self.db)
            self.db.enable_load_extension(False)
            return True
        except Exception:
            return False

    # ---------------------------------------------------------------- meta 表
    def get(self, key, default=None):
        row = self.db.execute("SELECT value FROM meta WHERE key=?", (key,)).fetchone()
        return json.loads(row[0]) if row else default

    def set(self, key, value):
        self.db.execute("INSERT OR REPLACE INTO meta(key, value) VALUES (?, ?)", (key, json.dumps(value)))

    # ---------------------------------------------------------------- 写入
    def file_blobs(self, kind: str) -> dict[str, str]:
        return dict(self.db.execute("SELECT path, blob FROM files WHERE kind=?", (kind,)))

    def delete_file(self, path: str) -> None:
        self.db.execute("DELETE FROM chunks WHERE path=?", (path,))
        self.db.execute("DELETE FROM files WHERE path=?", (path,))

    def put_file(self, path, blob, kind, lang, rows, vectors: np.ndarray) -> None:
        """rows 是 (start, end, context, symbols, content) 的列表；替换这个文件原有的块。"""
        self.delete_file(path)
        for row, vec in zip(rows, vectors):
            cur = self.db.execute(
                "INSERT INTO chunks(path, kind, lang, start_line, end_line, context, symbols, content)"
                " VALUES (?,?,?,?,?,?,?,?)", (path, kind, lang, *row))
            self.db.execute("INSERT INTO vectors(id, emb) VALUES (?, ?)",
                            (cur.lastrowid, np.asarray(vec, dtype=np.float32).tobytes()))
        self.db.execute("INSERT INTO files(path, blob, kind, lang, n_chunks) VALUES (?,?,?,?,?)",
                        (path, blob, kind, lang, len(rows)))

    def commit(self):
        self.db.commit()

    def rollback(self):
        """丢掉还没提交的写入，放开写锁；长期运行的进程（MCP 服务）出错后不能一直攥着它。"""
        self.db.rollback()

    def clear(self):
        for t in ("chunks", "files", "vectors"):
            self.db.execute(f"DELETE FROM {t}")
        self.db.execute("INSERT INTO chunks_fts(chunks_fts) VALUES ('rebuild')")
        self.db.execute("DELETE FROM meta WHERE key != 'schema'")
        self.db.commit()

    def optimize(self):
        self.db.execute("INSERT INTO chunks_fts(chunks_fts) VALUES ('optimize')")
        self.db.commit()

    # ---------------------------------------------------------------- 读取
    @staticmethod
    def _filters(kind=None, langs=None, path_glob=None, alias="c"):
        where, args = [], []
        if kind:
            where.append(f"{alias}.kind = ?"); args.append(kind)
        if langs:
            where.append(f"{alias}.lang IN ({','.join('?' * len(langs))})"); args.extend(langs)
        if path_glob:
            where.append(f"{alias}.path GLOB ?"); args.append(path_glob)
        return where, args

    def vector_search(self, q: np.ndarray, k: int, **filters) -> list[tuple[int, float]]:
        where, args = self._filters(**filters)
        cond = (" WHERE " + " AND ".join(where)) if where else ""
        qb = np.asarray(q, dtype=np.float32).tobytes()
        if self.has_vec:
            sql = (f"SELECT v.id, 1 - vec_distance_cosine(v.emb, ?) AS sim FROM vectors v "
                   f"JOIN chunks c ON c.id = v.id{cond} ORDER BY sim DESC LIMIT ?")
            return [(i, float(s)) for i, s in self.db.execute(sql, (qb, *args, k))]
        rows = self.db.execute(f"SELECT v.id, v.emb FROM vectors v JOIN chunks c ON c.id = v.id{cond}", args).fetchall()
        if not rows:
            return []
        ids = np.array([r[0] for r in rows])
        mat = np.frombuffer(b"".join(r[1] for r in rows), dtype=np.float32).reshape(len(rows), -1)
        sims = mat @ np.asarray(q, dtype=np.float32)
        top = np.argsort(-sims)[:k]
        return [(int(ids[i]), float(sims[i])) for i in top]

    @staticmethod
    def fts_query(text: str) -> str | None:
        # 常见的英文单词几乎每个块都能匹配上，只会给融合排序添加噪声
        terms = [t for t in re.split(r"[\s,;:?!()\[\]{}<>\"'`|]+", text)
                 if len(t) >= 3 and t.lower() not in _STOPWORDS]
        if not terms:
            return None
        return " OR ".join('"' + t.replace('"', '""') + '"' for t in dict.fromkeys(terms))

    def fts_search(self, text: str, k: int, **filters) -> list[tuple[int, float]]:
        q = self.fts_query(text)
        if not q:
            return []
        where, args = self._filters(**filters)
        cond = ("AND " + " AND ".join(where)) if where else ""
        sql = (f"SELECT c.id, bm25(chunks_fts, 1.0, 0.5, 2.0, 1.0) AS r FROM chunks_fts "
               f"JOIN chunks c ON c.id = chunks_fts.rowid WHERE chunks_fts MATCH ? {cond} ORDER BY r LIMIT ?")
        try:
            return [(i, float(r)) for i, r in self.db.execute(sql, (q, *args, k))]
        except sqlite3.OperationalError:
            return []

    def hits(self, ids: list[int]) -> dict[int, Hit]:
        if not ids:
            return {}
        rows = self.db.execute(
            f"SELECT id, path, kind, lang, start_line, end_line, context, symbols, content FROM chunks "
            f"WHERE id IN ({','.join('?' * len(ids))})", ids)
        return {r[0]: Hit(*r) for r in rows}

    def all_vectors(self):
        rows = self.db.execute(
            "SELECT c.id, c.path, c.kind, c.lang, c.start_line, c.end_line, c.symbols, v.emb "
            "FROM chunks c JOIN vectors v ON v.id = c.id ORDER BY c.path, c.start_line")
        for *meta, emb in rows:
            yield meta, np.frombuffer(emb, dtype=np.float32)

    def stats(self) -> dict:
        q = lambda sql: self.db.execute(sql).fetchall()
        return {
            "files": q("SELECT kind, COUNT(*) FROM files GROUP BY kind"),
            "chunks": q("SELECT COUNT(*) FROM chunks")[0][0],
            "by_lang": q("SELECT COALESCE(lang,'?'), COUNT(*) FROM chunks GROUP BY lang ORDER BY 2 DESC"),
        }
