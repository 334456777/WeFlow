from __future__ import annotations

import argparse
import json
import os
import sys

from .index import RepoIndex


def _embed_args(p: argparse.ArgumentParser) -> None:
    g = p.add_argument_group("embedding (saved in the index; search reuses them automatically)")
    g.add_argument("--backend", choices=["st", "openai", "hash"],
                   help="st = local sentence-transformers (default), openai = OpenAI-compatible API "
                        "(Ollama/LM Studio/vLLM/...), hash = offline test backend")
    g.add_argument("--model", help="default: BAAI/bge-m3 (st) / bge-m3 (openai)")
    g.add_argument("--base-url", help="openai backend endpoint, default http://localhost:11434/v1 (Ollama); "
                                      "or set REPOVEC_BASE_URL. API key: REPOVEC_API_KEY / OPENAI_API_KEY")
    g.add_argument("--device", help="st backend: cpu / cuda / mps (auto-detected)")
    g.add_argument("--batch-size", type=int)
    g.add_argument("--max-tokens", type=int, help="st backend: truncate inputs (default 1024)")
    g.add_argument("--query-prefix", help="instruction prepended to queries (auto for e5/nomic/bge-en)")
    g.add_argument("--doc-prefix", help="instruction prepended to documents")
    g.add_argument("--trust-remote-code", action="store_true", default=None,
                   help="st backend: allow models with custom code (e.g. jina-embeddings-v2-base-code)")


def _open(args, must_exist: bool = False) -> RepoIndex:
    if must_exist:
        from . import gitio
        path = args.db or os.path.join(gitio.git_dir(args.repo), "repovec.db")
        if not os.path.exists(path):
            sys.exit(f"no index at {path} — run `repovec index` first")
    opts = {k: getattr(args, k, None) for k in
            ("backend", "model", "base_url", "device", "batch_size", "max_tokens",
             "query_prefix", "doc_prefix", "trust_remote_code")}
    return RepoIndex(args.repo, db=args.db, **opts)


def cmd_index(args):
    idx = _open(args)
    res = idx.build(rev=args.rev, worktree=args.worktree, include=args.include, exclude=args.exclude,
                    default_excludes=args.default_excludes, max_chars=args.max_chars,
                    min_chars=args.min_chars, max_file_kb=args.max_file_kb, data_max_kb=args.data_max_kb,
                    commits=args.commits, rebuild=args.rebuild)
    print(json.dumps(res, ensure_ascii=False, indent=2))


def _snippet(content: str, n: int) -> str:
    lines = content.split("\n")
    out = "\n".join("    " + l for l in lines[:n])
    if len(lines) > n:
        out += f"\n    … (+{len(lines) - n} lines)"
    return out


def cmd_search(args):
    idx = _open(args, must_exist=True)
    if not idx.store.get("embedder"):
        sys.exit(f"no index at {idx.db_path} — run `repovec index` first")
    hits = idx.search(" ".join(args.query), k=args.k, mode=args.mode,
                      kind=None if args.kind == "all" else args.kind, langs=args.lang, path=args.path)
    if args.json:
        print(json.dumps([h.to_dict() for h in hits], ensure_ascii=False, indent=2))
        return
    color = sys.stdout.isatty() and not os.environ.get("NO_COLOR")
    b = (lambda s: f"\033[1m{s}\033[0m") if color else (lambda s: s)
    d = (lambda s: f"\033[2m{s}\033[0m") if color else (lambda s: s)
    for n, h in enumerate(hits, 1):
        where = h.path if h.kind == "commit" else f"{h.path}:{h.start_line}-{h.end_line}"
        sim = f"cos={h.vec_score:.3f}" if h.vec_score is not None else ""
        kw = f"kw#{h.fts_rank}" if h.fts_rank else ""
        print(b(f"{n:>2}. {where}") + "  " + d(" ".join(x for x in (sim, kw) if x)))
        scope = " > ".join(x for x in (h.context, h.symbols) if x)
        if scope:
            print(d(f"    {scope[:160]}"))
        if not args.quiet:
            print(_snippet(h.content, 10_000 if args.full else args.lines))
        print()


def cmd_stats(args):
    print(json.dumps(_open(args, must_exist=True).stats(), ensure_ascii=False, indent=2))


def cmd_export(args):
    import numpy as np
    idx = _open(args, must_exist=True)
    os.makedirs(args.out, exist_ok=True)
    metas, vecs = [], []
    for meta, v in idx.store.all_vectors():
        metas.append(meta)
        vecs.append(v)
    if not vecs:
        sys.exit("index is empty")
    mat = np.stack(vecs)
    clean = lambda s: str(s or "").replace("\t", " ").replace("\n", " ")
    if args.format == "npy":
        np.save(os.path.join(args.out, "vectors.npy"), mat)
        with open(os.path.join(args.out, "meta.jsonl"), "w", encoding="utf-8") as f:
            for cid, path, kind, lang, s, e, sym in metas:
                f.write(json.dumps({"id": cid, "path": path, "kind": kind, "lang": lang,
                                    "start_line": s, "end_line": e, "symbols": sym}, ensure_ascii=False) + "\n")
    else:  # TensorBoard Embedding Projector（在 projector.tensorflow.org 点 Load 载入）
        np.savetxt(os.path.join(args.out, "vectors.tsv"), mat, delimiter="\t", fmt="%.5f")
        with open(os.path.join(args.out, "metadata.tsv"), "w", encoding="utf-8") as f:
            f.write("label\tpath\tdir\tlang\tkind\tsymbols\n")
            for cid, path, kind, lang, s, e, sym in metas:
                label = f"{path}:{s}" if kind == "code" else path[:19]
                top = "/".join(path.split("/")[:2]) if kind == "code" else "commit"
                f.write("\t".join(clean(x) for x in (label, path, top, lang, kind, sym)) + "\n")
    print(f"exported {len(vecs)} vectors x {mat.shape[1]} dims -> {args.out}")


def cmd_mcp(args):
    from .mcp_server import serve
    opts = {k: getattr(args, k, None) for k in
            ("backend", "model", "base_url", "device", "batch_size", "max_tokens",
             "query_prefix", "doc_prefix", "trust_remote_code")}
    serve(args.repo, db=args.db, rev=args.rev, refresh_secs=args.refresh_secs, name=args.name,
          idle_secs=args.idle_secs, warm=args.warm, **opts)


def main(argv=None):
    ap = argparse.ArgumentParser(prog="repovec", description="Build and query a vector index of a git repository.")
    sub = ap.add_subparsers(dest="cmd", required=True)

    def common(p, positional_repo=True):
        if positional_repo:
            p.add_argument("repo", nargs="?", default=".", help="path inside the git repo (default .)")
        else:
            p.add_argument("-C", "--repo", default=".", help="path inside the git repo (default .)")
        p.add_argument("--db", help="index file (default <repo>/.git/repovec.db)")

    p = sub.add_parser("index", help="build or incrementally update the index",
                       description="Selection and chunking options are remembered in the index: later runs "
                                   "without them reuse the previous values (use --include '*' to reset).")
    common(p)
    p.add_argument("--rev", default="HEAD", help="index this commit/branch/tag (default HEAD)")
    p.add_argument("--worktree", action="store_true", help="index files on disk, incl. uncommitted changes")
    p.add_argument("--include", action="append", metavar="GLOB", help="only these paths (repeatable)")
    p.add_argument("--exclude", action="append", metavar="GLOB", help="skip these paths (repeatable); "
                   "also read from .repovecignore")
    p.add_argument("--no-default-excludes", dest="default_excludes", action="store_const", const=False,
                   help="also index vendor/, node_modules/, dist/, build/, target/ ...")
    p.add_argument("--max-chars", type=int, help="max chunk size (default 2000)")
    p.add_argument("--min-chars", type=int, help="merge chunks smaller than this (default 300)")
    p.add_argument("--max-file-kb", type=int, help="skip larger files (default 512)")
    p.add_argument("--data-max-kb", type=int, help="size cap for json/yaml/csv/xml files (default 64)")
    p.add_argument("--commits", type=int, metavar="N", help="also index the last N commit messages")
    p.add_argument("--rebuild", action="store_true", help="drop the existing index first")
    _embed_args(p)
    p.set_defaults(func=cmd_index)

    p = sub.add_parser("search", help="semantic + keyword search")
    p.add_argument("query", nargs="+")
    common(p, positional_repo=False)
    p.add_argument("-k", type=int, default=8)
    p.add_argument("--mode", choices=["hybrid", "vector", "fts"], default="hybrid")
    p.add_argument("--kind", choices=["code", "commit", "all"], default="code",
                   help="code (default), commit (needs index --commits N) or all")
    p.add_argument("--lang", action="append", help="e.g. rust, tsx (repeatable)")
    p.add_argument("--path", help="SQLite GLOB on the path, e.g. 'crates/*'")
    p.add_argument("--lines", type=int, default=12, help="snippet lines to show")
    p.add_argument("--full", action="store_true", help="print whole chunks")
    p.add_argument("-q", "--quiet", action="store_true", help="locations only")
    p.add_argument("--json", action="store_true")
    _embed_args(p)
    p.set_defaults(func=cmd_search)

    p = sub.add_parser("stats", help="show what is in the index")
    common(p)
    p.set_defaults(func=cmd_stats)

    p = sub.add_parser("export", help="dump vectors for visualisation (TensorBoard projector) or analysis")
    common(p)
    p.add_argument("--out", default="repovec-export")
    p.add_argument("--format", choices=["tsv", "npy"], default="tsv")
    p.set_defaults(func=cmd_export)

    p = sub.add_parser("mcp", help="run an MCP stdio server that keeps the model loaded",
                       description="Serves a `search` tool; refreshes the index when --rev moves.")
    common(p, positional_repo=False)
    p.add_argument("--rev", default="HEAD", help="revision to keep indexed (e.g. origin/main)")
    p.add_argument("--refresh-secs", type=int, default=60, help="how often to check whether --rev moved")
    p.add_argument("--name", help="project name shown in the tool description (default: repo dir name)")
    p.add_argument("--idle-secs", type=int, default=900,
                   help="unload the model after this many seconds without a search (0 = never)")
    p.add_argument("--warm", action="store_true", help="load the model at start instead of on first search")
    _embed_args(p)
    p.set_defaults(func=cmd_mcp)

    args = ap.parse_args(argv)
    args.func(args)


if __name__ == "__main__":
    main()
