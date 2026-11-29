"""发版脚本的测试：release-previous.sh 按 SemVer 选出上一个版本，release-check.sh 的 `tag` 和 `bench-base`，
release-changelog.sh 写出的「更新日志」（包括标题里的 `@`），以及 web-release-check.sh 的 `version`、`unpublished`
和 `anonymous`。

脚本与 release.yml、web-release.yml 里一样用 bash 运行；`gh`、`oras`、`sleep` 换成假命令（fake_gh.py、fake_oras.py），
git 用测试自己的仓库（origin 是本机的裸仓库），jq 和 bun 用系统的。"""
import json
import os
import shutil
import sys
import unittest

from common import POSIX, TESTS, FakeBin, Repo, TempDir, outputs, run_script, write_json

MISSING = [tool for tool in ("bash", "git", "jq") if not shutil.which(tool)]


@unittest.skipUnless(POSIX, "这些脚本在 Linux 的 runner 上运行，假命令是带 #! 的脚本")
@unittest.skipIf(MISSING, f"没有 {MISSING}")
class Scripts(TempDir):
    """一个放着假的 `gh`、`sleep` 的 PATH，以及 GitHub Actions 的输出文件。"""

    def setUp(self):
        super().setUp()
        self.bin = FakeBin(self.tmp / "bin")
        self.bin.add("gh", f'#!/bin/sh\nexec "{sys.executable}" "{TESTS / "fake_gh.py"}" "$@"\n')
        self.sleeps = self.bin.sleep()
        self.world_file, self.gh_log = self.tmp / "world.json", self.tmp / "gh.log"
        self.output, self.step_summary = self.tmp / "github-output", self.tmp / "step-summary"
        self.env = {**os.environ, "PATH": self.bin.path(), "FAKE_GH_WORLD": str(self.world_file),
                    "FAKE_GH_LOG": str(self.gh_log), "GITHUB_REPOSITORY": "owner/repo",
                    "GITHUB_OUTPUT": str(self.output), "GITHUB_STEP_SUMMARY": str(self.step_summary)}
        self.world()

    def world(self, **world):
        write_json(self.world_file, {"default_branch": "main", "releases": [], "prs": {}, "issues": [], **world})

    def script(self, name, *args, cwd=None):
        """运行脚本；每次运行前清空输出文件，返回 `(运行, 输出)`。"""
        for f in (self.output, self.step_summary):
            f.unlink(missing_ok=True)
        done = run_script(name, *args, env=self.env, cwd=cwd or self.tmp)
        return done, outputs(self.output)

    def slept(self):
        return self.sleeps.read_text(encoding="utf-8").split() if self.sleeps.exists() else []


def release(tag, published, prerelease=None, draft=False):
    return {"tagName": tag, "isPrerelease": "-" in tag if prerelease is None else prerelease, "isDraft": draft,
            "publishedAt": published}


# API 按发布时间从新到旧列出
RELEASES = [
    release("v9.9.9", None, draft=True),
    release("web-v0.6.0", "2026-11-20T00:00:00Z", prerelease=False),
    release("v2.0.0-rc.1", "2026-11-10T00:00:00Z"),
    release("v1.2.0-beta", "2026-11-01T00:00:00Z"),
    release("v1.10.0", "2026-10-01T00:00:00Z"),
    release("v1.9.0", "2026-09-01T00:00:00Z"),
    release("v1.1.1+build.7", "2026-08-01T00:00:00Z", prerelease=False),
    release("v1.1.0", "2026-07-01T00:00:00Z"),
    release("v1.1.0-rc.10", "2026-06-10T00:00:00Z"),
    release("v1.1.0-rc.2", "2026-06-02T00:00:00Z"),
    release("v1.1.0-rc.1", "2026-06-01T00:00:00Z"),
    release("v1.0.0", "2026-01-01T00:00:00Z"),
]


class Previous(Scripts):
    def previous(self, tag):
        done, _ = self.script("release-previous.sh", tag)
        self.assertEqual(done.returncode, 0, done.stderr)
        return json.loads(done.stdout) if done.stdout.strip() else None

    def test_the_highest_lower_version_in_semver_order(self):
        self.world(releases=RELEASES)
        cases = {
            # 正式版只在正式版中找：候选版和草稿不算，版本号的每一段按数值比较
            "v1.1.0": "v1.0.0", "v1.1.1": "v1.1.0", "v1.2.0": "v1.1.1+build.7", "v1.10.0": "v1.9.0",
            "v1.10.1": "v1.10.0", "v2.0.0": "v1.10.0", "v10.0.0": "v1.10.0",
            # 预发布版在全部版本中找：rc.2 在 rc.10 之前，都在正式版本身之前
            "v1.1.0-rc.10": "v1.1.0-rc.2", "v1.1.0-rc.3": "v1.1.0-rc.2", "v1.1.0-rc.2": "v1.1.0-rc.1",
            "v1.1.0-rc.1": "v1.0.0", "v2.0.0-rc.2": "v2.0.0-rc.1", "v2.0.0-rc.1": "v1.10.0",
            "v1.2.0-beta.2": "v1.2.0-beta",
        }
        for tag, before in cases.items():
            self.assertEqual(self.previous(tag), {"tagName": before, "publishedAt": next(
                r["publishedAt"] for r in RELEASES if r["tagName"] == before)}, tag)

    def test_the_first_release_has_none(self):
        self.world(releases=RELEASES)
        for tag in ("v1.0.0", "v0.1.0", "v1.0.0-rc.1"):
            self.assertIsNone(self.previous(tag), tag)
        self.world(releases=[])
        self.assertIsNone(self.previous("v1.0.0"))
        # 只问一次，排除草稿
        (call,) = [json.loads(line) for line in self.gh_log.read_text(encoding="utf-8").splitlines()][-1:]
        self.assertIn("--exclude-drafts", call["args"])


class CheckTag(Scripts):
    """release-check.sh `tag`：发版用的 tag 是否合格，以及它指向的提交。"""

    def setUp(self):
        super().setUp()
        self.origin = Repo(self.tmp / "origin.git", bare=True)
        r = self.repo = Repo(self.tmp / "work")
        self.released = r.commit("1.0.0")
        r.tag("v1.0.0")
        r.tag("v1.0.1", annotated=False)
        r.tag("test.annotated")
        r.tag("test.light", annotated=False)
        self.head = r.commit("main 上的下一个提交")
        r.tag("v1.0.2", annotated=False)
        r.git("remote", "add", "origin", str(self.origin.root))
        r.git("push", "-q", "origin", "refs/tags/*:refs/tags/*")
        # 只在本地、没有推送的 tag 不算已有的 tag
        r.tag("v1.0.3")
        self.env.update(r.env, GITHUB_SHA="f" * 40, GITHUB_REF_NAME="main")

    def check(self, tag):
        done, out = self.script("release-check.sh", "tag", tag, cwd=self.repo.root)
        summary = self.step_summary.read_text(encoding="utf-8") if self.step_summary.exists() else ""
        return done, out, summary

    def test_a_new_release_tag_is_tagged_at_the_commit_of_the_run(self):
        for tag in ("v1.2.3", "v1.2.3-rc.1", "v1.2.3-beta.2", "v1.2.3+build.5", "v1.2.3-rc.1+build.5", "v10.20.30",
                    "v1.0.3"):
            done, out, summary = self.check(tag)
            self.assertEqual(done.returncode, 0, (tag, done.stdout))
            self.assertEqual(out, {"tag": tag, "sha": "f" * 40, "new": "true", "test": "false"}, tag)
            self.assertEqual(summary, f"{tag} · new tag from main @ {'f' * 40}\n")

    def test_what_is_not_a_release_tag_is_refused(self):
        for tag in ("1.2.3", "v1.2", "v1.2.3-", "v1.2.3 ", " v1.2.3", "v1.2.3-rc_1", "v1.2.3/x", "web-v0.6.0",
                    "v1.2.3.4", "v1.2.3.rc1", "v01.2.3", "v1.2.3+", "v1.2.3-rc..1", "test.", "test.a/b", "Test.1", ""):
            done, out, _ = self.check(tag)
            self.assertEqual(done.returncode, 1, repr(tag))
            self.assertEqual(done.stdout.strip(), f"::error::'{tag}' is not a release tag such as v1.2.3 or "
                                                  "v1.2.3-beta.1, nor a test tag such as test.1", repr(tag))
            self.assertEqual(out, {}, repr(tag))

    def test_an_existing_annotated_tag_keeps_its_commit(self):
        done, out, summary = self.check("v1.0.0")
        self.assertEqual(done.returncode, 0, done.stdout)
        self.assertEqual(out, {"tag": "v1.0.0", "sha": self.released, "new": "false", "test": "false"})
        self.assertEqual(summary, f"v1.0.0 · existing tag @ {self.released}\n")

    def test_a_lightweight_tag_is_refused(self):
        for tag in ("v1.0.1", "v1.0.2"):
            done, out, _ = self.check(tag)
            self.assertEqual(done.returncode, 1)
            self.assertEqual(done.stdout.strip(), f"::error::{tag} is a lightweight tag; releases use annotated tags "
                                                  f'(git tag -a {tag} -m "WeFlow {tag}" <commit>)')
            self.assertEqual(out, {})

    def test_a_test_tag_builds_its_commit_or_the_branch_of_the_run(self):
        cases = {"test.annotated": self.released, "test.light": self.released, "test.new_1-a.b": "f" * 40}
        for tag, sha in cases.items():
            done, out, summary = self.check(tag)
            self.assertEqual(done.returncode, 0, done.stdout)
            self.assertEqual(out, {"tag": tag, "sha": sha, "new": "false", "test": "true"}, tag)
            self.assertEqual(summary, f"{tag} · test run @ {sha}: built and tested, nothing is published\n")


class BenchBase(Scripts):
    def test_the_base_given_is_used(self):
        done, out = self.script("release-check.sh", "bench-base", "v1.1.0", "v0.9.0")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(out, {"bench_base": "v0.9.0"})
        self.assertEqual(self.step_summary.read_text(encoding="utf-8"),
                         "benchmark after the release: v0.9.0 → v1.1.0\n")
        self.assertFalse(self.gh_log.exists())

    def test_the_previous_release_otherwise(self):
        self.world(releases=RELEASES)
        done, out = self.script("release-check.sh", "bench-base", "v1.1.0", "")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(out, {"bench_base": "v1.0.0"})

    def test_the_first_release_is_not_benchmarked(self):
        done, out = self.script("release-check.sh", "bench-base", "v1.0.0")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(out, {"bench_base": ""})
        self.assertIn("::warning::no earlier release to compare v1.0.0 with: the benchmark is skipped", done.stdout)
        self.assertFalse(self.step_summary.exists())

    def test_an_unknown_check(self):
        done, _ = self.script("release-check.sh", "publish")
        self.assertEqual(done.returncode, 2)
        self.assertIn("usage:", done.stderr)


def pr(title, labels, merge, issues=(), base="main", head=None, merged=True):
    return {"title": title, "labels": list(labels), "merged": merged, "baseRefName": base, "headRefName": head,
            "mergeCommit": merge, "issues": list(issues)}


def issue(number, title, *labels):
    return {"number": number, "title": title, "labels": list(labels)}


class Changelog(Scripts):
    """release-changelog.sh：v1.0.0 到 HEAD 之间第一父提交上的合并提交里的 PR，它们关闭的 issue，以及新开的 issue。"""

    def setUp(self):
        super().setUp()
        r = self.repo = Repo(self.tmp / "work")
        r.commit("初始提交")
        old = r.merge(3)
        r.tag("v1.0.0")
        merged = {10: r.merge(10), 11: r.commit("fix(core): 修好导出的时间 (#11)")}
        r.commit("docs: 直接推送，以 issue 的编号结尾 (#7)")
        merged[13] = merged[12] = r.merge(13, branch="feat/b")
        merged[14] = r.commit("docs(wiki): 补充说明 (#14)")
        merged[15] = r.commit("chore: 杂项 (#15)")
        r.commit("revert: 撤回一次没合并的改动 (#17)")
        # 合并进来的 PR 的提交（不在第一父提交上）以别的编号结尾
        merged[16] = r.merge(16, side="把另一个 PR 的修复拣进来 (#99)")
        self.head = r.sha("HEAD")
        self.env.update(r.env)
        five = issue(5, "支持 @types/node 和 `@scope/pkg` 的写法", "增强")
        self.prs = {
            "3": pr("上一个版本里的 PR", ["增强"], old, [issue(2, "上一个版本完成的", "增强")]),
            "10": pr("feat(web): 皮肤用 @layer 分层", ["增强"], merged[10], [five]),
            "11": pr("fix(core): 修好导出的时间", ["bug"], merged[11],
                     [issue(6, "导出 @-开头的名字时出错，见 a@b.com", "bug")]),
            # 叠层：#13 叠在 #12 上，`gh stack merge` 只在 main 上留下 #13 的合并提交
            "12": pr("refactor: 第一层", [], merged[12],
                     [issue(4, "清理 @org/repo.name 的引用。"), issue(8, "改文档", "文档")], head="feat/a"),
            "13": pr("feat: 第二层", ["优化"], merged[13], [issue(9, "@layer 开头的标题", "优化", "文档")],
                     base="feat/a", head="feat/b"),
            "14": pr("docs(wiki): 补充说明", ["文档"], merged[14]),
            "15": pr("chore: 整理 @someone 提到的脚本", [], merged[15]),
            "16": pr("fix: 再修一次", ["bug"], merged[16], [five]),
            "17": pr("没合并就关闭的 PR", ["bug"], None, merged=False),
            "99": pr("别的分支上的 PR", ["增强"], "e" * 40, [issue(98, "不在这个版本里", "增强")]),
        }
        self.issues = [
            {**issue(20, "搜索变慢", "反常"), "state": "open", "createdAt": "2026-02-01T00:00:00Z"},
            {**issue(21, "补文档", "文档"), "state": "open", "createdAt": "2026-02-02T00:00:00Z"},
            {**issue(22, "已经关闭的", "bug"), "state": "closed", "createdAt": "2026-02-03T00:00:00Z"},
            {**issue(23, "没有标签的"), "state": "open", "createdAt": "2026-02-05T00:00:00Z"},
            # 没配对的反引号：后面的 @name 照样放进代码格式，不与它配对（#1449）
            {**issue(24, "A ` B @x", "反常"), "state": "open", "createdAt": "2026-02-06T00:00:00Z"},
            {**issue(1, "上一个版本之前开的", "增强"), "state": "open", "createdAt": "2025-11-01T00:00:00Z"},
        ]
        self.world(releases=[release("v1.1.0-rc.1", "2026-03-01T00:00:00Z"), release("v1.0.0", "2026-01-01T00:00:00Z"),
                             release("v0.9.0", "2025-12-01T00:00:00Z")], prs=self.prs, issues=self.issues)

    def changelog(self, **failures):
        """运行 release-changelog.sh；`failures` 让某种调用的前几次失败（见 fake_gh.py）。"""
        if failures:
            self.world(releases=[release("v1.0.0", "2026-01-01T00:00:00Z")], prs=self.prs, issues=self.issues,
                       failures=failures)
        for log in (self.gh_log, self.sleeps):
            log.unlink(missing_ok=True)
        return self.script("release-changelog.sh", "v1.1.0", self.head, cwd=self.repo.root)[0]

    EXPECTED = "\n".join([
        "### 完成的 issue",
        "**新功能和优化**",
        # 标题里代码格式之外的 @name 放进代码格式，已经在代码格式里的不动
        "- #5 支持 `@types/node` 和 `@scope/pkg` 的写法（#10、#16）",
        "- #9 `@layer` 开头的标题（#13）",
        "",
        "**修复**",
        # 不是提及的 @ 不动：后面不是字母或数字、前面紧挨着字母
        "- #6 导出 @-开头的名字时出错，见 a@b.com（#11）",
        "",
        "**其他**",
        "- #4 清理 `@org/repo.name` 的引用。（#12）",
        "",
        "### 其他改动",
        "- #15 chore: 整理 `@someone` 提到的脚本",
        "",
        "### 新登记的 issue",
        "- #20 搜索变慢",
        "- #23 没有标签的",
        "- #24 A \\` B `@x`",
        "",
        "**完整对比**：[v1.0.0...v1.1.0](https://github.com/owner/repo/compare/v1.0.0...v1.1.0)",
    ]) + "\n"

    def test_the_changelog_since_the_previous_release(self):
        done = self.changelog()
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(done.stdout, self.EXPECTED)
        self.assertEqual(self.slept(), [])

    def test_a_failed_read_is_tried_again(self):
        done = self.changelog(**{"graphql 11": 1, "pr list feat/a": 2})
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(done.stdout, self.EXPECTED)
        # 先找各个合并提交里的叠层（两次重试前依次等 5 秒、10 秒），再读每个 PR
        self.assertEqual(self.slept(), ["5", "10", "5"])

    def test_a_read_that_keeps_failing_stops_the_changelog(self):
        cases = {"graphql 11": "#11", "pr list feat/a": "the pull request merged from branch feat/a",
                 "pr view 13": "the base of #13"}
        for call, what in cases.items():
            done = self.changelog(**{call: 3})
            self.assertEqual(done.returncode, 1, call)
            self.assertEqual(done.stdout, "", call)
            self.assertEqual(done.stderr.strip(), f"::error::could not read {what} for the changelog: "
                                                  "HTTP 502: Bad Gateway (https://api.github.com/graphql)")
            self.assertEqual(self.slept(), ["5", "10"], call)

    def test_the_first_release(self):
        self.world(releases=[release("v1.1.0-rc.1", "2026-03-01T00:00:00Z")])
        done = self.changelog()
        self.assertEqual((done.returncode, done.stdout), (0, "首个版本。\n"))


class WebRelease(Scripts):
    """web-release-check.sh：要发布的版本与 web/package.json 一致，这个版本还没发布过，匿名能下载。"""

    REF = "ghcr.io/owner/weflow-web:0.7.0"

    def setUp(self):
        super().setUp()
        self.bin.add("oras", f'#!/bin/sh\nexec "{sys.executable}" "{TESTS / "fake_oras.py"}" "$@"\n')
        self.oras_log = self.tmp / "oras.log"
        self.env.update(FAKE_ORAS=str(self.tmp / "oras.json"), FAKE_ORAS_LOG=str(self.oras_log))

    def oras(self, *fetch, pull=None):
        write_json(self.tmp / "oras.json", {"fetch": [list(a) for a in fetch], "pull": pull})

    def oras_calls(self):
        text = self.oras_log.read_text(encoding="utf-8") if self.oras_log.exists() else ""
        return [json.loads(line) for line in text.splitlines()]

    def test_a_version_that_is_published_already_is_not_pushed_again(self):
        self.oras((0, '{"mediaType":"application/vnd.oci.image.manifest.v1+json","size":1}'))
        done, _ = self.script("web-release-check.sh", "unpublished", self.REF)
        self.assertEqual(done.returncode, 1)
        self.assertEqual(done.stdout.strip(), f"::error::{self.REF} is published already; raise the version in "
                                              "web/package.json")
        self.assertEqual(self.oras_calls(), [["manifest", "fetch", "--descriptor", self.REF]])

    def test_a_version_the_registry_does_not_have_is_pushed(self):
        self.oras((1, f'Error: failed to fetch the content of "{self.REF}": {self.REF}: not found'))
        done, _ = self.script("web-release-check.sh", "unpublished", self.REF)
        self.assertEqual(done.returncode, 0, done.stdout)
        self.assertEqual(done.stdout.strip(), f"{self.REF} is not published yet")
        self.assertEqual(self.slept(), [])

    def test_no_answer_is_tried_three_times_five_seconds_apart(self):
        denied = "Error: response status code 401: unauthorized: authentication required"
        self.oras((1, f"{denied}\nmore detail"))
        done, _ = self.script("web-release-check.sh", "unpublished", self.REF)
        self.assertEqual(done.returncode, 1)
        self.assertEqual(len(self.oras_calls()), 3)
        self.assertEqual(self.slept(), ["5", "5"])
        lines = done.stdout.splitlines()
        self.assertEqual(lines[0], f"attempt 1 of 3 gave no answer about {self.REF}:")
        self.assertIn(f"attempt 3 of 3 gave no answer about {self.REF}:", lines)
        # 错误只写第一行
        self.assertEqual(lines[-1], f"::error::cannot tell whether {self.REF} is published, so nothing is pushed: "
                                    f"{denied}")

    def test_an_answer_after_a_failed_connection(self):
        self.oras((1, "Error: dial tcp: lookup ghcr.io: no such host"), (1, f"{self.REF}: not found"))
        done, _ = self.script("web-release-check.sh", "unpublished", self.REF)
        self.assertEqual(done.returncode, 0, done.stdout)
        self.assertEqual(self.slept(), ["5"])
        self.assertEqual(len(self.oras_calls()), 2)

    def test_without_oras_nothing_is_pushed(self):
        self.env["PATH"] = str(self.tmp / "empty")
        done, _ = self.script("web-release-check.sh", "unpublished", self.REF)
        self.assertEqual(done.returncode, 1)
        self.assertEqual(done.stdout.strip(), f"::error::oras is not installed, so it cannot be told whether "
                                              f"{self.REF} is published")
        done, _ = self.script("web-release-check.sh", "unpublished")
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("usage:", done.stderr)

    def test_the_anonymous_download(self):
        zipped = self.tmp / "weflow-web.zip"
        zipped.write_bytes(b"PK\x03\x04 zip")
        self.oras(pull=str(zipped))
        done, _ = self.script("web-release-check.sh", "anonymous", self.REF, zipped)
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertIn("anonymous download: ok", done.stdout)
        self.assertEqual([c[0] for c in self.oras_calls()], ["logout", "pull"])
        # 下载到的与推送的不同
        other = self.tmp / "other"
        other.mkdir()
        (other / "weflow-web.zip").write_bytes(b"PK\x03\x04 other")
        self.oras(pull=str(other / "weflow-web.zip"))
        done, _ = self.script("web-release-check.sh", "anonymous", self.REF, zipped, cwd=other)
        self.assertEqual(done.returncode, 1)
        # 没登录不能下载：只警告
        self.oras()
        third = self.tmp / "third"
        third.mkdir()
        done, _ = self.script("web-release-check.sh", "anonymous", self.REF, zipped, cwd=third)
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertIn("::warning::ghcr.io/owner/weflow-web cannot be downloaded without a login", done.stdout)

    @unittest.skipUnless(shutil.which("bun"), "没有 bun")
    def test_the_version_asked_for_is_the_one_in_package_json(self):
        write_json(self.tmp / "web" / "package.json", {"name": "weflow-web", "version": "0.7.0",
                                                        "weflow": {"apiVersion": 4, "minBackendVersion": "7.0.0"}})
        done, out = self.script("web-release-check.sh", "version", "0.7.0")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(out, {"version": "0.7.0", "api": "4", "min": "7.0.0"})
        # 没有给出版本时取 tag 里的
        self.env["GITHUB_REF_NAME"] = "web-v0.7.0"
        done, out = self.script("web-release-check.sh", "version", "")
        self.assertEqual((done.returncode, out["version"]), (0, "0.7.0"))
        done, out = self.script("web-release-check.sh", "version", "0.8.0")
        self.assertEqual(done.returncode, 1)
        self.assertEqual(done.stdout.strip(), "::error::asked for 0.8.0, but web/package.json is 0.7.0")
        self.assertEqual(out, {})


if __name__ == "__main__":
    unittest.main()
