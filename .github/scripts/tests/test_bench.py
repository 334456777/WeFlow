"""bench.py 的测试：内存曲线的精简、每条命令的汇总、环境和它的键、测量的命令和持续负载的路由。

bench.py 只在基准 runner（Windows）上运行，测量要用 job object 和 psutil；这里只测不碰系统的函数，
别的平台上由 `common.load` 换上替身。"""
import collections
import contextlib
import hashlib
import io
import json
import os
import random
import types
import unittest
import urllib.parse
from pathlib import Path
from unittest import mock

from common import TempDir, load, write_json

bench = load("bench.py")
MIB = bench.MIB


class Curve(unittest.TestCase):
    def test_no_samples_no_curve(self):
        self.assertEqual(bench.curve([]), [])

    def test_a_short_run_keeps_every_sample_in_mib(self):
        got = bench.curve([(0.0, 100 * MIB, 5), (0.02, int(150.26 * MIB), 6), (0.0414, 120 * MIB + 1, 7)])
        self.assertEqual(got, [[0.0, 100.0], [0.02, 150.3], [0.041, 120.0]])

    def test_a_long_run_keeps_the_peak_of_each_part(self):
        # 301 个采样：每两个一段，记下段开始的时间和段里的峰值；最后一段只有一个采样
        rss = [100 * MIB] * 301
        rss[1], rss[300] = 400 * MIB, 200 * MIB
        got = bench.curve([(round(i * 0.02, 3), r, 9) for i, r in enumerate(rss)])
        self.assertEqual(len(got), 151)
        self.assertEqual(got[:2], [[0.0, 400.0], [0.04, 100.0]])
        self.assertEqual(got[-1], [6.0, 200.0])

    def test_any_run_is_cut_to_at_most_300_points_that_keep_its_peak(self):
        rng = random.Random(1403)
        for _ in range(300):
            n = rng.choice([1, 2, 299, 300, 301, 599, 600, 601, rng.randint(1, 5000)])
            samples, t = [], rng.uniform(0, 1)
            for _ in range(n):
                t += rng.uniform(0.015, 0.05)
                samples.append((round(t, 3), rng.randint(1, 8 * 1024) * MIB // 7, rng.randint(1, 64)))
            got = bench.curve(samples)
            if n <= bench.CURVE_POINTS:
                self.assertEqual(len(got), n)
            else:
                self.assertLessEqual(len(got), bench.CURVE_POINTS, n)
                self.assertGreater(len(got), bench.CURVE_POINTS // 2, n)
            self.assertEqual(got[0][0], samples[0][0])
            self.assertEqual(max(v for _, v in got), round(max(s[1] for s in samples) / MIB, 1))
            times = [p[0] for p in got]
            self.assertEqual(times, sorted(set(times)))


def run(wall, exit_code=0, unsupported=False, **fields):
    """`run_command` 给出的一次运行。"""
    return {"exit_code": exit_code, "unsupported": unsupported, "wall_ms": wall, "first_event_ms": None,
            "first_batch_ms": None, "user_ms": wall * 0.8, "kernel_ms": wall * 0.1, "page_faults": 1000,
            "processes": 1, "read_bytes": 50 * MIB, "write_bytes": 10 * MIB, "other_io_bytes": 0, "read_ops": 10,
            "write_ops": 5, "peak_working_set": 200 * MIB, "peak_job_commit": 250 * MIB, "cpu_ms": wall * 0.9,
            "peak_threads": 8, "stdout_bytes": 100, "output_bytes": 4096, "cache_bytes": 0,
            "samples": [(0.0, 100 * MIB, 4), (wall / 1000, 200 * MIB, 8)], **fields}


class Summarize(unittest.TestCase):
    def test_the_median_of_the_runs_that_succeeded(self):
        runs = [run(1200, first_batch_ms=300), run(1000, first_batch_ms=None), run(1100, first_batch_ms=280),
                run(50, exit_code=1, unsupported=False, first_batch_ms=1), run(1300, first_batch_ms=310)]
        got = bench.summarize(runs, items=23000)
        self.assertEqual(got["failed_runs"], 1)
        self.assertFalse(got["unsupported"])
        # 成功的四次取中间两次的平均；没有进度事件的那次不计入第一批结果
        self.assertEqual(got["median"]["wall_ms"], 1150)
        self.assertEqual(got["median"]["first_batch_ms"], 300)
        self.assertEqual(got["median"]["peak_working_set"], 200 * MIB)
        self.assertAlmostEqual(got["median"]["items_per_s"], 23000 / 1.15)
        self.assertEqual(set(got["median"]), set(bench.METRICS) | {"items_per_s"})
        # 各次运行按运行的顺序保存，不带采样；曲线取耗时居中（排在第三）的那次
        self.assertEqual([r["wall_ms"] for r in got["runs"]], [1200, 1000, 1100, 50, 1300])
        self.assertTrue(all("samples" not in r for r in got["runs"]))
        self.assertEqual(got["curve"], [[0.0, 100.0], [1.2, 200.0]])

    def test_a_command_this_version_does_not_have_is_not_a_failure(self):
        rejected = [run(30, exit_code=2, unsupported=True) for _ in range(3)]
        got = bench.summarize(rejected, items=50)
        self.assertTrue(got["unsupported"])
        self.assertEqual(got["failed_runs"], 0)
        self.assertIsNone(got["median"]["wall_ms"])
        self.assertNotIn("items_per_s", got["median"])
        self.assertEqual(got["curve"], [])

    def test_one_rejected_run_among_failures_is_a_failure(self):
        got = bench.summarize([run(30, exit_code=2, unsupported=True), run(40, exit_code=101), run(900)], None)
        self.assertFalse(got["unsupported"])
        self.assertEqual(got["failed_runs"], 2)
        self.assertEqual(got["median"]["wall_ms"], 900)
        self.assertNotIn("items_per_s", got["median"])

    def test_no_runs(self):
        got = bench.summarize([], 50)
        self.assertEqual((got["failed_runs"], got["unsupported"], got["runs"], got["curve"]), (0, False, [], []))
        self.assertTrue(all(v is None for v in got["median"].values()))


class Environment(TempDir):
    MANIFEST = {"seed": 1, "messages": 200000, "profile": {"hash": "3f2a9c", "measured": "2026-11-01"},
                "conversations": [{"username": "g1@chatroom", "kind": "group", "messages": 150000},
                                  {"username": "wxid_a", "kind": "private", "messages": 50000}]}

    def account(self, name="account", manifest=None, layout=7, **spec):
        folder = self.tmp / name
        folder.mkdir()
        # 按字节写：环境里记的是这个文件的哈希，Windows 上的文本模式会把换行改成 CRLF
        (folder / "manifest.json").write_bytes(json.dumps(manifest or self.MANIFEST, indent=1).encode())
        write_json(folder / "spec.json", {"layout": layout, **spec})
        return folder

    def env(self, account, load_seconds=90, workers=4, cpu="Test CPU @ 3.0GHz", cpus=16, memory=32 * 1024 ** 3,
            method=2):
        with mock.patch.object(bench, "cpu_name", return_value=cpu), \
                mock.patch.object(bench.os, "cpu_count", return_value=cpus), \
                mock.patch.object(bench.psutil, "virtual_memory", return_value=types.SimpleNamespace(total=memory)), \
                mock.patch.object(bench, "METHOD", method):
            return bench.environment_of(str(account), load_seconds, workers)

    def test_what_the_environment_holds(self):
        account = self.account()
        env = self.env(account)
        digest = hashlib.sha256((account / "manifest.json").read_bytes()).hexdigest()[:16]
        self.assertEqual({k: v for k, v in env.items() if k != "key"}, {
            "machine": {"cpu": "Test CPU @ 3.0GHz", "cpus": 16, "memory_gib": 32},
            "method": 2,
            "account": {"manifest": digest, "layout": 7, "seed": 1, "messages": 200000, "conversations": 2,
                        "profile": {"hash": "3f2a9c", "measured": "2026-11-01"}},
            "load": {"seconds": 90, "workers": 4},
        })

    def test_the_key_of_the_same_environment_does_not_change(self):
        env = self.env(self.account())
        self.assertEqual(env, self.env(self.account("again")))
        # 键变了，runner 就把结果放进一个新环境，从头补测；改了键的算法或内容时，这个值要跟着有意地改
        self.assertEqual(env["key"], "0f8b3b97aae6")

    def test_what_does_not_change_the_key(self):
        key = self.env(self.account())["key"]
        # spec.json 里只有生成器的布局算数；内存的几百 MiB 之差（系统保留的内存变了）四舍五入后相同
        self.assertEqual(self.env(self.account("spec", seed=9, note="x"))["key"], key)
        self.assertEqual(self.env(self.account("memory"), memory=32 * 1024 ** 3 - 300 * MIB)["key"], key)

    def test_what_changes_the_key(self):
        key = self.env(self.account())["key"]
        recalibrated = {**self.MANIFEST, "profile": {"hash": "77aa00", "measured": "2026-12-12"}}
        changed = {
            "new profile": self.env(self.account("profile", manifest=recalibrated)),
            "generator layout": self.env(self.account("layout", layout=8)),
            "load seconds": self.env(self.account("seconds"), load_seconds=60),
            "load workers": self.env(self.account("workers"), workers=8),
            "machine": self.env(self.account("cpu"), cpu="Other CPU"),
            "cpus": self.env(self.account("cpus"), cpus=8),
            "memory": self.env(self.account("more"), memory=64 * 1024 ** 3),
            "method": self.env(self.account("method"), method=3),
        }
        keys = {what: env["key"] for what, env in changed.items()}
        self.assertNotIn(key, keys.values())
        self.assertEqual(len(set(keys.values())), len(keys), keys)


class Commands(unittest.TestCase):
    MANIFEST = {"messages": 5000, "conversations": [
        {"username": "big@chatroom", "kind": "group", "messages": 3001},
        {"username": "wxid_a", "kind": "private", "messages": 40},
        {"username": "wxid_b", "kind": "private", "messages": 90},
        {"username": "small@chatroom", "kind": "group", "messages": 10},
    ]}

    def test_the_commands_of_method_2(self):
        # 测量的命令和选项属于测法：这里变了，bench.py 的 METHOD 要加一，旧结果才不会与新结果比较
        self.assertEqual(bench.METHOD, 2)
        out = os.path.join("work", "output")
        o = lambda name: os.path.join(out, name)  # noqa: E731
        big = "big@chatroom"
        self.assertEqual(bench.commands(self.MANIFEST, out, "c-1500"), [
            ("export media images", ["export", "media", "--type", "image", "--session", big, "--out", o("media")],
             None, o("media")),
            ("export messages json with images", ["export", "messages", big, "--format", "json", "--media", "image",
                                                  "--out", o("mi.json")], 3001, o("mi.json")),
            ("export messages json", ["export", "messages", big, "--format", "json", "--out", o("m.json")], 3001,
             o("m.json")),
            ("export messages chatlab", ["export", "messages", big, "--format", "chatlab", "--out",
                                         o("m.chatlab.json")], 3001, o("m.chatlab.json")),
            ("export messages excel", ["export", "messages", big, "--format", "excel", "--out", o("m.xlsx")], 3001,
             o("m.xlsx")),
            ("export messages html", ["export", "messages", big, "--format", "html", "--out", o("m.html")], 3001,
             o("m.html")),
            ("export messages txt", ["export", "messages", big, "--out", o("m.txt")], 3001, o("m.txt")),
            ("report annual", ["report", "annual", "generate"], 5000, None),
            ("analytics overall", ["analytics", "overall"], None, None),
            ("group members", ["group", "members", big, "--counts"], 3001, None),
            ("group ranking", ["group", "ranking", big], 3001, None),
            ("chat export-stats", ["chat", "export-stats", big], 3001, None),
            ("chat date-counts", ["chat", "date-counts", big], 3001, None),
            ("chat search", ["chat", "search", "the", "--limit", "200"], None, None),
            # 消息最多的私聊
            ("report dual", ["report", "dual", "generate", "--friend", "wxid_b"], 90, None),
            ("chat messages first page", ["chat", "messages", big, "--limit", "50"], 50, None),
            ("chat messages offset", ["chat", "messages", big, "--limit", "50", "--offset", "1500"], 50, None),
            ("chat messages cursor", ["chat", "messages", big, "--limit", "50", "--before", "c-1500"], 50, None),
        ])

    def test_a_version_without_cursors_has_no_cursor_page(self):
        names = [name for name, *_ in bench.commands(self.MANIFEST, "out", None)]
        self.assertNotIn("chat messages cursor", names)
        self.assertEqual(len(names), len(set(names)))

    def test_the_load_reads_routes_of_the_account(self):
        manifest = {"conversations": [{"username": "big group@chatroom", "messages": 1000},
                                      {"username": "a&b", "messages": 5}, {"username": "empty", "messages": 0}]}
        route = bench.load_routes(manifest)
        rng = random.Random(7)
        kinds = collections.Counter()
        for _ in range(4000):
            kind, path = route(rng)
            kinds[kind] += 1
            url = urllib.parse.urlsplit(path)
            query = {k: v[0] for k, v in urllib.parse.parse_qs(url.query).items()}
            self.assertTrue(url.path.startswith("/api/chat/"), path)
            if kind == "messages-any-page":
                self.assertEqual(query["session-id"], "big group@chatroom")
                self.assertTrue(0 <= int(query["offset"]) < 950, path)
            elif kind in ("messages-first-page", "date-counts"):
                # 没有消息的会话不读
                self.assertEqual(query["session-id"], "a&b")
            elif kind == "search":
                self.assertIn(query["keyword"], ["the", "ok", "好", "明天", "哈哈", "test"])
        self.assertEqual(set(kinds), {"messages-any-page", "messages-first-page", "sessions", "search", "date-counts",
                                      "contacts"})
        shares = {kind: n / 4000 for kind, n in kinds.items()}
        for kind, share in {"messages-any-page": 0.35, "messages-first-page": 0.2, "sessions": 0.15, "search": 0.1,
                            "date-counts": 0.1, "contacts": 0.1}.items():
            self.assertAlmostEqual(shares[kind], share, delta=0.03, msg=kind)


class ServeBench(TempDir):
    """`serve_bench` 由假进程代替：只看退出码和它写的文件怎样带进结果。"""

    def run_with(self, code):
        for folder in ("logs", "work"):
            (self.tmp / folder).mkdir(exist_ok=True)

        def started(args, **_):
            write_json(Path(args[args.index("--save") + 1]), {"results": {"chat messages": {"median": 3.5}}})
            return types.SimpleNamespace(returncode=code)

        out = io.StringIO()
        with mock.patch.object(bench.subprocess, "run", started), contextlib.redirect_stdout(out):
            got = bench.run_serve_bench("serve_bench", "weflow", "home", 3, str(self.tmp), "target")
        return got, out.getvalue()

    def test_a_failed_check_is_a_warning_and_keeps_the_timings(self):
        got, printed = self.run_with(1)
        self.assertEqual(got["exit_code"], 1)
        self.assertEqual(got["results"]["results"]["chat messages"]["median"], 3.5)
        self.assertIn("::warning::", printed)
        self.assertIn("serve-bench-target.txt", printed)

    def test_passed_checks_print_no_warning(self):
        got, printed = self.run_with(0)
        self.assertEqual(got["exit_code"], 0)
        self.assertNotIn("::warning::", printed)


class Helpers(TempDir):
    def test_median_leaves_out_what_was_not_measured(self):
        self.assertEqual(bench.median([3, None, 1, 2]), 2)
        self.assertEqual(bench.median([4, 1]), 2.5)
        self.assertIsNone(bench.median([None, None]))
        self.assertIsNone(bench.median([]))

    def test_dir_bytes_counts_every_file_below(self):
        (self.tmp / "a" / "b").mkdir(parents=True)
        (self.tmp / "a" / "one").write_bytes(b"x" * 10)
        (self.tmp / "a" / "b" / "two").write_bytes(b"y" * 32)
        self.assertEqual(bench.dir_bytes(self.tmp / "a"), 42)
        self.assertEqual(bench.dir_bytes(self.tmp / "missing"), 0)


if __name__ == "__main__":
    unittest.main()
