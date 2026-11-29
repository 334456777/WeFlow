"""把仓库中受版本控制的源文件的注释列进几个编了号的分块文件，供逐个读完。

用法：list_comments.py <输出目录> [<每块的 KiB 数>]

每个分块（默认 64 KiB）里，每个文件先有一行 `== <路径>`，然后每条注释一行：注释开始的行号和它的文字，
一条注释的多行合成一行。列出的有行注释、文档注释、块注释、HTML 和 SVG 的 `<!-- -->`、Python 的 docstring
和代码后面的注释。不列 Markdown，这些文件要整篇读；也跳过第三方和生成的文件。先删除 <输出目录> 里已有的分块文件。
文件的类型与 `make docs-check` 检查注释写法的文件相同（`crates/weflow-native/tests/docs_consistency/comments.rs`），
改一处时同步改另一处。

解析逐行进行，不是词法分析器：字符串里的注释标记可能被当成注释；代码后面的注释，在它前面的代码含奇数个引号时会漏掉。
"""
from __future__ import annotations

import subprocess
import sys
from pathlib import Path

PATTERNS = ["*.rs", "*.ts", "*.tsx", "*.js", "*.mjs", "*.css", "*.html", "*.svg", "*.py", "*.sh", "*.ps1", "*.yml",
            "*.yaml", "*.toml", "Makefile", "*.gitignore", "*.gitattributes", "*.npmrc"]
SKIPPED = ("/vendor/", "contract.gen.ts", ".zh.html", ".en.html", "web/contract/")
HASH = {".py", ".sh", ".ps1", ".yml", ".yaml", ".toml", ""}
QUOTES = {".rs": '"', ".css": "\"'", ".html": '"', ".ts": "\"'`", ".tsx": "\"'`", ".js": "\"'`", ".mjs": "\"'`"}
BLOCKS = {".py": [('"""', '"""')], ".ps1": [("<#", "#>")], ".html": [("<!--", "-->"), ("/*", "*/")],
          ".svg": [("<!--", "-->"), ("/*", "*/")]}
# CSS 和 SVG 没有 `//` 注释
NO_LINE_COMMENTS = {".css", ".svg"}
# 只有整行注释的文件，按文件名：以这些标记开头的行是注释，`#` 写在行中间时是内容的一部分
WHOLE_LINES = {".gitignore": ("#",), ".gitattributes": ("#",), ".npmrc": ("#", ";")}


def after_code(line: str, marker: str, quotes: str) -> str | None:
    """这一行里跟在代码后面的注释的文字；没有时为 None。"""
    start = 0
    while (i := line.find(marker, start)) > 0:
        before = line[:i]
        if before[-1].isspace() and before.strip() and all(before.count(q) % 2 == 0 for q in quotes):
            return line[i + len(marker):].strip()
        start = i + 1
    return None


def comments(path: str, text: str) -> list[tuple[int, str]]:
    """一个文件的全部注释：每条注释开始的行号和它的文字。"""
    # 导入这个函数的脚本可能用 `utf-8` 读文件：开头的 BOM 会让第一行的注释认不出来
    text = text.removeprefix("\N{ZERO WIDTH NO-BREAK SPACE}")
    ext = Path(path).suffix
    hashed = ext in HASH
    whole_lines = WHOLE_LINES.get(Path(path).name)
    markers = whole_lines or (("#",) if hashed else () if ext in NO_LINE_COMMENTS else ("//",))
    quotes = QUOTES.get(ext, "\"'")
    blocks = [] if whole_lines else BLOCKS.get(ext, [] if hashed else [("/*", "*/")])
    found: list[tuple[int, str]] = []
    parts: list[str] = []
    first = 0
    closer = None

    def flush() -> None:
        joined = " ".join(p for p in parts if p).strip()
        if joined:
            found.append((first, joined))
        parts.clear()

    for number, line in enumerate(text.splitlines(), 1):
        stripped = line.strip()
        if closer:
            end = stripped.find(closer)
            body = stripped if end < 0 else stripped[:end]
            parts.append(body.lstrip("*").strip())
            if end >= 0:
                closer = None
                flush()
            continue
        opened = next(((o, c) for o, c in blocks if stripped.startswith(o) or stripped.startswith("r" + o)), None)
        if opened:
            flush()
            opener, end_marker = opened
            first = number
            body = stripped[stripped.find(opener) + len(opener):].lstrip("*!")
            end = body.find(end_marker)
            parts.append(body if end < 0 else body[:end])
            if end < 0:
                closer = end_marker
            else:
                flush()
            continue
        marker = next((m for m in markers if stripped.startswith(m)), None)
        if marker and not (hashed and stripped[1:2] in ("!", "[")):
            if not parts:
                first = number
            parts.append(stripped[len(marker):].lstrip("/!").strip())
            continue
        flush()
        trailing = None if whole_lines or not markers else after_code(line, markers[0], quotes)
        if trailing:
            found.append((number, trailing))
    flush()
    return found


def main() -> None:
    if len(sys.argv) not in (2, 3):
        sys.stderr.reconfigure(encoding="utf-8")
        sys.exit(__doc__)
    out = Path(sys.argv[1])
    limit = int(sys.argv[2] if len(sys.argv) == 3 else 64) * 1024
    root = Path(subprocess.run(["git", "rev-parse", "--show-toplevel"], capture_output=True, text=True,
                               check=True).stdout.strip())
    listed = subprocess.run(["git", "ls-files", "-z", *PATTERNS], cwd=root, capture_output=True, text=True,
                            check=True).stdout.split("\0")
    files = [f for f in listed if f and not any(s in f for s in SKIPPED)]

    chunks: list[str] = []
    rows: list[str] = []
    size = 0
    total = 0
    for path in files:
        try:
            text = (root / path).read_text(encoding="utf-8-sig")
        except (UnicodeDecodeError, FileNotFoundError):
            continue
        header = f"== {path}\n"
        pending = header
        for number, comment in comments(path, text):
            row = f"{number}: {comment}\n"
            if rows and size + len(((pending or "") + row).encode()) > limit:
                chunks.append("".join(rows))
                rows, size, pending = [], 0, header
            if pending:
                rows.append(pending)
                size += len(pending.encode())
                pending = None
            rows.append(row)
            size += len(row.encode())
            total += 1
    if rows:
        chunks.append("".join(rows))

    out.mkdir(parents=True, exist_ok=True)
    for old in out.glob("chunk-*.txt"):
        old.unlink()
    for index, chunk in enumerate(chunks):
        (out / f"chunk-{index:02}.txt").write_text(chunk, encoding="utf-8", newline="\n")
    print(f"{total} comments from {len(files)} files in {len(chunks)} chunks under {out}")


if __name__ == "__main__":
    main()
