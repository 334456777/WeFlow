"""bench_queue.py 的测试：夜间时段、提交的解析、请求的比较、新环境的补测清单（#1254）、
夜间运行排进队列的带 `bench` 标签的 PR，以及 queue 作业的 `plan` 和 publish 作业的 `done` 怎样改 gh-pages 上的队列。

提交在测试自己的 git 仓库里解析；GitHub 的 API 换成按测试的数据回答的替身，不联网。
"""
import argparse
import contextlib
import datetime
import io
import json
import os
import unittest
from unittest import mock

from common import Repo, TempDir, class_tmp, load, module_tmp, outputs, read_json, write_json

bench_queue = load("bench_queue.py")
JST = bench_queue.JST
UTC = datetime.timezone.utc
# bench.yml 通过环境变量传给 `plan` 的值；测试开始前清掉，免得读到运行测试的环境里的同名变量
ASKED = ("COMMITS", "RUNS", "SEED", "GROUP_MESSAGES", "CONVERSATIONS", "LOAD_SECONDS", "ONLY", "FORCE",
         "RELEASE_TAG", "PR", "OTHER_BRANCH")


def jst(*fields):
    return datetime.datetime(*fields, tzinfo=JST)


def clock(now):
    """让 bench_queue 的「现在」是 `now`。"""
    at_night, night_began = bench_queue.at_night, bench_queue.night_began
    return mock.patch.multiple(bench_queue, at_night=lambda t=None: at_night(t or now),
                               night_began=lambda t=None: night_began(t or now))


def answering(routes):
    """`api` 的替身：按路径从 `routes` 里取回答，回答是异常时抛出它；问了没有准备的路径时测试失败。"""
    def api(path):
        if path not in routes:
            raise AssertionError(f"unexpected API call {path}")
        answer = routes[path]
        if isinstance(answer, Exception):
            raise answer
        return json.loads(json.dumps(answer))
    return mock.patch.object(bench_queue, "api", api)


class Night(unittest.TestCase):
    # 2026-11-27 是周五

    def test_the_night_runs_from_23_30_to_05_00_in_japan(self):
        cases = {jst(2026, 11, 25, 23, 29, 59): False, jst(2026, 11, 25, 23, 30): True, jst(2026, 11, 26, 0, 0): True,
                 jst(2026, 11, 26, 4, 59, 59): True, jst(2026, 11, 26, 5, 0): False, jst(2026, 11, 26, 12, 0): False}
        for now, night in cases.items():
            self.assertEqual(bench_queue.at_night(now), night, now)

    def test_a_time_in_another_zone_is_read_in_japan_time(self):
        self.assertTrue(bench_queue.at_night(datetime.datetime(2026, 11, 25, 14, 30, tzinfo=UTC)))
        self.assertFalse(bench_queue.at_night(datetime.datetime(2026, 11, 25, 14, 29, tzinfo=UTC)))
        self.assertTrue(bench_queue.at_night(datetime.datetime(2026, 11, 25, 19, 59, tzinfo=UTC)))
        self.assertFalse(bench_queue.at_night(datetime.datetime(2026, 11, 25, 20, 0, tzinfo=UTC)))
        # 日本已过午夜、UTC 还是前一天的 16:00：夜间从 11-25 开始
        self.assertEqual(bench_queue.night_began(datetime.datetime(2026, 11, 25, 16, 0, tzinfo=UTC)),
                         datetime.date(2026, 11, 25))

    def test_a_night_belongs_to_the_day_it_began(self):
        self.assertEqual(bench_queue.night_began(jst(2026, 11, 25, 23, 45)), datetime.date(2026, 11, 25))
        self.assertEqual(bench_queue.night_began(jst(2026, 11, 26, 2, 0)), datetime.date(2026, 11, 25))
        self.assertEqual(bench_queue.night_began(jst(2026, 11, 26, 4, 59, 59)), datetime.date(2026, 11, 25))
        # 夜间结束以后是当天：当天 23:30 开始的那个夜间
        self.assertEqual(bench_queue.night_began(jst(2026, 11, 26, 5, 0)), datetime.date(2026, 11, 26))
        self.assertEqual(bench_queue.night_began(jst(2027, 1, 1, 3, 0)), datetime.date(2026, 12, 31))

    def test_every_moment_of_a_week_is_at_night_exactly_inside_the_night_it_belongs_to(self):
        start = jst(2026, 11, 23, 0, 0)
        for minutes in range(0, 7 * 24 * 60, 7):
            now = start + datetime.timedelta(minutes=minutes)
            began = datetime.datetime.combine(bench_queue.night_began(now), datetime.time(23, 30), tzinfo=JST)
            inside = began <= now < began + datetime.timedelta(hours=5, minutes=30)
            self.assertEqual(bench_queue.at_night(now), inside, now)
            # 白天的「现在」总在它所属的夜间开始之前
            self.assertTrue(inside or now < began, now)

    def test_the_calibration_night_begins_on_friday(self):
        self.assertEqual(datetime.date(2026, 11, 27).weekday(), 4)
        # #605 的校准在周五 02:40 运行，之后的夜间从周五 23:30 到周六 05:00
        self.assertTrue(bench_queue.calibration_night(jst(2026, 11, 27, 23, 30)))
        self.assertTrue(bench_queue.calibration_night(jst(2026, 11, 28, 4, 59)))
        self.assertFalse(bench_queue.calibration_night(jst(2026, 11, 28, 5, 0)))
        self.assertFalse(bench_queue.calibration_night(jst(2026, 11, 28, 23, 30)))
        # 周五凌晨还在周四开始的夜间里，那时校准还没运行
        self.assertFalse(bench_queue.calibration_night(jst(2026, 11, 27, 2, 0)))
        self.assertFalse(bench_queue.calibration_night(jst(2026, 11, 26, 23, 30)))


class Commits(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.repo = Repo(class_tmp(cls) / "repo")
        cls.first = cls.repo.commit("第一个提交")
        cls.repo.tag("v1.0.0")
        cls.second = cls.repo.commit("第二个提交")
        cls.repo.git("branch", "feature")
        # 只在 origin 上有的分支
        cls.repo.git("update-ref", "refs/remotes/origin/elsewhere", cls.first)

    def setUp(self):
        self.enterContext(self.repo.inside())

    def test_each_kind_of_ref_and_name(self):
        asked = f" v1.0.0, feature ,HEAD,,base=main~1,#12前=feature^, elsewhere,{self.first[:7]}"
        self.assertEqual(bench_queue.resolve_commits(asked), [
            {"ref": "v1.0.0", "sha": self.first},
            # 分支会前进：名称里带上请求时的提交
            {"ref": f"feature@{self.second[:10]}", "sha": self.second},
            {"ref": "HEAD", "sha": self.second},
            {"ref": "base", "sha": self.first},
            {"ref": "#12前", "sha": self.first},
            {"ref": f"elsewhere@{self.first[:10]}", "sha": self.first},
            {"ref": self.first[:7], "sha": self.first},
        ])

    def test_a_ref_that_names_no_commit_stops(self):
        with self.assertRaises(SystemExit) as stop:
            bench_queue.resolve_commits("v1.0.0,nowhere")
        self.assertEqual(str(stop.exception), "no commit named 'nowhere'")

    def test_a_request_keeps_its_commits_after_the_branch_moves(self):
        asked = bench_queue.resolve_commits(f"v1.0.0,feature,HEAD,{self.second}")
        specs = [bench_queue.spec(c) for c in asked]
        self.assertEqual(specs, [f"v1.0.0={self.first}", f"feature@{self.second[:10]}={self.second}", self.second,
                                 self.second])
        for ref in ("refs/heads/feature", "refs/heads/main"):
            self.addCleanup(self.repo.git, "update-ref", ref, self.second)
            self.repo.commit("分支上的新提交", onto=ref)
        self.assertEqual(bench_queue.resolve_commits(",".join(specs)), [
            {"ref": "v1.0.0", "sha": self.first},
            {"ref": f"feature@{self.second[:10]}", "sha": self.second},
            {"ref": self.second, "sha": self.second},
            {"ref": self.second, "sha": self.second},
        ])

    def test_names_of_a_request_for_people(self):
        request = {"commits": ",".join(bench_queue.spec(c) for c in bench_queue.resolve_commits("v1.0.0,HEAD"))}
        self.assertEqual(bench_queue.names(request), f"v1.0.0，{self.second[:10]}")


def request(commits, **fields):
    """队列里的一个请求，选项是默认的。"""
    return {"id": "1-1", "commits": commits, **bench_queue.OPTIONS, "force": False, "release_tag": "", "pr": None,
            **fields}


class AsksAlike(unittest.TestCase):
    A, B, C = "a" * 40, "b" * 40, "c" * 40

    def test_the_same_commits_by_other_names_in_another_order(self):
        self.assertTrue(bench_queue.asks_alike(request(f"v1.0.0={self.A},main@bbbbbbbbbb={self.B}"),
                                               request(f"{self.B},{self.A}")))
        self.assertFalse(bench_queue.asks_alike(request(f"{self.A},{self.B}"), request(f"{self.A},{self.C}")))

    def test_options_must_be_the_same_but_not_their_types(self):
        self.assertFalse(bench_queue.asks_alike(request(self.A), request(self.A, runs="3")))
        self.assertFalse(bench_queue.asks_alike(request(self.A), request(self.A, only="load")))
        self.assertTrue(bench_queue.asks_alike(request(self.A, runs="5"), request(self.A, runs=5)))
        # `force` 不是选项：强制测量的请求与普通的请求问的是同一件事
        self.assertTrue(bench_queue.asks_alike(request(self.A), request(self.A, force=True)))

    def test_a_pr_is_one_comparison_whatever_commits_measure_it(self):
        self.assertTrue(bench_queue.asks_alike(request(self.A, pr=12), request(self.B, pr=12)))
        self.assertFalse(bench_queue.asks_alike(request(self.A, pr=12), request(self.A, pr=13)))
        self.assertFalse(bench_queue.asks_alike(request(self.A, pr=12), request(self.A)))
        # 有 PR 号时只比较 PR 号，不看发布说明的版本
        self.assertTrue(bench_queue.asks_alike(request(self.A, pr=12, release_tag="v1.0.0"),
                                               request(self.B, pr=12, release_tag="v2.0.0")))

    def test_release_notes_are_one_comparison_per_version(self):
        self.assertTrue(bench_queue.asks_alike(request(self.A, release_tag="v1.1.0"),
                                               request(self.B, release_tag="v1.1.0")))
        self.assertFalse(bench_queue.asks_alike(request(self.A, release_tag="v1.1.0"),
                                                request(self.A, release_tag="v1.2.0")))
        self.assertFalse(bench_queue.asks_alike(request(self.A, release_tag="v1.1.0"), request(self.A)))


def kept(measured_at, *refs):
    """index.json 里一个环境保存的一份结果。"""
    return {"refs": list(refs), "version": "weflow 1.0.0", "measured_at": measured_at, "only": None, "quiet": {}}


class Environments(unittest.TestCase):
    ENV = {"anchor": "a" * 40, "results": {
        "a" * 40: kept("2026-11-01T15:00:00+00:00", "v1.0.0"),
        "b" * 40: kept("2026-11-02T15:00:00+00:00", "#12前"),
        # 一个提交同时是 #12 的合并后和 #13 的合并前
        "c" * 40: kept("2026-11-03T15:00:00Z", "#12后，#13前"),
        "d" * 40: kept("2026-11-03T16:00:00+00:00", "#13后"),
        # 以一个名称测量的叠层
        "e" * 40: kept("2026-11-04T15:00:00+00:00", "#531–#536前"),
        "f" * 40: kept("2026-11-04T15:30:00+00:00", "#531–#536后"),
        # 只有合并前的 PR
        "9" * 40: kept("2026-11-05T15:00:00+00:00", "#20前"),
        "8" * 40: {"version": "weflow 1.0.0", "measured_at": "2026-11-01T00:00:00+00:00"},
    }}

    def test_prs_held_by_their_own_names(self):
        self.assertEqual(bench_queue.prs_held(self.ENV), {12: ("b" * 40, "c" * 40), 13: ("c" * 40, "d" * 40)})

    def test_names_held(self):
        self.assertEqual(bench_queue.names_held(self.ENV),
                         {"v1.0.0", "#12前", "#12后", "#13前", "#13后", "#531–#536前", "#531–#536后", "#20前"})

    def test_the_last_measured_commit_reads_both_forms_of_time(self):
        self.assertEqual(bench_queue.last_measured(self.ENV), "9" * 40)
        env = {"results": {"a" * 40: kept("2026-11-03T15:00:00Z"), "b" * 40: kept("2026-11-03T14:59:59+00:00")}}
        self.assertEqual(bench_queue.last_measured(env), "a" * 40)

    def test_the_previous_environment_is_the_finished_one_measured_last(self):
        index = {"envs": {
            "older": {"results": {"a" * 40: kept("2026-10-01T00:00:00Z")}},
            "newer": {"results": {"b" * 40: kept("2026-09-01T00:00:00Z"), "c" * 40: kept("2026-11-01T00:00:00Z")}},
            "empty": {"results": {}},
            "new": {"results": {"d" * 40: kept("2026-12-01T00:00:00Z")}},
        }}
        everything = set(index["envs"])
        self.assertIs(bench_queue.previous_env(index, "new", everything), index["envs"]["newer"])
        self.assertIsNone(bench_queue.previous_env({"envs": {"new": index["envs"]["new"]}}, "new", everything))
        self.assertIsNone(bench_queue.previous_env({}, "new", everything))
        # 补测没测完的环境不算：没测完就被取代的，或者只有队列测过的提交的
        self.assertIs(bench_queue.previous_env(index, "new", {"older", "new"}), index["envs"]["older"])
        self.assertIsNone(bench_queue.previous_env(index, "new", {"new"}))


HISTORY = {}


def history():
    """默认分支上有正式版的 tag 和带 `bench` 标签的 PR 的合并提交：

        v1.0.0  #2  #3  v1.1.0  #5  v2.0.0-rc.1  v2.0.0  #7（#8 叠在上面，一起合并）  v2.0.1  #9  #12  v2.1.0

    #10 合并进了从 v1.0.0 开出的另一个分支，不在默认分支上。测试只读这个仓库，整个模块共用一个。"""
    if not HISTORY:
        r = Repo(module_tmp() / "repo")
        merged = {}
        r.commit("初始提交")
        r.tag("v1.0.0")
        for n in (2, 3):
            merged[n] = r.merge(n)
        r.commit("1.1.0")
        r.tag("v1.1.0")
        merged[5] = r.merge(5)
        r.commit("2.0.0-rc.1")
        r.tag("v2.0.0-rc.1")
        r.commit("2.0.0")
        r.tag("v2.0.0")
        merged[7] = merged[8] = r.merge(7)
        r.commit("2.0.1")
        r.tag("v2.0.1")
        for n in (9, 12):
            merged[n] = r.merge(n)
        r.commit("2.1.0")
        r.tag("v2.1.0")
        r.git("update-ref", "refs/heads/release/1.x", r.sha("v1.0.0"))
        merged[10] = r.merge(10, onto="refs/heads/release/1.x")
        HISTORY.update(repo=r, merged=merged)
    return HISTORY["repo"], HISTORY["merged"]


class History(unittest.TestCase):
    """在 `history()` 的仓库里、以按它回答的 API 运行。"""

    @classmethod
    def setUpClass(cls):
        cls.repo, cls.merged = history()

    def setUp(self):
        self.enterContext(self.repo.inside())
        self.routes = {
            # API 按发布时间从新到旧列出；草稿、候选版和 WebUI 的 tag 不是正式版
            "/releases?per_page=100": [
                {"tag_name": "v3.0.0", "draft": True, "prerelease": False, "published_at": None},
                {"tag_name": "web-v0.6.0", "draft": False, "prerelease": False, "published_at": "2026-06-02T00:00:00Z"},
                *({"tag_name": t, "draft": False, "prerelease": t.endswith("rc.1"),
                   "published_at": f"2026-0{i}-01T00:00:00Z"}
                  for i, t in reversed(list(enumerate(
                      ["v1.0.0", "v1.1.0", "v2.0.0-rc.1", "v2.0.0", "v2.0.1", "v2.1.0"], 1)))),
            ],
            # 按更新时间排序的已关闭的 issue 和 PR：没合并就关闭的 PR、带标签的 issue 不算
            "/issues?labels=bench&state=closed&sort=updated&direction=desc&per_page=100": [
                {"number": 12, "pull_request": {"merged_at": "2026-05-20T00:00:00Z"}},
                {"number": 3, "pull_request": {"merged_at": "2026-01-20T00:00:00Z"}},
                {"number": 9, "pull_request": {"merged_at": "2026-05-10T00:00:00Z"}},
                {"number": 8, "pull_request": {"merged_at": "2026-04-10T00:00:02Z"}},
                {"number": 7, "pull_request": {"merged_at": "2026-04-10T00:00:01Z"}},
                {"number": 10, "pull_request": {"merged_at": "2026-04-20T00:00:00Z"}},
                {"number": 11, "pull_request": {"merged_at": None}},
                {"number": 6},
                {"number": 5, "pull_request": {"merged_at": "2026-02-20T00:00:00Z"}},
                {"number": 2, "pull_request": {"merged_at": "2026-01-10T00:00:00Z"}},
            ],
            **{f"/pulls/{n}": {"merge_commit_sha": sha} for n, sha in self.merged.items()},
        }

    def prs(self, *numbers):
        return [{"commits": f"#{n}前={self.merged[n]}^,#{n}后={self.merged[n]}", "pr": n} for n in numbers]

    def tagged(self, tag):
        return self.repo.sha(tag)


class Backfill(History):
    def test_a_first_environment_measures_the_newest_release_of_each_major_version_and_the_last_merges(self):
        with answering(self.routes):
            items = bench_queue.backfill_requests({}, "new", set())
        self.assertEqual(items, [
            # 第一个测量的提交就是锚点：最新的正式版排在最前，其余的按版本号从低到高
            {"commits": "v2.1.0,v1.0.0,v1.1.0,v2.0.1"},
            {"commits": "v1.0.0,v1.1.0", "release_tag": "v1.1.0"},
            {"commits": "v2.0.1,v2.1.0", "release_tag": "v2.1.0"},
            # 最后进入默认分支的五个合并提交，最早的在前：#2 是第六个；叠层以第一个 PR（#7）命名
            *self.prs(3, 5, 7, 9, 12),
        ])

    def previous(self, **extra):
        """上一个环境：锚点是 v1.1.0，最后测量的是 v2.0.0，另外以自己的名称测过 #5 的合并前后。"""
        before = self.repo.sha(f"{self.merged[5]}^")
        return {"envs": {"old": {"anchor": self.tagged("v1.1.0"), "results": {
            self.tagged("v1.1.0"): kept("2026-06-01T00:00:00Z", "v1.1.0"),
            before: kept("2026-06-02T00:00:00Z", "#5前"),
            self.merged[5]: kept("2026-06-02T01:00:00Z", "#5后"),
            self.tagged("v2.0.0"): kept("2026-06-03T00:00:00Z", "v2.0.0"),
            **extra,
        }}}}

    def test_a_new_environment_after_another_measures_what_came_after_it(self):
        index = self.previous()
        with answering(self.routes):
            items = bench_queue.backfill_requests(index, "new", {"old"}, queued={9})
        before = self.repo.sha(f"{self.merged[5]}^")
        self.assertEqual(items, [
            # 最新的正式版排在最前，成为新环境的锚点，不沿用上一个环境的 v1.1.0；v2.0.1 在它最后测量的 v2.0.0 之后
            {"commits": "v2.1.0,v1.0.0,v1.1.0,v2.0.0,v2.0.1"},
            {"commits": "v1.0.0,v1.1.0", "release_tag": "v1.1.0"},
            {"commits": "v2.0.0,v2.0.1", "release_tag": "v2.0.1"},
            {"commits": "v2.0.1,v2.1.0", "release_tag": "v2.1.0"},
            # 上一个环境以自己的名称测过的 PR，用同样的提交重新测量
            {"commits": f"#5前={before},#5后={self.merged[5]}", "pr": 5},
            # v2.0.0 之后合并的 PR：#8 与 #7 同一个合并提交，#9 已在队列里，#10 不在默认分支上
            *self.prs(7, 12),
        ])

    def test_an_environment_whose_backfill_is_not_finished_is_skipped(self):
        index = self.previous()
        with answering(self.routes):
            expected = bench_queue.backfill_requests(index, "new", {"old"}, queued={9})
        # 之后又换了一个环境，它只测完了第一个补测请求就被取代：没有以 PR 名称保存的结果，最后测量的是 v2.1.0
        index["envs"]["half"] = {"anchor": self.tagged("v2.1.0"), "results": {
            self.tagged(t): kept(f"2026-07-0{i}T00:00:00Z", t) for i, t in enumerate(["v2.1.0", "v1.0.0"], 1)}}
        with answering(self.routes):
            items = bench_queue.backfill_requests(index, "new", {"old"}, queued={9})
        # 清单与只有上一个补测测完的环境时相同
        self.assertEqual(items, expected)

    def test_only_the_five_newest_prs_held_by_the_previous_environment_are_measured_again(self):
        held = {f"{n:040x}": kept("2026-06-01T00:00:00Z", f"#{n}前") for n in range(40, 46)}
        held |= {f"{n:040x}"[::-1]: kept("2026-06-01T00:00:00Z", f"#{n}后") for n in range(40, 46)}
        with answering(self.routes):
            items = bench_queue.backfill_requests(self.previous(**held), "new", {"old"}, queued={9})
        again = [item["pr"] for item in items if item.get("pr") and item["pr"] >= 40]
        self.assertEqual(again, [41, 42, 43, 44, 45])
        # #5 不在最新的五个里，也就不重测
        self.assertNotIn(5, [item.get("pr") for item in items])


class QueueBenchPrs(History):
    def test_the_first_check_only_notes_the_merged_prs(self):
        queue = {"format": 1, "requests": []}
        with answering(self.routes):
            said = bench_queue.queue_bench_prs(queue)
        self.assertEqual(said, ["- 第一次检查带 `bench` 标签的 PR：已合并的 8 个只记下，不排队"])
        self.assertEqual(queue, {"format": 1, "requests": [], "labeled": [2, 3, 5, 7, 8, 9, 10, 12]})

    def test_new_merges_are_queued_once_each(self):
        queue = {"format": 1, "requests": [request("x" * 40, id="earlier")], "labeled": [2, 3]}
        with answering(self.routes):
            said = bench_queue.queue_bench_prs(queue)
        self.assertEqual(said, [
            "- 新合并的 `bench` 标签 PR 排入夜间队列，第 2 位：#5前，#5后",
            "- 新合并的 `bench` 标签 PR 排入夜间队列，第 3 位：#7前，#7后",
            "- #8 与 #7 是同一个合并提交，不另外排队",
            "- #10 的合并提交还不在默认分支上，下一晚再查",
            "- 新合并的 `bench` 标签 PR 排入夜间队列，第 4 位：#9前，#9后",
            "- 新合并的 `bench` 标签 PR 排入夜间队列，第 5 位：#12前，#12后",
        ])
        # #10 不记下，合并提交进入默认分支后再排
        self.assertEqual(queue["labeled"], [2, 3, 5, 7, 8, 9, 12])
        queued = queue["requests"][1:]
        self.assertEqual([r["id"] for r in queued], ["pr-5", "pr-7", "pr-9", "pr-12"])
        five = queued[0]
        before = self.repo.sha(f"{self.merged[5]}^")
        self.assertEqual(five["commits"], f"#5前={before},#5后={self.merged[5]}")
        self.assertEqual(five["pair"], [f"#5前={before}", f"#5后={self.merged[5]}"])
        self.assertEqual((five["pr"], five["runs"], five["force"], five["release_tag"]), (5, "5", False, ""))

    def test_a_pr_checked_before_is_not_queued_again(self):
        queue = {"format": 1, "requests": [], "labeled": [2, 3, 5, 7, 8, 9, 10, 12]}
        with answering(self.routes):
            self.assertEqual(bench_queue.queue_bench_prs(queue), [])
        self.assertEqual(queue["requests"], [])

    def test_an_answer_that_fails_is_asked_again_the_next_night(self):
        queue = {"format": 1, "requests": [], "labeled": [2, 3, 7, 8, 9, 10, 12]}
        self.routes["/pulls/5"] = {"number": 5}
        with answering(self.routes):
            said = bench_queue.queue_bench_prs(queue)
        self.assertEqual(said, ["- 没能取到 #5 的合并提交（'merge_commit_sha'），下一晚再查"])
        self.assertNotIn(5, queue["labeled"])
        broken = {**self.routes, "/issues?labels=bench&state=closed&sort=updated&direction=desc&per_page=100":
                  OSError("network is down")}
        with answering(broken):
            said = bench_queue.queue_bench_prs(queue)
        self.assertEqual(said, ["- 没能列出带 `bench` 标签的 PR（network is down），下一晚再查"])


class Plan(TempDir):
    """queue 作业的 `plan`：在仓库的检出里解析请求的提交，写出给工作流的输出和中文的摘要。"""

    @classmethod
    def setUpClass(cls):
        cls.repo = Repo(class_tmp(cls) / "repo")
        cls.base = cls.repo.commit("base")
        cls.repo.tag("v1.0.0")
        cls.head = cls.repo.commit("head")

    def setUp(self):
        super().setUp()
        self.enterContext(self.repo.inside())
        self.pages = self.tmp / "pages"
        self.queue = self.pages / "bench" / "queue.json"
        self.routes = {"/issues?labels=bench&state=closed&sort=updated&direction=desc&per_page=100": []}

    def plan(self, now, event="workflow_dispatch", night=False, **asked):
        out, summary = self.tmp / "outputs.txt", self.tmp / "summary.md"
        with contextlib.ExitStack() as stack:
            stack.enter_context(mock.patch.dict(os.environ))
            for name in ASKED:
                os.environ.pop(name, None)
            os.environ.update(GITHUB_RUN_ID="77", GITHUB_RUN_ATTEMPT="2", GITHUB_REPOSITORY="owner/repo",
                              GITHUB_SERVER_URL="https://github.com", **asked)
            stack.enter_context(clock(now))
            stack.enter_context(answering(self.routes))
            printed = stack.enter_context(contextlib.redirect_stdout(io.StringIO()))
            bench_queue.plan(argparse.Namespace(pages=str(self.pages), event=event, night=night, outputs=str(out),
                                                summary=str(summary)))
        # 打印的是给日志看的模式
        self.assertEqual(printed.getvalue(), outputs(out)["mode"] + "\n")
        return outputs(out), summary.read_text(encoding="utf-8")

    def test_a_run_without_night_is_measured_now_and_leaves_the_queue_alone(self):
        out, said = self.plan(jst(2026, 11, 25, 12, 0), COMMITS="v1.0.0,HEAD", RUNS="3", ONLY="load")
        self.assertEqual(out["mode"], "now")
        asked = json.loads(out["request"])
        self.assertEqual(asked["id"], "77-2")
        self.assertEqual(asked["run"], "https://github.com/owner/repo/actions/runs/77")
        self.assertEqual(asked["commits"], f"v1.0.0={self.base},{self.head}")
        self.assertEqual(asked["pair"], [f"v1.0.0={self.base}", self.head])
        self.assertEqual({k: asked[k] for k in bench_queue.OPTIONS},
                         {**bench_queue.OPTIONS, "runs": "3", "only": "load"})
        self.assertEqual((asked["force"], asked["release_tag"], asked["pr"]), (False, "", None))
        self.assertEqual(said, f"## 排队\n\n- 立即测量（关闭了 night）：v1.0.0，{self.head[:10]}\n\n")
        self.assertFalse(self.queue.exists())

    def test_a_daytime_request_waits_at_the_end_of_the_queue(self):
        write_json(self.queue, {"format": 1, "requests": [request("x" * 40, id="earlier")]})
        out, said = self.plan(jst(2026, 11, 25, 12, 0), night=True, COMMITS="v1.0.0,HEAD", FORCE="1", PR="#12")
        self.assertEqual(out, {"mode": "none"})
        queue = read_json(self.queue)
        self.assertEqual([r["id"] for r in queue["requests"]], ["earlier", "77-2"])
        self.assertEqual((queue["requests"][1]["force"], queue["requests"][1]["pr"]), (True, 12))
        self.assertNotIn("taken", queue)
        self.assertIn(f"排入夜间队列，第 2 位：v1.0.0，{self.head[:10]}；日本时间 23:30 的夜间运行开始测量", said)

    def test_a_request_at_night_takes_the_runner_for_the_queue_now(self):
        out, said = self.plan(jst(2026, 11, 26, 1, 0), night=True, COMMITS="HEAD")
        self.assertEqual(out, {"mode": "drain"})
        queue = read_json(self.queue)
        self.assertEqual(queue["taken"], "2026-11-25")
        self.assertEqual(len(queue["requests"]), 1)
        self.assertIn("现在是夜间时段，立即按顺序测量队列", said)

    def test_a_run_from_another_branch_is_measured_now(self):
        out, said = self.plan(jst(2026, 11, 26, 1, 0), night=True, COMMITS="HEAD", OTHER_BRANCH="test/x")
        self.assertEqual(out["mode"], "now")
        self.assertIn("立即测量（从分支 test/x 发起，不进夜间队列）", said)
        self.assertFalse(self.queue.exists())

    def test_what_bench_yml_passes_is_checked(self):
        with self.assertRaises(SystemExit) as stop:
            self.plan(jst(2026, 11, 25, 12, 0), COMMITS="HEAD", PR="twelve")
        self.assertEqual(str(stop.exception), "pr 'twelve' is no PR number")
        with self.assertRaises(SystemExit) as stop:
            self.plan(jst(2026, 11, 25, 12, 0), COMMITS=" , ")
        self.assertEqual(str(stop.exception), "no commits asked for")

    def test_the_first_night_run_of_a_night_takes_the_queue_and_later_ones_do_not(self):
        write_json(self.queue, {"format": 1, "requests": [request("x" * 40, id="waiting")], "labeled": [],
                                "taken": "2026-11-24"})
        out, said = self.plan(jst(2026, 11, 25, 23, 30), event="night")
        self.assertEqual(out, {"mode": "drain"})
        self.assertEqual(read_json(self.queue)["taken"], "2026-11-25")
        self.assertIn("夜间运行：队列里有 1 个请求，按顺序测到日本时间 05:00", said)
        # 同一个夜间、过了午夜的第二次夜间运行
        out, said = self.plan(jst(2026, 11, 26, 2, 0), event="night")
        self.assertEqual(out, {"mode": "none"})
        self.assertIn("今晚已有一次运行在测量队列，这次不用基准机器", said)

    def test_an_empty_queue_uses_the_runner_only_on_the_calibration_night(self):
        write_json(self.queue, {"format": 1, "requests": [], "labeled": []})
        out, said = self.plan(jst(2026, 11, 26, 23, 40), event="night")
        self.assertEqual(out, {"mode": "none"})
        self.assertIn("队列为空，不用基准机器", said)
        out, said = self.plan(jst(2026, 11, 27, 23, 40), event="night")
        self.assertEqual(out, {"mode": "drain"})
        self.assertEqual(read_json(self.queue)["taken"], "2026-11-27")
        self.assertIn("今天是校准日（周五），在 runner 上检查 profile 是否更换", said)

    def test_a_night_run_outside_the_night_only_checks_the_prs(self):
        write_json(self.queue, {"format": 1, "requests": [request("x" * 40, id="waiting")]})
        out, said = self.plan(jst(2026, 11, 26, 6, 0), event="night")
        self.assertEqual(out, {"mode": "none"})
        queue = read_json(self.queue)
        self.assertEqual(queue["labeled"], [])
        self.assertNotIn("taken", queue)
        self.assertIn("第一次检查带 `bench` 标签的 PR", said)
        self.assertIn("开始时不在夜间时段，只检查带 `bench` 标签的 PR，不用基准机器", said)

    def test_a_night_run_from_another_branch_leaves_the_queue_and_the_prs_alone(self):
        write_json(self.queue, {"format": 1, "requests": [request("x" * 40, id="waiting")]})
        before = self.queue.read_bytes()
        self.routes.clear()
        out, said = self.plan(jst(2026, 11, 26, 1, 0), event="night", OTHER_BRANCH="test/x")
        self.assertEqual(out, {"mode": "none"})
        self.assertEqual(self.queue.read_bytes(), before)
        self.assertIn("从分支 test/x 发起，不检查 PR，也不测量队列", said)


class Done(TempDir):
    """publish 作业的 `done`：measure 作业处理过的请求离开队列，没测完的留下。"""

    def setUp(self):
        super().setUp()
        self.pages, self.results = self.tmp / "pages", self.tmp / "results"
        self.results.mkdir()
        self.runs = 0

    def ran(self, asked, following=None):
        """measure 作业为一个请求写出的 run.json。"""
        write_json(self.results / str(self.runs) / "run.json", {"request": asked, "next": following})
        self.runs += 1

    def done(self, queue):
        write_json(self.pages / "bench" / "queue.json", queue)
        bench_queue.done(argparse.Namespace(pages=str(self.pages), results=str(self.results)))
        return read_json(self.pages / "bench" / "queue.json")

    def test_measured_requests_leave_and_the_postponed_one_stays_with_what_is_left(self):
        first, second, third = (request(c * 40, id=c) for c in "abc")
        self.ran(first)
        self.ran(second, {"commits": "b" * 40, "force": True})
        # 没轮到的请求没有 run.json
        (self.results / str(self.runs)).mkdir()
        queue = self.done({"format": 1, "requests": [first, second, third], "labeled": [1]})
        self.assertEqual(queue["requests"], [{**second, "commits": "b" * 40, "force": True}, third])
        self.assertEqual(queue["labeled"], [1])

    def test_a_request_measured_outside_the_queue_takes_the_same_requests_out(self):
        waiting_pr = request("a" * 40, id="pr-12", pr=12)
        waiting_release = request("b" * 40, id="release", release_tag="v1.1.0")
        other = request("c" * 40, id="other")
        self.ran(request("d" * 40, id="now-1", pr=12))
        self.ran(request(f"{'e' * 40},{'b' * 40}", id="now-2", release_tag="v1.1.0"))
        queue = self.done({"format": 1, "requests": [waiting_pr, waiting_release, other], "labeled": [3, 20]})
        self.assertEqual(queue["requests"], [other])
        # 带 PR 号测过的 PR 算作检查过
        self.assertEqual(queue["labeled"], [3, 12, 20])

    def test_an_unfinished_backfill_goes_to_the_front_of_the_queue(self):
        backfill = {**request(f"{'a' * 40},{'b' * 40}", id="backfill-k-1"), "backfill": True}
        self.ran(backfill, {"commits": "b" * 40, "force": False})
        waiting = request("c" * 40, id="waiting")
        queue = self.done({"format": 1, "requests": [waiting]})
        self.assertEqual(queue["requests"], [{**backfill, "commits": "b" * 40, "force": False}, waiting])

    def test_results_published_on_their_own_leave_the_queue_as_it_is(self):
        # bench-commits.py 单独发布的、之前没发布的结果，不代表队列里的任何请求
        waiting = request("a" * 40, id="waiting")
        self.ran({**request("a" * 40, id="pending-k0"), "pending": True})
        queue = self.done({"format": 1, "requests": [waiting], "labeled": [1]})
        self.assertEqual(queue, {"format": 1, "requests": [waiting], "labeled": [1]})

    def test_a_finished_backfill_takes_the_same_request_out_of_the_queue(self):
        self.ran({**request("a" * 40, id="backfill-k-2", pr=7), "backfill": True})
        queue = self.done({"format": 1, "requests": [request("f" * 40, id="pr-7", pr=7)]})
        self.assertEqual(queue["requests"], [])
        # 第一次检查之前（没有 `labeled`）不新建它
        self.assertNotIn("labeled", queue)


if __name__ == "__main__":
    unittest.main()
