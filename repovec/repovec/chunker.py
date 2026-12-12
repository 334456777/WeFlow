"""把源文件切成用于检索的块（chunk）。

代码沿语法树的边界切分（tree-sitter）：相邻的兄弟节点贪心地装进不超过 `max_chars` 的块，
单独一个节点就超过上限时，再沿它的子节点切分。每个块都带着外层各级定义组成的路径
（如 "impl Store > pub fn search(...)"），让 embedding 知道这段代码位于何处。
Markdown 和纯文本按标题和空行切分。解析失败的内容退回到按行划分的窗口。
"""
from __future__ import annotations

import os
import re
import sys
from dataclasses import dataclass, field

CHUNKER_VERSION = "1"

EXT_LANG = {
    ".rs": "rust", ".py": "python", ".pyi": "python", ".go": "go", ".java": "java",
    ".kt": "kotlin", ".kts": "kotlin", ".scala": "scala", ".swift": "swift",
    ".c": "c", ".h": "c", ".cc": "cpp", ".cpp": "cpp", ".cxx": "cpp", ".hpp": "cpp", ".hh": "cpp",
    ".m": "objc", ".mm": "objc", ".cs": "csharp", ".js": "javascript", ".mjs": "javascript",
    ".cjs": "javascript", ".jsx": "javascript", ".ts": "typescript", ".mts": "typescript",
    ".cts": "typescript", ".tsx": "tsx", ".vue": "vue", ".svelte": "svelte", ".rb": "ruby",
    ".php": "php", ".lua": "lua", ".dart": "dart", ".zig": "zig", ".ex": "elixir", ".exs": "elixir",
    ".hs": "haskell", ".jl": "julia", ".r": "r", ".nix": "nix", ".sh": "bash", ".bash": "bash",
    ".zsh": "bash", ".sql": "sql", ".proto": "proto", ".glsl": "glsl", ".wgsl": "wgsl",
    ".html": "html", ".htm": "html", ".css": "css", ".scss": "css", ".toml": "toml",
    ".yaml": "yaml", ".yml": "yaml", ".json": "json", ".cmake": "cmake", ".xml": "xml",
    ".ps1": "powershell", ".psm1": "powershell", ".tf": "hcl", ".hcl": "hcl",
    ".graphql": "graphql", ".gql": "graphql",
    ".md": "markdown", ".mdx": "markdown", ".rst": "text", ".txt": "text", ".adoc": "text",
}
NAME_LANG = {"Makefile": "make", "makefile": "make", "GNUmakefile": "make",
             "Dockerfile": "dockerfile", "CMakeLists.txt": "cmake", "Justfile": "make"}
TEXT_LANGS = {"markdown", "text"}

_DEF_WORDS = ("function", "method", "class", "struct", "enum", "trait", "impl", "interface",
              "module", "mod_item", "namespace", "type_alias", "type_item", "macro_definition", "union")
_DEF_SUFFIXES = ("_item", "_definition", "_declaration", "_specifier")
_SKIP_LABEL = ("@", "#[", "//", "/*", "*", "<!--")


def detect_lang(path: str) -> str | None:
    base = os.path.basename(path)
    if base in NAME_LANG:
        return NAME_LANG[base]
    if base.startswith("Dockerfile"):
        return "dockerfile"
    return EXT_LANG.get(os.path.splitext(base)[1].lower())


@dataclass
class Chunk:
    start_line: int  # 从 1 起，包含这一行
    end_line: int
    text: str
    context: list[str] = field(default_factory=list)
    symbols: list[str] = field(default_factory=list)


# --------------------------------------------------------------------------- tree-sitter

_parsers: dict[str, object] = {}
_configured = False


def _configure_pack() -> None:
    """tree-sitter-language-pack >= 1.0 在第一次用到某种语言时把语法下载到每个用户自己的缓存目录；
    REPOVEC_GRAMMAR_DIR 可以把这个缓存移到别处（如工作区里）。"""
    global _configured
    if _configured:
        return
    _configured = True
    cache = os.environ.get("REPOVEC_GRAMMAR_DIR")
    if cache:
        from tree_sitter_language_pack import PackConfig, configure
        os.makedirs(cache, exist_ok=True)
        configure(PackConfig(cache_dir=cache))


def _parser(lang: str):
    if lang not in _parsers:
        _parsers[lang] = None
        try:
            import tree_sitter_language_pack as tslp
            _configure_pack()
            if tslp.has_language(lang):
                _parsers[lang] = tslp.get_parser(lang)
        except Exception as e:  # 应当有的语法加载不了：提示一句，然后退回按行切分
            print(f"[repovec] warning: tree-sitter grammar for {lang!r} unavailable, "
                  f"falling back to line windows: {e}", file=sys.stderr, flush=True)
    return _parsers[lang]


def _label(node, src: bytes) -> str:
    text = src[node.start_byte:min(node.end_byte, node.start_byte + 600)].decode("utf-8", "replace")
    lines = [l.strip() for l in text.splitlines() if l.strip()]
    pick = next((l for l in lines[:6] if not l.startswith(_SKIP_LABEL)), lines[0] if lines else "")
    pick = re.sub(r"\s*[{(:=]\s*$", "", pick).strip()
    return pick[:120]


def _is_def(node) -> bool:
    t = node.type
    return t.endswith(_DEF_SUFFIXES) and any(w in t for w in _DEF_WORDS)


def _def_name(node, src: bytes) -> str | None:
    """定义的简短符号名；其他节点返回 None。"""
    if node.type in ("export_statement", "decorated_definition"):
        inner = node.child_by_field_name("declaration") or node.child_by_field_name("definition")
        if inner is None:
            inner = next((c for c in node.named_children if c.type not in ("decorator", "comment")), None)
        return _def_name(inner, src) if inner is not None else None
    if node.type in ("lexical_declaration", "variable_declaration"):
        for d in node.named_children:
            val = d.child_by_field_name("value")
            name = d.child_by_field_name("name")
            if val is not None and name is not None and "function" in val.type:
                return name.text.decode("utf-8", "replace")
        return None
    if not _is_def(node):
        return None
    name = node.child_by_field_name("name")
    if name is not None and name.end_byte - name.start_byte < 200:
        return name.text.decode("utf-8", "replace")
    return _label(node, src)[:80] or None


def _ast_spans(node, src: bytes, max_chars: int, ctx: list[tuple[int, str]], out: list) -> None:
    cur: list | None = None  # [start_byte, end_byte, start_row, end_row, symbols]

    def flush():
        nonlocal cur
        if cur is not None:
            out.append((cur[2], cur[3], [l for _, l in ctx], cur[4]))
            cur = None

    for child in node.children:
        size = child.end_byte - child.start_byte
        if size > max_chars:
            flush()
            if child.child_count > 0:
                row = child.start_point[0]
                label = _label(child, src)
                sub = ctx if (not label or (ctx and ctx[-1][0] == row)) else ctx + [(row, label)]
                _ast_spans(child, src, max_chars, sub, out)
            else:  # 很大的叶子节点（字符串字面量、注释）：之后再按行切分
                out.append((child.start_point[0], child.end_point[0], [l for _, l in ctx], []))
            continue
        if cur is not None and child.end_byte - cur[0] > max_chars:
            flush()
        if cur is None:
            cur = [child.start_byte, child.end_byte, child.start_point[0], child.end_point[0], []]
        else:
            cur[1], cur[3] = child.end_byte, child.end_point[0]
        name = _def_name(child, src)
        if name:
            cur[4].append(name)
    flush()


# --------------------------------------------------------------------------- span 的后处理

def _span_chars(lines: list[str], s: int, e: int) -> int:
    return sum(len(l) + 1 for l in lines[s:e + 1])


def _common_prefix(a: list[str], b: list[str]) -> list[str]:
    out = []
    for x, y in zip(a, b):
        if x != y:
            break
        out.append(x)
    return out


def _window_split(lines: list[str], s: int, e: int, max_chars: int, prefer=None) -> list[tuple[int, int]]:
    """把第 s..e 行切成不超过 max_chars 的窗口，
    尽量切在 `prefer(line)` 为真的行（如标题）之前或空行之后。"""
    if s > e:
        return []
    out, start, size = [], s, 0
    for i in range(s, e + 1):
        ln = len(lines[i]) + 1
        if size + ln > max_chars and i > start:
            cut = None
            lo = start + max(1, (i - start) // 2)
            for j in range(i - 1, lo - 1, -1):
                if (prefer and prefer(lines[j])) or not lines[j - 1].strip():
                    cut = j
                    break
            cut = cut or i
            out.append((start, cut - 1))
            start = cut
            size = _span_chars(lines, start, i - 1)
        size += ln
    out.append((start, e))
    return out


def _normalize(spans, lines: list[str], max_chars: int, min_chars: int):
    # 1) 让各个 span 按整行首尾相接、互不重叠
    fixed = []
    prev_end = -1
    for s, e, ctx, syms in spans:
        s = max(s, prev_end + 1)
        if s > e:
            if fixed:
                fixed[-1][3].extend(syms)
            continue
        fixed.append([prev_end + 1 if fixed else 0, e, ctx, list(syms)])
        prev_end = e
    if fixed and fixed[-1][1] < len(lines) - 1:
        fixed[-1][1] = len(lines) - 1
    # 2) 仍然太大的再切开
    split = []
    for s, e, ctx, syms in fixed:
        if _span_chars(lines, s, e) > max_chars:
            parts = _window_split(lines, s, e, max_chars)
            for k, (a, b) in enumerate(parts):
                split.append([a, b, ctx, syms if k == 0 else []])
        else:
            split.append([s, e, ctx, syms])
    # 3) 把小块与相邻的块粘在一起（先从前往后，再从后往前）
    def glue(items, backward=False):
        out = []
        seq = reversed(items) if backward else items
        for it in seq:
            if out:
                last = out[-1]
                small = _span_chars(lines, it[0], it[1]) < min_chars or _span_chars(lines, last[0], last[1]) < min_chars
                a, b = (it, last) if backward else (last, it)
                if small and _span_chars(lines, a[0], b[1]) <= max_chars:
                    out[-1] = [a[0], b[1], _common_prefix(a[2], b[2]) if a[2] != b[2] else a[2], a[3] + b[3]]
                    continue
            out.append(it)
        return list(reversed(out)) if backward else out
    merged = glue(glue(split), backward=True)
    # 4) 去掉首尾的空行
    result = []
    for s, e, ctx, syms in merged:
        while s < e and not lines[s].strip():
            s += 1
        while e > s and not lines[e].strip():
            e -= 1
        if any(lines[i].strip() for i in range(s, e + 1)):
            result.append((s, e, ctx, syms))
    return result


# --------------------------------------------------------------------------- 纯文本和 Markdown

_HEADING = re.compile(r"^(#{1,6})\s+(.*)")


def _text_spans(lines: list[str], lang: str, max_chars: int):
    is_md = lang == "markdown"
    heading = (lambda l: bool(_HEADING.match(l))) if is_md else None
    # 在标题处分节
    bounds = [0]
    if is_md:
        bounds += [i for i, l in enumerate(lines) if i > 0 and _HEADING.match(l)]
    bounds.append(len(lines))
    spans, stack = [], []
    for a, b in zip(bounds, bounds[1:]):
        if is_md and a < len(lines):
            m = _HEADING.match(lines[a])
            if m:
                level = len(m.group(1))
                stack = [(lv, t) for lv, t in stack if lv < level] + [(level, m.group(2).strip()[:100])]
        ctx = [t for _, t in stack]
        for s, e in _window_split(lines, a, b - 1, max_chars, heading):
            spans.append((s, e, ctx, []))
    return spans


# --------------------------------------------------------------------------- 公开接口

def chunk_text(path: str, text: str, lang: str | None, max_chars: int = 2000, min_chars: int = 300) -> list[Chunk]:
    lines = text.split("\n")
    if not lines or not text.strip():
        return []
    spans = None
    if lang and lang not in TEXT_LANGS:
        parser = _parser(lang)
        if parser is not None:
            try:
                src = text.encode("utf-8")
                tree = parser.parse(src)
                raw = []
                _ast_spans(tree.root_node, src, max_chars, [], raw)
                if raw:
                    spans = raw
            except Exception:
                spans = None
    if spans is None:
        spans = _text_spans(lines, lang or "text", max_chars)
    chunks = []
    for s, e, ctx, syms in _normalize(spans, lines, max_chars, min_chars):
        body = "\n".join(lines[s:e + 1])
        if len(body) > max_chars * 2:  # 如过滤时没拦下的压缩代码的长行
            body = body[: max_chars * 2]
        dedup = list(dict.fromkeys(syms))
        chunks.append(Chunk(s + 1, e + 1, body, ctx, dedup))
    return chunks
