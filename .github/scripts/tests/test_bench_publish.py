"""bench-publish.py 的测试：从命令行运行，把 bench-commits.py 为一个请求写出的结果放进 gh-pages 的检出，
检查写出的结果、index.json、查看页的文件、给工作流的输出和摘要。"""
import os
import subprocess
import sys
import unittest

from common import SCRIPTS, TempDir, outputs, read_json, write_json

A, B, C = "a" * 40, "b" * 40, "c" * 40
ENV = {"key": "k1", "machine": {"cpu": "Test CPU", "cpus": 16, "memory_gib": 32}, "method": 2,
       "account": {"manifest": "0123456789abcdef", "layout": 7, "seed": 1, "messages": 200000,
                   "conversations": 300, "profile": None},
       "load": {"seconds": 90, "workers": 4}}


def result(sha, env=ENV, measured_at="2026-11-26T15:00:00+00:00", version="weflow 1.0.0"):
    return {"format": 1, "commit": sha, "version": version, "measured_at": measured_at, "only": None, "env": env,
            "quiet": {"samples": 30, "p50_pct": 1.5, "p95_pct": 4.2}, "anchor": {"commit": A}}


class Publish(TempDir):
    def setUp(self):
        super().setUp()
        self.pages, self.viewer = self.tmp / "pages", self.tmp / "viewer"
        self.viewer.mkdir()
        (self.viewer / "index.html").write_text("<!doctype html>查看页", encoding="utf-8")
        (self.viewer / "compare.mjs").write_text("export const x = 1;\n", encoding="utf-8")
        self.calls = 0

    def publish(self, run, results):
        """为一个请求写出结果文件夹，运行 bench-publish.py，返回 `(运行, 输出, 摘要)`。"""
        self.calls += 1
        folder = self.tmp / f"results-{self.calls}"
        write_json(folder / "run.json", run)
        for sha, kept in results.items():
            write_json(folder / sha / "result.json", kept)
        out, summary = self.tmp / f"outputs-{self.calls}", self.tmp / f"summary-{self.calls}"
        env = {**os.environ, "GITHUB_REPOSITORY_OWNER": "Owner", "GITHUB_REPOSITORY": "Owner/Repo"}
        done = subprocess.run([sys.executable, str(SCRIPTS / "bench-publish.py"), "--pages", str(self.pages),
                               "--results", str(folder), "--viewer", str(self.viewer), "--outputs", str(out),
                               "--summary", str(summary)], env=env, capture_output=True, text=True,
                              encoding="utf-8", check=False)
        said = summary.read_text(encoding="utf-8") if summary.exists() else None
        return done, outputs(out), said

    def index(self):
        return read_json(self.pages / "bench" / "data" / "index.json")

    def first(self):
        """第一次发布：请求恰好两个提交（base 和 head），两个都测了，锚点是 base。"""
        run = {"request": {"pair": [f"v1.0.0={A}", f"feature@bbbbbbbbbb={B}"], "release_tag": "", "pr": 12},
               "env": ENV, "anchor": A, "next": None,
               "commits": [{"ref": "v1.0.0", "sha": A, "measured": True},
                           {"ref": "feature@bbbbbbbbbb", "sha": B, "measured": True}]}
        return self.publish(run, {A: result(A), B: result(B)})

    def test_results_published_on_their_own_join_their_environment(self):
        self.first()
        # bench-commits.py 单独发布的另一个环境之前没发布的结果
        k0 = {**ENV, "key": "k0"}
        run = {"request": {"id": "pending-k0", "pending": True}, "env": k0, "anchor": C, "next": None,
               "commits": [{"ref": "v0.9.0", "sha": C, "measured": True, "reused": True}]}
        done, out, said = self.publish(run, {C: result(C, env=k0)})
        self.assertEqual((done.returncode, done.stdout, out), (0, "k0\n", {}), done.stderr)
        self.assertEqual(read_json(self.pages / "bench" / "data" / "k0" / f"{C}.json"), result(C, env=k0))
        index = self.index()
        self.assertEqual((sorted(index["envs"]), index["envs"]["k0"]["anchor"]), (["k0", "k1"], C))
        self.assertEqual(index["envs"]["k0"]["results"][C]["refs"], ["v0.9.0"])
        self.assertEqual(sorted(index["envs"]["k1"]["results"]), [A, B])

    def test_the_first_results_of_an_environment(self):
        done, out, said = self.first()
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(done.stdout, "k1\n")
        data = self.pages / "bench" / "data"
        self.assertEqual(read_json(data / "k1" / f"{B}.json"), result(B))
        entry = {"version": "weflow 1.0.0", "measured_at": "2026-11-26T15:00:00+00:00", "only": None,
                 "quiet": {"samples": 30, "p50_pct": 1.5, "p95_pct": 4.2}}
        self.assertEqual(self.index(), {"format": 1, "envs": {"k1": {
            **{k: v for k, v in ENV.items() if k != "key"},
            "results": {A: {"refs": ["v1.0.0"], **entry}, B: {"refs": ["feature@bbbbbbbbbb"], **entry}},
            "anchor": A,
        }}})
        for name in ("index.html", "compare.mjs"):
            self.assertEqual((self.pages / "bench" / name).read_bytes(), (self.viewer / name).read_bytes())
        url = "https://owner.github.io/Repo/bench/?env=k1&base=v1.0.0&head=feature%40bbbbbbbbbb"
        self.assertEqual(out, {"key": "k1", "url": url, "base": A, "head": B, "base_name": "v1.0.0",
                               "release_tag": "", "pr": "12"})
        self.assertEqual(said, "\n".join([
            "- 2 份结果推到 gh-pages，环境 `k1`；查看页：https://owner.github.io/Repo/bench/?env=k1",
            "- 和锚点的对比（在 issue、PR 和提交说明里写这个引用，会自动链接到查看页）：",
            "  - feature@bbbbbbbbbb：`BENCH-aaaaaaaaaa-bbbbbbbbbb`",
            f"- base 对 head：`BENCH-aaaaaaaaaa-bbbbbbbbbb`，查看页：{url}",
        ]) + "\n\n")

    def test_later_results_join_the_environment(self):
        self.first()
        # 再次请求 A 并强制重测，B 换了一个名称（没有重测），C 以 SHA 请求
        run = {"request": {"pair": [f"v1.0.0={A}", C], "release_tag": "v1.1.0", "pr": None},
               "env": ENV, "anchor": A, "next": None,
               "commits": [{"ref": "v1.0.0", "sha": A, "measured": True},
                           {"ref": "#12后", "sha": B, "measured": False},
                           {"ref": C, "sha": C, "measured": True}]}
        later = "2026-11-28T15:00:00+00:00"
        done, out, said = self.publish(run, {A: result(A, measured_at=later, version="weflow 1.0.1"),
                                             C: result(C, measured_at=later)})
        self.assertEqual(done.returncode, 0, done.stderr)
        results = self.index()["envs"]["k1"]["results"]
        self.assertEqual((results[A]["refs"], results[A]["measured_at"], results[A]["version"]),
                         (["v1.0.0"], later, "weflow 1.0.1"))
        self.assertEqual(read_json(self.pages / "bench" / "data" / "k1" / f"{A}.json")["version"], "weflow 1.0.1")
        self.assertEqual((results[B]["refs"], results[B]["measured_at"]),
                         (["feature@bbbbbbbbbb", "#12后"], "2026-11-26T15:00:00+00:00"))
        self.assertEqual(results[C]["refs"], [])
        self.assertEqual(self.index()["envs"]["k1"]["anchor"], A)
        # base 这次没有测，环境里有它的结果，照样比较；以 SHA 请求的提交在地址里写 SHA 的开头
        url = "https://owner.github.io/Repo/bench/?env=k1&base=v1.0.0&head=cccccccccccc"
        self.assertEqual(out, {"key": "k1", "url": url, "base": A, "head": C, "base_name": "v1.0.0",
                               "release_tag": "v1.1.0", "pr": ""})
        self.assertIn(f"  - {C}：`BENCH-aaaaaaaaaa-cccccccccc`", said)
        self.assertNotIn("BENCH-aaaaaaaaaa-aaaaaaaaaa", said)

    def test_a_result_of_another_environment_is_refused(self):
        run = {"request": {"pair": None}, "env": ENV, "anchor": A, "next": None,
               "commits": [{"ref": "v1.0.0", "sha": A, "measured": True}]}
        done, out, _ = self.publish(run, {A: result(A, env={**ENV, "key": "k2"})})
        self.assertEqual(done.returncode, 1)
        self.assertIn(f"{A}: measured in k2, not k1", done.stderr)
        # 工作流拿不到任何输出，index.json 也没有写
        self.assertEqual(out, {})
        self.assertFalse((self.pages / "bench" / "data" / "index.json").exists())

    def test_an_environment_with_every_commit_postponed_is_not_listed_yet(self):
        run = {"request": {"pair": [A, B]}, "env": {**ENV, "key": "k3"}, "anchor": None,
               "next": {"commits": f"{A},{B}", "force": False},
               "commits": [{"ref": A, "sha": A, "measured": False, "postponed": True},
                           {"ref": B, "sha": B, "measured": False, "postponed": True}]}
        done, out, said = self.publish(run, {})
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(self.index(), {"format": 1, "envs": {}})
        self.assertEqual(out, {})
        self.assertEqual(said, "- 0 份结果推到 gh-pages，环境 `k3`；"
                               "查看页：https://owner.github.io/Repo/bench/?env=k3\n"
                               "- 2 个提交留在队列里，下一个夜间时段再测\n\n")


if __name__ == "__main__":
    unittest.main()
