"""embedding 的后端。每个后端返回的都是经过 L2 归一化的 float32 行向量，
所以余弦相似度就是普通的点积。

  st      sentence-transformers，在本机运行（默认模型 BAAI/bge-m3）
  openai  任何兼容 OpenAI 的 /v1/embeddings 接口
          （Ollama、LM Studio、vLLM、SiliconFlow、OpenAI 等）
  hash    不依赖其他库的特征哈希；只用于测试和离线的冒烟运行
"""
from __future__ import annotations

import hashlib
import json
import os
import re
import time
import urllib.error
import urllib.request

import numpy as np

# 需要指令前缀的模型系列各自的 (query_prefix, doc_prefix)
_KNOWN_PREFIXES = [
    (r"(^|[/-])e5(-|$)", ("query: ", "passage: ")),
    (r"qwen3-embedding", ("Instruct: Given a question about a codebase, retrieve the code that answers it\nQuery: ", "")),
    (r"nomic-embed-code", ("Represent this query for searching relevant code: ", "")),
    (r"nomic-embed-text", ("search_query: ", "search_document: ")),
    (r"bge-.*-zh", ("为这个句子生成表示以用于检索相关文章：", "")),
    (r"bge-(small|base|large)-en", ("Represent this sentence for searching relevant passages: ", "")),
]


def default_prefixes(model: str) -> tuple[str, str]:
    m = model.lower()
    for pat, pref in _KNOWN_PREFIXES:
        if re.search(pat, m):
            return pref
    return ("", "")


def _normalize(x: np.ndarray) -> np.ndarray:
    x = np.asarray(x, dtype=np.float32)
    n = np.linalg.norm(x, axis=1, keepdims=True)
    n[n == 0] = 1.0
    return x / n


class Embedder:
    backend = "base"

    def __init__(self, model: str, query_prefix: str | None = None, doc_prefix: str | None = None):
        self.model = model
        qp, dp = default_prefixes(model)
        self.query_prefix = qp if query_prefix is None else query_prefix
        self.doc_prefix = dp if doc_prefix is None else doc_prefix
        self.dim: int | None = None

    def _encode(self, texts: list[str]) -> np.ndarray:
        raise NotImplementedError

    def embed_docs(self, texts: list[str]) -> np.ndarray:
        v = _normalize(self._encode([self.doc_prefix + t for t in texts]))
        self.dim = v.shape[1]
        return v

    def embed_query(self, text: str) -> np.ndarray:
        v = _normalize(self._encode([self.query_prefix + text]))[0]
        self.dim = v.shape[0]
        return v

    def config(self) -> dict:
        return {"backend": self.backend, "model": self.model,
                "query_prefix": self.query_prefix, "doc_prefix": self.doc_prefix}


class SentenceTransformerEmbedder(Embedder):
    backend = "st"

    def __init__(self, model="BAAI/bge-m3", device=None, batch_size=16, max_tokens=1024,
                 trust_remote_code=False, **kw):
        super().__init__(model, **kw)
        import importlib.util
        if importlib.util.find_spec("sentence_transformers") is None:  # 不导入 torch 就尽早报错
            raise SystemExit("backend 'st' needs: pip install 'repovec[st]'  (sentence-transformers)")
        self.device, self.batch_size = device, batch_size
        self.max_tokens, self.trust_remote_code = max_tokens, trust_remote_code
        self._st = None

    @property
    def st(self):
        """第一次用到时才加载模型，这样没有内容要计算 embedding 的增量运行能立刻完成。"""
        if self._st is None:
            import torch
            from sentence_transformers import SentenceTransformer
            if self.device is None:
                self.device = "cuda" if torch.cuda.is_available() else (
                    "mps" if getattr(torch.backends, "mps", None) and torch.backends.mps.is_available() else "cpu")
            self._st = SentenceTransformer(self.model, device=self.device, trust_remote_code=self.trust_remote_code)
            if self.device == "cuda":  # 显存减半、速度更快；实际上不影响余弦相似度的排序
                self._st.half()
            if self.max_tokens:
                self._st.max_seq_length = min(self._st.max_seq_length or self.max_tokens, self.max_tokens)
        return self._st

    def _encode(self, texts):
        return self.st.encode(texts, batch_size=self.batch_size, convert_to_numpy=True,
                              normalize_embeddings=True, show_progress_bar=False)


class OpenAIEmbedder(Embedder):
    backend = "openai"

    def __init__(self, model="bge-m3", base_url=None, api_key=None, batch_size=32, **kw):
        super().__init__(model, **kw)
        self.base_url = (base_url or os.environ.get("REPOVEC_BASE_URL")
                         or os.environ.get("OPENAI_BASE_URL") or "http://localhost:11434/v1").rstrip("/")
        self.api_key = api_key or os.environ.get("REPOVEC_API_KEY") or os.environ.get("OPENAI_API_KEY") or ""
        self.batch_size = batch_size

    def _post(self, texts):
        body = json.dumps({"model": self.model, "input": texts}).encode()
        req = urllib.request.Request(self.base_url + "/embeddings", data=body, method="POST",
                                     headers={"Content-Type": "application/json"})
        if self.api_key:
            req.add_header("Authorization", f"Bearer {self.api_key}")
        for attempt in range(5):
            try:
                with urllib.request.urlopen(req, timeout=300) as r:
                    data = json.load(r)["data"]
                return [d["embedding"] for d in sorted(data, key=lambda d: d["index"])]
            except urllib.error.HTTPError as e:
                if e.code in (429, 500, 502, 503, 504) and attempt < 4:
                    time.sleep(2 ** attempt)
                    continue
                raise RuntimeError(f"embedding API {e.code}: {e.read()[:300]!r}") from e
            except urllib.error.URLError as e:
                if attempt < 4:
                    time.sleep(2 ** attempt)
                    continue
                raise RuntimeError(f"cannot reach {self.base_url}: {e.reason}") from e

    def _encode(self, texts):
        out = []
        for i in range(0, len(texts), self.batch_size):
            out.extend(self._post(texts[i:i + self.batch_size]))
        return np.array(out, dtype=np.float32)

    def config(self):
        return {**super().config(), "base_url": self.base_url}


class HashEmbedder(Embedder):
    """把子词 token 组成的词袋哈希到固定长度的向量。没有语义，但结果确定、计算瞬间完成，
    适合测试和整条流程的冒烟运行。"""
    backend = "hash"

    def __init__(self, model="hash-512", **kw):
        super().__init__(model, **kw)
        self.n = int(model.split("-")[-1]) if model.split("-")[-1].isdigit() else 512

    @staticmethod
    def tokens(text: str) -> list[str]:
        toks = []
        for w in re.findall(r"[A-Za-z][A-Za-z0-9]*|\d+|[^\x00-\x7f]", text):
            toks.append(w.lower())
            toks.extend(p.lower() for p in re.findall(r"[A-Z]?[a-z]+|[A-Z]+(?![a-z])|\d+", w) if p.lower() != w.lower())
        return toks

    def _encode(self, texts):
        m = np.zeros((len(texts), self.n), dtype=np.float32)
        for i, t in enumerate(texts):
            for tok in self.tokens(t):
                h = int.from_bytes(hashlib.blake2b(tok.encode(), digest_size=8).digest(), "little")
                m[i, h % self.n] += 1.0 if (h >> 63) & 1 else -1.0
        return m


def make_embedder(backend: str = "st", model: str | None = None, **opts) -> Embedder:
    accepted = {
        "st": ("device", "batch_size", "max_tokens", "trust_remote_code", "query_prefix", "doc_prefix"),
        "openai": ("base_url", "api_key", "batch_size", "query_prefix", "doc_prefix"),
        "hash": ("query_prefix", "doc_prefix"),
    }
    if backend not in accepted:
        raise SystemExit(f"unknown backend {backend!r} (choose st, openai, hash)")
    kw = {k: v for k, v in opts.items() if v is not None and k in accepted[backend]}
    if backend == "st":
        return SentenceTransformerEmbedder(model or "BAAI/bge-m3", **kw)
    if backend == "openai":
        return OpenAIEmbedder(model or "bge-m3", **kw)
    return HashEmbedder(model or "hash-512", **kw)
