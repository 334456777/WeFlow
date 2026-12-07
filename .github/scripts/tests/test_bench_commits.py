"""bench-commits.py 的测试：一个请求里每个提交测不测、怎样测（`Run.request`），没发布的结果（pending/）、
补测清单、要保留的东西，以及写给请求者的运行情况。

提交在测试自己的 git 仓库里解析；编译（`build`）和测量（`bench.py measure`）换成替身：编译记下提交，
测量按传给它的参数写出一份 result.json。这样不需要 runner、Rust 或基准账号。"""
import argparse
import contextlib
import io
import os
import subprocess
import unittest
from pathlib import Path
from unittest import mock

from common import Repo, TempDir, class_tmp, load, read_json, write_json

bench_commits = load("bench-commits.py")
bench_queue = load("bench_queue.py")
ENV = {"key": "k1", "machine": {"cpu": "Test CPU", "cpus": 16, "memory_gib": 32}, "method": 2,
       "account": {"manifest": "0123456789abcdef", "layout": 7, "seed": 1, "messages": 200000,
                   "conversations": 300, "profile": {"hash": "3f2a9c", "measured": "2026-11-01"}},
       "load": {"seconds": 90, "workers": 4}}


def ask(commits, **fields):
    """队列里的一个请求，选项是默认的。"""
    return {"id": "r1", "run": "https://github.com/owner/repo/actions/runs/1", "commits": commits,
            **bench_queue.OPTIONS, "force": False, "release_tag": "", "pr": None, **fields}


def result(sha, env=ENV, anchor=None, **fields):
    """bench.py 为一个提交写出的 result.json。"""
    return {"format": 1, "commit": sha, "ref": None, "version": "weflow 1.0.0", "binary_bytes": 9 * 1024 * 1024,
            "measured_at": "2026-11-26T15:00:00+00:00", "runs": 5, "only": None, "env": env,
            "quiet": {"samples": 30, "p50_pct": 1.5, "p95_pct": 4.2},
            "commands": {"chat search": {"failed_runs": 0, "unsupported": False},
                         "export messages html": {"failed_runs": 2, "unsupported": False},
                         "chat messages cursor": {"failed_runs": 0, "unsupported": True}},
            "load": {"requests": 100}, "anchor": {"commit": anchor or sha}, **fields}


class Helpers(TempDir):
    def test_minutes_for_people(self):
        cases = {None: "-", 0: "不到 1 分钟", 59.9: "不到 1 分钟", 60: "1 分钟", 89: "1 分钟", 91: "2 分钟",
                 3599: "1 小时 0 分钟", 3661: "1 小时 1 分钟", 7199: "2 小时 0 分钟"}
        for seconds, said in cases.items():
            self.assertEqual(bench_commits.minutes(seconds), said, seconds)

    def test_whether_the_sustained_load_ran(self):
        self.assertEqual(bench_commits.load_outcome({"load": {"requests": 10}}), "有")
        # 这个版本的 serve 还不认识测量用的参数（命令行由 clap 拒绝）
        too_old = "weflow serve exited (2) before it listened: error: unexpected argument '--api-only' found"
        self.assertEqual(bench_commits.load_outcome({"load_failed": too_old}), "还没有")
        self.assertEqual(bench_commits.load_outcome({"load_failed": "weflow serve exited (1) before it listened"}),
                         "没跑成")
        self.assertEqual(bench_commits.load_outcome({}), "没跑成")

    def test_the_channel_of_a_checkout(self):
        (self.tmp / "rust-toolchain.toml").write_text(
            '[toolchain]\nchannel = "1.95.0"\ncomponents = ["clippy"]\n', encoding="utf-8")
        self.assertEqual(bench_commits.channel_of(self.tmp), "1.95.0")
        (self.tmp / "rust-toolchain.toml").write_text("[toolchain]\nprofile = \"minimal\"\n", encoding="utf-8")
        self.assertIsNone(bench_commits.channel_of(self.tmp))
        self.assertIsNone(bench_commits.channel_of(self.tmp / "older"))

    def test_used_toolchains_are_noted_for_the_clean_up(self):
        with mock.patch.object(bench_commits.time, "time", return_value=1767225600.7):
            bench_commits.note_toolchain(self.tmp, "1.95.0")
            bench_commits.note_toolchain(self.tmp, None)
            bench_commits.note_toolchain(self.tmp, "1.90.0")
        self.assertEqual((self.tmp / "toolchains-used.txt").read_text(encoding="utf-8"),
                         "1.95.0 1767225600\n1.90.0 1767225600\n")

    def test_the_clean_up_keeps_the_anchors_and_the_accounts_that_were_used(self):
        for d in ("bin/" + "a" * 40, "bin/" + "b" * 40, "bin/" + "c" * 40, "accounts/s1-g200000-c300",
                  "accounts/s2-g1000-c10", "accounts/s3-g10-c1"):
            (self.tmp / d).mkdir(parents=True)
            (self.tmp / d / "kept.txt").write_text("x", encoding="utf-8")
        bench_commits.clean_up(str(self.tmp), {"a" * 40, None}, {"s2-g1000-c10"})
        self.assertEqual(sorted(os.listdir(self.tmp / "bin")), ["a" * 40])
        # 默认大小的账号不论这次用没用都保留
        self.assertEqual(sorted(os.listdir(self.tmp / "accounts")), ["s1-g200000-c300", "s2-g1000-c10"])
        bench_commits.clean_up(str(self.tmp / "nothing-yet"), set(), set())


class Pending(TempDir):
    def test_only_results_not_yet_on_gh_pages_are_kept(self):
        pending = self.tmp / "pending"
        write_json(pending / "k1" / ("a" * 40) / "result.json", result("a" * 40))
        write_json(pending / "k1" / ("b" * 40) / "result.json", result("b" * 40))
        # 放错了文件夹的结果按它自己记的环境归类
        write_json(pending / "k0" / ("c" * 40) / "result.json", result("c" * 40))
        # 中断时没写完的文件夹
        (pending / "k1" / ("d" * 40)).mkdir()
        (pending / "empty").mkdir()
        index = {"envs": {"k1": {"results": {"b" * 40: {}}}}}
        got = bench_commits.load_pending(str(pending), index)
        self.assertEqual(sorted(got), ["k1"])
        self.assertEqual(sorted(got["k1"]), ["a" * 40, "c" * 40])
        folder, kept = got["k1"]["c" * 40]
        self.assertEqual((Path(folder), kept["commit"]), (pending / "k0" / ("c" * 40), "c" * 40))
        # gh-pages 上已有的和没写完的删掉，空的环境文件夹也删掉
        self.assertFalse((pending / "k1" / ("b" * 40)).exists())
        self.assertFalse((pending / "k1" / ("d" * 40)).exists())
        self.assertFalse((pending / "empty").exists())

    def test_the_folder_is_made_when_there_is_none(self):
        self.assertEqual(bench_commits.load_pending(str(self.tmp / "pending"), {}), {})
        self.assertTrue((self.tmp / "pending").is_dir())


def summary_run(out):
    """`request_summary` 读的 run.json：每种结果各一个提交。"""
    measured = "1" * 40
    write_json(out / measured / "result.json", result(measured))
    commits = [
        {"ref": "v1.1.0", "sha": measured, "measured": True, "build_s": 400, "measure_s": 1900},
        {"ref": "v1.0.0", "sha": "2" * 40, "measured": False},
        {"ref": "#12前", "sha": "3" * 40, "measured": True, "reused": True},
        {"ref": "broken", "sha": "4" * 40, "measured": False, "failed": "build", "build_s": 30},
        {"ref": "stopped", "sha": "5" * 40, "measured": False, "failed": "measure", "build_s": 100, "measure_s": 20},
        {"ref": "again", "sha": measured, "measured": False, "same_as": "v1.1.0"},
        {"ref": "6" * 40, "sha": "6" * 40, "measured": False, "postponed": True},
    ]
    return {"request": ask("…"), "env": ENV, "anchor": "2" * 40, "new_anchor": False, "continued": True,
            "commits": commits, "next": {"commits": "6" * 40, "force": False}}


class Summary(TempDir):
    def summary(self, run, elapsed=4000):
        with contextlib.redirect_stdout(io.StringIO()) as printed:
            bench_commits.request_summary(run, str(self.tmp), elapsed)
        text = (self.tmp / "summary.md").read_text(encoding="utf-8")
        self.assertEqual(printed.getvalue(), text + "\n")
        return text.splitlines()

    def test_a_line_for_each_kind_of_outcome(self):
        lines = self.summary(summary_run(self.tmp))
        self.assertEqual(lines[:8], [
            "### 请求：https://github.com/owner/repo/actions/runs/1",
            "",
            "- 环境 `k1`：Test CPU，16 个逻辑 CPU，32 GiB 内存；测法版本 2",
            "- 基准账号：种子 1，200,000 条消息，300 个会话，profile `3f2a9c`（测于 2026-11-01）",
            "- 锚点 `2222222222`（沿用这个环境原有的锚点）",
            "- 7 个提交：测完 1，已测过 1，沿用 1，编译失败 1，测量中断 1，重复 1，延后 1；用时 1 小时 7 分钟",
            "- 夜间时段已过，1 个提交留在队列里，下一个夜间时段再测",
            "",
        ])
        self.assertEqual(lines[10:], [
            "| v1.1.0 | `1111111111` | 测完 | 7 分钟 | 32 分钟 | 1.5% / 4.2% | 3 | 1 | 2 | 有 |",
            "| v1.0.0 | `2222222222` | 已测过，跳过 | - | - | - | - | - | - | - |",
            "| #12前 | `3333333333` | 沿用之前测完、没发布的结果 | - | - | - | - | - | - | - |",
            "| broken | `4444444444` | 编译失败，跳过 | 不到 1 分钟 | - | - | - | - | - | - |",
            "| stopped | `5555555555` | 测量中断，跳过 | 2 分钟 | 不到 1 分钟 | - | - | - | - | - |",
            "| again | `1111111111` | 与前面同名提交相同，一并记名 | - | - | - | - | - | - | - |",
            # 用 SHA 请求的提交只显示 SHA 的开头
            "| 6666666666 | `6666666666` | 夜间时段已过，留到下一次 | - | - | - | - | - | - | - |",
        ])

    def test_the_heading_says_what_a_backfill_measures(self):
        run = summary_run(self.tmp)
        cases = [({"release_tag": "v2.1.0"}, True, "### 补测：新环境 `k1`，v2.1.0 的发布说明（接着之前已有的结果）"),
                 ({"pr": 12}, False, "### 补测：新环境 `k1`，#12（第一批结果）"),
                 ({}, False, "### 补测：新环境 `k1`，正式版（第一批结果）")]
        for fields, continued, heading in cases:
            run.update(request={**ask("…", **fields), "backfill": True}, continued=continued)
            self.assertEqual(self.summary(run)[0], heading)

    def test_an_environment_without_anchor_or_profile(self):
        run = summary_run(self.tmp)
        run.update(anchor=None, env={**ENV, "account": {**ENV["account"], "profile": None}}, commits=[])
        lines = self.summary(run)
        self.assertIn("- 基准账号：种子 1，200,000 条消息，300 个会话，默认 profile", lines)
        self.assertIn("- 锚点：这个环境还没有，由之后第一个测量的提交担任", lines)
        run.update(anchor="2" * 40, new_anchor=True)
        self.assertIn("- 锚点 `2222222222`（这个环境的第一个提交，这次新成为锚点）", self.summary(run))


class Measure(TempDir):
    """`Run.request` 测一个请求：哪些提交编译、测量，用的锚点是哪个，run.json 记下了什么。"""

    @classmethod
    def setUpClass(cls):
        cls.repo = Repo(class_tmp(cls) / "repo")
        cls.v1 = cls.repo.commit("1.0.0")
        cls.repo.tag("v1.0.0")
        cls.v2 = cls.repo.commit("1.1.0")
        cls.repo.tag("v1.1.0")
        cls.head = cls.repo.commit("main 上的提交")

    def setUp(self):
        super().setUp()
        self.enterContext(self.repo.inside())
        self.bench_dir, self.out = self.tmp / "bench", self.tmp / "out"
        self.built, self.measured = [], []
        self.broken, self.failing = set(), set()
        self.night, self.night_ends_after = True, None
        self.enterContext(mock.patch.object(bench_commits, "build", self.build))
        self.enterContext(mock.patch.object(bench_commits, "at_night", lambda: self.night))
        self.enterContext(mock.patch.object(bench_commits.Run, "account",
                                            lambda run, req: (str(self.tmp / "account"), ENV)))
        real = subprocess.run

        def run(argv, *args, **kwargs):
            if len(argv) > 1 and os.path.basename(str(argv[1])) == "bench.py":
                return self.measure(argv)
            return real(argv, *args, **kwargs)

        self.enterContext(mock.patch.object(subprocess, "run", run))
        self.enterContext(contextlib.redirect_stdout(io.StringIO()))

    def build(self, sha, bench_dir):
        self.built.append(sha)
        if sha in self.broken:
            raise subprocess.CalledProcessError(101, ["cargo", "build"])
        kept = os.path.join(bench_dir, "bin", sha)
        return os.path.join(kept, "weflow.exe"), os.path.join(kept, "weflow-alloc.exe")

    def measure(self, argv):
        """`bench.py measure` 的替身：记下参数，按 `--out` 写出结果。"""
        flags = dict(zip(argv[3::2], argv[4::2]))
        self.assertEqual(argv[2], "measure")
        self.measured.append(flags)
        if flags["--commit"] in self.failing:
            return subprocess.CompletedProcess(argv, 3)
        write_json(Path(flags["--out"]) / "result.json",
                   result(flags["--commit"], anchor=flags.get("--anchor-commit"), ref=flags["--ref"]))
        if self.night_ends_after == flags["--commit"]:
            self.night = False
        return subprocess.CompletedProcess(argv, 0)

    def runner(self, index=None, night=True):
        args = argparse.Namespace(bench_dir=str(self.bench_dir), tools=str(self.tmp / "tools"), out=str(self.out),
                                  night=night, backfill=False, load_workers=4)
        return bench_commits.Run(args, index or {})

    def request(self, run, req, i=0):
        run.request(req, str(self.out / str(i)))
        return read_json(self.out / str(i) / "run.json")

    def held(self, results, anchor=None):
        """index.json：环境 k1 已有的结果。"""
        return {"envs": {"k1": {"anchor": anchor or self.v1,
                                "results": {sha: {"refs": [], "only": only} for sha, only in results.items()}}}}

    def test_the_first_commit_of_a_new_environment_becomes_its_anchor(self):
        done = self.request(self.runner(), ask("v1.0.0,v1.1.0"))
        self.assertEqual((done["anchor"], done["new_anchor"], done["continued"], done["next"]),
                         (self.v1, True, False, None))
        self.assertEqual([(c["ref"], c["sha"], c["measured"]) for c in done["commits"]],
                         [("v1.0.0", self.v1, True), ("v1.1.0", self.v2, True)])
        self.assertTrue(all(c["build_s"] >= 0 and c["measure_s"] >= 0 for c in done["commits"]))
        # 锚点先编译一次，交替测量时用它；锚点自己不与自己交替
        self.assertEqual(self.built, [self.v1, self.v1, self.v2])
        anchor_exe = os.path.join(str(self.bench_dir), "bin", self.v1, "weflow.exe")
        first, second = self.measured
        self.assertNotIn("--anchor", first)
        self.assertEqual((first["--commit"], first["--ref"], first["--runs"], first["--load-seconds"],
                          first["--load-workers"]), (self.v1, "v1.0.0", "5", "90", "4"))
        self.assertEqual((second["--commit"], second["--anchor"], second["--anchor-commit"]),
                         (self.v2, anchor_exe, self.v1))
        self.assertEqual(second["--anchor-alloc"], anchor_exe.replace("weflow.exe", "weflow-alloc.exe"))
        self.assertEqual(second["--account"], str(self.tmp / "account"))
        # 每份结果另存一份，直到 gh-pages 上有了它
        for sha in (self.v1, self.v2):
            self.assertEqual(read_json(self.bench_dir / "pending" / "k1" / sha / "result.json")["commit"], sha)
            self.assertTrue((self.out / "0" / sha / "result.json").exists())

    def test_what_the_environment_holds_is_not_measured_again(self):
        run = self.runner(self.held({self.v1: None, self.v2: "load"}))
        done = self.request(run, ask("v1.0.0,v1.1.0,HEAD,again=v1.1.0"))
        said = {c["ref"]: c for c in done["commits"]}
        self.assertFalse(said["v1.0.0"]["measured"])
        # 只测了 `only` 部分的结果由完整的请求重测
        self.assertTrue(said["v1.1.0"]["measured"])
        self.assertTrue(said["HEAD"]["measured"])
        self.assertEqual((said["again"]["measured"], said["again"]["same_as"]), (False, "v1.1.0"))
        self.assertEqual((done["anchor"], done["new_anchor"], done["continued"]), (self.v1, False, True))
        self.assertEqual(self.built, [self.v1, self.v2, self.head])
        self.assertEqual([m["--commit"] for m in self.measured], [self.v2, self.head])
        self.assertTrue(all(m["--anchor-commit"] == self.v1 for m in self.measured))
        summary = (self.out / "0" / "summary.md").read_text(encoding="utf-8")
        self.assertIn("4 个提交：测完 2，已测过 1，沿用 0，编译失败 0，测量中断 0，重复 1，延后 0", summary)

    def test_force_measures_again_and_a_lone_anchor_runs_without_a_partner(self):
        done = self.request(self.runner(self.held({self.v1: None})), ask("v1.0.0", force=True, only="load"))
        self.assertTrue(done["commits"][0]["measured"])
        self.assertEqual(self.built, [self.v1])
        (flags,) = self.measured
        self.assertNotIn("--anchor", flags)
        self.assertEqual(flags["--only"], "load")

    def test_results_kept_from_an_unpublished_run_are_used_and_published_once(self):
        pending = self.bench_dir / "pending" / "k1"
        write_json(pending / self.v2 / "result.json", result(self.v2, anchor=self.v1))
        write_json(pending / ("e" * 40) / "result.json", result("e" * 40, anchor=self.v1, ref="#9后"))
        run = self.runner(self.held({self.v1: None}))
        done = self.request(run, ask("v1.0.0,v1.1.0"))
        said = {c["sha"]: c for c in done["commits"]}
        self.assertEqual(said[self.v2], {"ref": "v1.1.0", "sha": self.v2, "measured": True, "reused": True})
        # 没有请求测的待发布结果跟着这个环境的第一个请求一起发布
        self.assertEqual(said["e" * 40], {"ref": "#9后", "sha": "e" * 40, "measured": True, "reused": True})
        self.assertEqual((self.built, self.measured), ([], []))
        self.assertEqual(read_json(self.out / "0" / ("e" * 40) / "result.json")["commit"], "e" * 40)
        again = self.request(run, ask("v1.0.0", id="r2"), i=1)
        self.assertEqual([c["sha"] for c in again["commits"]], [self.v1])

    def test_an_environment_with_only_pending_results_takes_their_anchor(self):
        write_json(self.bench_dir / "pending" / "k1" / self.v1 / "result.json", result(self.v1))
        done = self.request(self.runner(), ask("v1.1.0"))
        self.assertEqual((done["anchor"], done["new_anchor"], done["continued"]), (self.v1, False, True))
        self.assertEqual([m["--anchor-commit"] for m in self.measured], [self.v1])

    def test_what_is_left_when_the_night_ends_is_postponed(self):
        self.night_ends_after = self.v1
        done = self.request(self.runner(), ask("v1.0.0,v1.1.0,HEAD"))
        said = {c["ref"]: c for c in done["commits"]}
        self.assertTrue(said["v1.0.0"]["measured"])
        self.assertTrue(said["v1.1.0"]["postponed"] and said["HEAD"]["postponed"])
        # 下一次请求全部提交：测完的到时已有结果，两个提交仍是 base 和 head
        self.assertEqual(done["next"], {"commits": f"v1.0.0={self.v1},v1.1.0={self.v2},{self.head}",
                                        "force": False})
        self.assertEqual(done["anchor"], self.v1)
        self.assertIn("- 夜间时段已过，2 个提交留在队列里，下一个夜间时段再测",
                      (self.out / "0" / "summary.md").read_text(encoding="utf-8"))

    def test_a_forced_request_postponed_asks_only_for_what_is_left(self):
        self.night_ends_after = self.v1
        done = self.request(self.runner(), ask("v1.0.0,v1.1.0,HEAD", force=True))
        self.assertEqual(done["next"], {"commits": f"v1.1.0={self.v2},{self.head}", "force": True})

    def test_a_new_anchor_that_is_postponed_is_no_anchor(self):
        self.night = False
        done = self.request(self.runner(), ask("v1.0.0,v1.1.0"))
        self.assertEqual((done["anchor"], done["new_anchor"]), (None, False))
        self.assertTrue(all(c.get("postponed") for c in done["commits"]))
        self.assertEqual((self.built, self.measured), ([], []))

    def test_outside_the_night_only_a_night_run_stops(self):
        self.night = False
        done = self.request(self.runner(night=False), ask("v1.0.0"))
        self.assertTrue(done["commits"][0]["measured"])
        self.assertIsNone(done["next"])

    def test_a_commit_that_does_not_build_or_measure_is_left_out(self):
        self.broken.add(self.v2)
        self.failing.add(self.head)
        done = self.request(self.runner(self.held({self.v1: None})), ask("v1.1.0,HEAD"))
        said = {c["ref"]: c for c in done["commits"]}
        self.assertEqual((said["v1.1.0"]["measured"], said["v1.1.0"]["failed"]), (False, "build"))
        self.assertEqual((said["HEAD"]["measured"], said["HEAD"]["failed"]), (False, "measure"))
        # 没有结果要等发布
        self.assertFalse((self.bench_dir / "pending" / "k1").exists())

    def test_an_anchor_that_does_not_build_or_measure_stops_the_run(self):
        self.broken.add(self.v1)
        with self.assertRaises(subprocess.CalledProcessError):
            self.request(self.runner(), ask("v1.0.0,v1.1.0"))
        self.broken.clear()
        self.failing.add(self.v1)
        with self.assertRaises(SystemExit) as stop:
            self.request(self.runner(), ask("v1.0.0,v1.1.0"), i=1)
        self.assertEqual(str(stop.exception), f"the anchor {self.v1[:10]} could not be measured (3)")

    def test_a_finished_backfill_request_leaves_its_list(self):
        notes = self.bench_dir / "backfill"
        first = {**ask("v1.0.0", id="backfill-k1-1"), "backfill": True}
        second = {**ask("v1.1.0", id="backfill-k1-2"), "backfill": True}
        write_json(notes / "backfill-k1.json", [first, second])
        run = self.runner()
        self.request(run, first)
        self.assertEqual([r["id"] for r in read_json(notes / "backfill-k1.json")], ["backfill-k1-2"])
        self.assertFalse((notes / "finished.txt").exists())
        self.request(run, second, i=1)
        self.assertFalse((notes / "backfill-k1.json").exists())
        # 清单测完，k1 的补测就测完了
        self.assertEqual(self.finished(), ["k1"])

    def finished(self):
        return (self.bench_dir / "backfill" / "finished.txt").read_text(encoding="utf-8").split()

    def lists(self, *outcomes):
        """`backfill_requests` 的替身：依次返回 `outcomes` 里的清单或抛出其中的异常，记下每次的参数。"""
        asked, left = [], list(outcomes)

        def listed(index, key, finished, queued=()):
            asked.append((key, set(finished), set(queued)))
            got = left.pop(0)
            if isinstance(got, Exception):
                raise got
            return got

        self.enterContext(mock.patch.object(bench_commits, "backfill_requests", listed))
        return asked

    def test_an_environment_left_with_its_backfill_unfinished_is_not_the_previous_one(self):
        notes = self.bench_dir / "backfill"
        # k0 的补测还没测完就换成了 k1
        write_json(notes / "backfill-k0.json", [{**ask("v1.1.0", id="backfill-k0-3"), "backfill": True}])
        (notes / "finished.txt").write_text("kold\n", encoding="utf-8")
        index = {"envs": {"k0": {"anchor": self.v2, "results": {self.v2: {"refs": ["v1.1.0"], "only": None}}}}}
        asked = self.lists([{"commits": "v1.0.0"}])
        first = self.runner(index).backfill({9})
        # 下一晚接着测 k1 自己的清单，不再列出
        again = self.runner(index).backfill(set())
        # k0 已有的结果照常保留在 gh-pages 上，只是它的补测没测完，列出清单时不以它为上一个环境
        self.assertEqual(asked, [("k1", {"kold"}, {9})])
        self.assertEqual([(r["id"], r["commits"], r["backfill"]) for r in first],
                         [("backfill-k1-1", f"v1.0.0={self.v1}", True)])
        self.assertEqual(again, first)
        self.assertEqual(sorted(p.name for p in notes.iterdir()), ["backfill-k1.json", "finished.txt"])
        self.assertEqual(self.finished(), ["kold"])

    def test_an_environment_holding_results_is_backfilled_until_its_list_is_measured(self):
        (self.bench_dir / "backfill").mkdir(parents=True)
        (self.bench_dir / "backfill" / "finished.txt").write_text("k0\n", encoding="utf-8")
        # k1 已有结果，但还没有补测过：补测之前有过一次立即测量
        index = self.held({self.v2: None}, anchor=self.v2)
        asked = self.lists([{"commits": "v1.0.0"}])
        run = self.runner(index)
        first = run.backfill(set())
        self.assertEqual(asked, [("k1", {"k0"}, set())])
        self.request(run, first[0])
        self.assertEqual(self.finished(), ["k0", "k1"])
        # 补测测完以后不再列出
        self.assertEqual(self.runner(index).backfill(set()), [])
        self.assertEqual(len(asked), 1)

    def test_a_backfill_that_could_not_be_listed_is_listed_on_a_later_night(self):
        (self.bench_dir / "backfill").mkdir(parents=True)
        (self.bench_dir / "backfill" / "finished.txt").write_text("k0\n", encoding="utf-8")
        self.out.mkdir()
        asked = self.lists(OSError("API 连不上"), [{"commits": "v1.0.0"}])
        self.assertEqual(self.runner().backfill(set()), [])
        self.assertTrue((self.out / "backfill-unlisted").exists())
        # 当晚队列里的请求照常在 k1 里测完；下一次仍然列出 k1 的清单
        first = self.runner(self.held({self.v2: None}, anchor=self.v2)).backfill(set())
        self.assertEqual([r["id"] for r in first], ["backfill-k1-1"])
        self.assertEqual(asked, [("k1", {"k0"}, set())] * 2)
        self.assertEqual(self.finished(), ["k0"])

    def test_without_a_record_the_environments_on_gh_pages_count_as_finished(self):
        notes = self.bench_dir / "backfill"
        write_json(notes / "backfill-k0.json", [{**ask("v1.1.0", id="backfill-k0-3"), "backfill": True}])
        index = {"envs": {"ka": {"results": {self.v1: {"refs": ["v1.0.0"], "only": None}}},
                          "k0": {"results": {self.v2: {"refs": ["v1.1.0"], "only": None}}},
                          "kz": {"results": {}}}}
        asked = self.lists([{"commits": "v1.0.0"}])
        self.runner(index).backfill(set())
        # 有结果的 ka 算测完；k0 还留着清单，kz 没有结果
        self.assertEqual(asked, [("k1", {"ka"}, set())])
        self.assertEqual(self.finished(), ["ka"])

    def test_unpublished_results_of_an_environment_without_a_request_are_published_on_their_own(self):
        old, own = "e" * 40, "f" * 40
        # 换环境之前没能发布的 k0 的结果，以及 k1 自己没发布的结果
        write_json(self.bench_dir / "pending" / "k0" / old / "result.json",
                   result(old, env={**ENV, "key": "k0"}, ref="v0.9.0"))
        write_json(self.bench_dir / "pending" / "k1" / own / "result.json", result(own))
        run = self.runner()
        first = self.request(run, ask("v1.0.0"))
        self.assertEqual(self.measured[-1]["--anchor-commit"], own)
        self.assertEqual([c["sha"] for c in first["commits"] if c.get("reused")], [own])
        self.assertEqual(run.publish_pending(str(self.out), 1), 1)
        alone = read_json(self.out / "1" / "run.json")
        self.assertEqual((alone["request"], alone["env"]["key"], alone["anchor"], alone["next"]),
                         ({"id": "pending-k0", "pending": True}, "k0", old, None))
        self.assertEqual(alone["commits"], [{"ref": "v0.9.0", "sha": old, "measured": True, "reused": True}])
        self.assertEqual(read_json(self.out / "1" / old / "result.json")["commit"], old)
        self.assertEqual((self.out / "1" / "summary.md").read_text(encoding="utf-8").splitlines()[0],
                         "### 之前没发布的结果：环境 `k0`")
        # 已经带上的不再写第二次
        self.assertEqual(run.publish_pending(str(self.out), 2), 0)
        self.assertFalse((self.out / "2").exists())


if __name__ == "__main__":
    unittest.main()
