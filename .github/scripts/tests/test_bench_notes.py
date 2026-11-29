"""bench.yml 的 publish 作业最后一步用的两个脚本的测试：pr-bench-comment.sh 在 PR 下发的基准对比评论，
release-bench-notes.sh 在发布说明里写的「性能基准」一节。

与 publish 作业里一样用 bash 运行，`gh` 换成 fake_gh.py：PR 下的评论和发布说明放在测试的世界里，脚本发的评论、
改过的说明写回那里，再运行一次读到的就是上一次的结果。jq、awk 和 python3 用系统的。highlights.md 照
`.github/bench/cli.mjs` 写出的样子：compare.mjs 的 `highlights` 每行前加「- 」。"""
import json
import os
import re
import shutil
import sys
import unittest

from common import POSIX, ROOT, TESTS, FakeBin, TempDir, read_json, run_script, write_json

MISSING = [tool for tool in ("bash", "jq", "awk", "python3") if not shutil.which(tool)]
BOT = "github-actions[bot]"


def highlights(*lines):
    """cli.mjs 写出的 highlights.md 的内容。"""
    return "".join(f"- {line}\n" for line in lines)


# compare.test.mjs 里同一环境的那一对结果的要点
MEASURED = highlights(
    "二进制体积：9.5 MiB → 10.4 MiB（1.09×）",
    "head 存在运行失败的命令：`group ranking`",
    "base 有 1 条命令标为「还没有」（不作比较）：`chat messages cursor`",
    "命令耗时变化：`export messages html` 2,000 → 1,500 ms（0.74×，已按锚点校正）；其余 2 条处于噪声范围内",
    "锚点漂移超过 10%、不作结论的命令：`analytics overall`",
    "`weflow serve` 持续负载：每秒请求数 812 → 791，延迟 p50 3.2 → 3.4 ms，工作集 184 → 215 MiB；"
    "head 的内存在后半段上升 25 MiB",
    "serve_bench：1 个路由加快 10% 以上，1 个变慢 10% 以上",
)
# 同一对提交在另一个环境里测得的：head 的命令全部失败，持续负载没有完成
FAILED = highlights(
    "二进制体积：9.5 MiB → 10.4 MiB（1.09×）",
    "head 的命令全部运行失败，详见报告",
    "`weflow serve` 持续负载未完成，详见报告",
    "serve_bench：没有两侧均可计时的路由，详见报告",
)


@unittest.skipUnless(POSIX, "这两个脚本在 Linux 的 runner 上运行，假命令是带 #! 的脚本")
@unittest.skipIf(MISSING, f"没有 {MISSING}")
class Publish(TempDir):
    """放着假 `gh` 的 PATH、运行的摘要文件，以及给脚本的 `TMPDIR`（检查脚本退出时删掉了自己的临时文件）。"""

    def setUp(self):
        super().setUp()
        fake = FakeBin(self.tmp / "bin")
        fake.add("gh", f'#!/bin/sh\nexec "{sys.executable}" "{TESTS / "fake_gh.py"}" "$@"\n')
        self.world_file, self.gh_log = self.tmp / "world.json", self.tmp / "gh.log"
        self.summary, self.scratch = self.tmp / "step-summary", self.tmp / "scratch"
        self.scratch.mkdir()
        self.env = {**os.environ, "PATH": fake.path(), "FAKE_GH_WORLD": str(self.world_file),
                    "FAKE_GH_LOG": str(self.gh_log), "GITHUB_REPOSITORY": "owner/repo",
                    "GITHUB_STEP_SUMMARY": str(self.summary), "TMPDIR": str(self.scratch)}
        # 测试在 GitHub Actions 里运行时有这个变量
        self.env.pop("GITHUB_SERVER_URL", None)

    def world(self, **world):
        write_json(self.world_file, world)

    def highlights(self, text):
        """写出 publish 作业里 `<请求>/compare/highlights.md` 那样的文件。"""
        path = self.tmp / "compare" / "highlights.md"
        path.parent.mkdir(exist_ok=True)
        path.write_text(text, encoding="utf-8")
        return path

    def script(self, name, *args):
        self.gh_log.unlink(missing_ok=True)
        done = run_script(name, *args, env=self.env, cwd=self.tmp)
        self.assertEqual(list(self.scratch.iterdir()), [], "脚本退出时要删掉自己的临时文件")
        return done

    def calls(self):
        """上一次运行调用 gh 的参数（脚本的临时文件夹写成 `<work>`）和调用读的文件的内容（没有时为 None）。"""
        if not self.gh_log.exists():
            return []
        work = re.compile(re.escape(str(self.scratch)) + r"/tmp\.[^/]+")
        return [([work.sub("<work>", a) for a in c["args"]], c.get("file"))
                for c in map(json.loads, self.gh_log.read_text(encoding="utf-8").splitlines())]

    def summary_text(self):
        return self.summary.read_text(encoding="utf-8") if self.summary.exists() else None


BASE = "8d1f0c2b9e4a7d6c5b3a2918f7e6d5c4b3a29180"
HEAD = "c2a9e4f10b7d3e8a6c5f4b2d1e0a9c8b7f6e5d4c"
COMMENTS = "repos/owner/repo/issues/42/comments"
POSTED = "- 对比已评论到 PR：https://github.com/owner/repo/pull/42\n"
HELD = "- PR 下已有同样的对比评论，不再重复：https://github.com/owner/repo/pull/42\n"


def said(login, body):
    return {"user": {"login": login}, "body": body}


def comment(text, base=BASE, head=HEAD):
    """脚本发的评论：标记、标题、BENCH 引用（两个 SHA 的前 10 位，不放进代码格式，仓库的自动链接才会处理它），
    然后是 highlights.md 的内容。"""
    return f"<!-- bench -->\n## 性能基准\n\nBENCH-{base[:10]}-{head[:10]}\n\n{text}"


# PR 下原有的评论：讨论，以及别的工作流以同一个 bot 发的
DISCUSSION = [said("maintainer", "合并后夜间会测一次"), said(BOT, "<!-- html-template -->\n模板已重新生成"),
              said("reviewer", "LGTM")]


class PrComment(Publish):
    """pr-bench-comment.sh：每次对比在 PR 下发一条评论，已有同样的评论时不重复发。"""

    def comment_on(self, pr, text):
        return self.script("pr-bench-comment.sh", pr, BASE, HEAD, self.highlights(text))

    def comments(self, pr=42):
        return read_json(self.world_file).get("comments", {}).get(str(pr), [])

    def test_the_comparison_is_commented_under_the_pr(self):
        self.world(comments={"42": DISCUSSION})
        done = self.comment_on(42, MEASURED)
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(done.stdout, "")
        body = "\n".join(["<!-- bench -->", "## 性能基准", "", "BENCH-8d1f0c2b9e-c2a9e4f10b", ""]) + "\n" + MEASURED
        self.assertEqual(body, comment(MEASURED))
        (listed, _), posted = self.calls()
        # 读出 PR 下的全部评论（跨页），再发一条
        self.assertEqual(listed[:4], ["api", "--paginate", COMMENTS, "--jq"])
        self.assertEqual(posted, (["api", COMMENTS, "-F", "body=@<work>/comment.md"], body))
        self.assertEqual(self.comments(), DISCUSSION + [said(BOT, body)])
        self.assertEqual(self.summary_text(), POSTED)

    def test_running_again_does_not_comment_twice(self):
        self.world(comments={"42": DISCUSSION})
        self.comment_on(42, MEASURED)
        done = self.comment_on(42, MEASURED)
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual([args[:3] for args, _ in self.calls()], [["api", "--paginate", COMMENTS]])
        self.assertEqual(self.comments(), DISCUSSION + [said(BOT, comment(MEASURED))])
        # 摘要每次运行追加一行
        self.assertEqual(self.summary_text(), POSTED + HELD)
        # 比较时不计首尾的空白
        self.world(comments={"42": [said(BOT, comment(MEASURED).rstrip("\n"))]})
        self.comment_on(42, MEASURED)
        self.assertEqual(len(self.calls()), 1)

    def test_a_comparison_measured_again_is_a_comment_of_its_own(self):
        # 同一对提交在另一个环境里测过一次，手动运行时以 `pr` 输入比较过另一对提交：都留着，另发一条（#1254）
        before = [*DISCUSSION, said(BOT, comment(FAILED)), said(BOT, comment(MEASURED, head="f" * 40))]
        self.world(comments={"42": before})
        done = self.comment_on(42, MEASURED)
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual([args[:2] for args, _ in self.calls()], [["api", "--paginate"], ["api", COMMENTS]])
        self.assertEqual(self.comments(), before + [said(BOT, comment(MEASURED))])
        self.assertEqual(self.summary_text(), POSTED)

    def test_only_the_bots_comment_under_this_pr_counts(self):
        # 维护者转贴的同样内容，以及另一个 PR 下的同样评论，都不算已经评论过
        self.world(comments={"42": [*DISCUSSION, said("maintainer", comment(MEASURED))],
                             "41": [said(BOT, comment(MEASURED))]})
        done = self.comment_on(42, MEASURED)
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(self.comments()[-1], said(BOT, comment(MEASURED)))
        self.assertEqual(self.summary_text(), POSTED)

    def test_the_same_comment_on_a_later_page_is_found(self):
        # GitHub 每页 30 条：评论多的 PR 下，合并后才发的对比评论在后面的页上
        chat = [said("maintainer" if i % 2 else "reviewer", f"第 {i} 条讨论") for i in range(34)]
        self.world(comments={"42": [*chat, said(BOT, comment(MEASURED))]})
        done = self.comment_on(42, MEASURED)
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(len(self.calls()), 1)
        self.assertEqual(len(self.comments()), 35)
        self.assertEqual(self.summary_text(), HELD)

    def test_nothing_is_commented_without_the_highlights(self):
        # 两份结果不能比较时 cli.mjs 不写 highlights.md
        self.world(comments={"42": DISCUSSION})
        missing = self.tmp / "compare" / "highlights.md"
        done = self.script("pr-bench-comment.sh", 42, BASE, HEAD, missing)
        self.assertNotEqual(done.returncode, 0)
        self.assertIn(str(missing), done.stderr)
        self.assertEqual(self.calls(), [])
        self.assertIsNone(self.summary_text())

    def test_nothing_is_commented_when_the_comments_cannot_be_read(self):
        # 读不到已有的评论时不发：发了可能重复
        self.world(comments={"42": DISCUSSION}, failures={f"GET {COMMENTS}": 1})
        done = self.comment_on(42, MEASURED)
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("HTTP 502", done.stderr)
        self.assertEqual(len(self.calls()), 1)
        self.assertEqual(self.comments(), DISCUSSION)
        self.assertIsNone(self.summary_text())

    def test_a_comment_that_fails_is_not_reported_as_posted(self):
        self.world(comments={"42": DISCUSSION}, failures={f"POST {COMMENTS}": 1})
        done = self.comment_on(42, MEASURED)
        self.assertNotEqual(done.returncode, 0)
        self.assertEqual(self.comments(), DISCUSSION)
        self.assertIsNone(self.summary_text())

    def test_the_link_on_the_page_of_the_run_is_on_its_server(self):
        self.env["GITHUB_SERVER_URL"] = "https://github.example.com"
        self.world()
        done = self.comment_on(42, MEASURED)
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(self.summary_text(), "- 对比已评论到 PR：https://github.example.com/owner/repo/pull/42\n")

    def test_without_a_step_summary(self):
        self.env.pop("GITHUB_STEP_SUMMARY")
        self.world()
        done = self.comment_on(7, MEASURED)
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(self.comments(7), [said(BOT, comment(MEASURED))])
        self.assertIsNone(self.summary_text())


TAG = "v1.1.0"
URL = "https://owner.github.io/repo/bench/?env=09a46f86c905&base=v1.0.0&head=v1.1.0"
ANCHOR = '<a name="weflow-download"></a>'
# release-changelog.sh 写出的更新日志
CHANGELOG = "\n".join([
    "### 完成的 issue",
    "**新功能和优化**",
    # 标题里提到的标记在一行的中间，不是这一节的标记
    "- #12 PR 下的基准评论以 `<!-- bench -->` 开头（#15）",
    "",
    "**修复**",
    "- #13 补写性能基准时说明末尾不再多出空行（#16）",
    "",
    "**完整对比**：[v1.0.0...v1.1.0](https://github.com/owner/repo/compare/v1.0.0...v1.1.0)",
])


def published(tag=TAG):
    """release.yml 发布的说明：.github/release-notes.md 填入 tag 和仓库，`{{CHANGELOG}}` 那一行换成更新日志。"""
    text = (ROOT / ".github" / "release-notes.md").read_text(encoding="utf-8")
    lines = text.replace("{{TAG}}", tag).replace("{{REPO}}", "owner/repo").splitlines()
    return "\n".join(CHANGELOG if line == "{{CHANGELOG}}" else line for line in lines) + "\n"


def section(text, base="v1.0.0", url=URL):
    """脚本写的这一节：与 base 对比、查看页的链接和 highlights.md 的内容，夹在两个标记之间。"""
    return "\n".join([
        "<!-- bench -->", "## 性能基准", "",
        f"与 `{base}` 对比。两个版本在同一台自托管 Windows x64 机器上、以合成的基准账号分别测得："
        f"**[在基准测试页查看]({url})**",
        "", text, "<!-- /bench -->"]) + "\n"


def with_section(notes, text):
    """这一节放在下载的锚点之前，与锚点之间空一行。"""
    before, anchor, after = notes.partition(ANCHOR)
    return before + text + "\n" + anchor + after


class ReleaseNotes(Publish):
    """release-bench-notes.sh：把这一节写进发布说明，再次运行时替换它。"""

    def setUp(self):
        super().setUp()
        self.older = published("v1.0.0")
        self.world(releases=[{"tagName": TAG, "body": published()}, {"tagName": "v1.0.0", "body": self.older}])

    def notes(self, text, tag=TAG, url=URL):
        return self.script("release-bench-notes.sh", tag, "v1.0.0", url, self.highlights(text))

    def body(self, tag=TAG):
        return next(r["body"] for r in read_json(self.world_file)["releases"] if r["tagName"] == tag)

    def test_the_section_goes_before_the_downloads(self):
        done = self.notes(MEASURED)
        self.assertEqual(done.returncode, 0, done.stderr)
        expected = with_section(published(), section(MEASURED))
        self.assertEqual(self.calls(), [
            (["release", "view", TAG, "--repo", "owner/repo", "--json", "body", "-q", ".body"], None),
            (["release", "edit", TAG, "--repo", "owner/repo", "--notes-file", "<work>/notes.md"], expected),
        ])
        # 说明的其余部分（更新日志、下载、代码块）原样保留，其他版本的说明不动
        self.assertEqual(self.body(), expected)
        self.assertEqual(self.body("v1.0.0"), self.older)
        self.assertIn("\n\n<!-- bench -->\n## 性能基准\n", expected)
        self.assertIn(f"<!-- /bench -->\n\n{ANCHOR}\n## 下载\n", expected)
        self.assertEqual(self.summary_text(), section(MEASURED))

    def test_running_again_replaces_the_section(self):
        # 先在另一个环境测过，再在新环境重测：只留新的一节；之后重新运行 publish 作业，说明不再变化
        old = URL.replace("09a46f86c905", "5be0c4d1a7f2")
        self.notes(FAILED, url=old)
        self.assertEqual(self.body(), with_section(published(), section(FAILED, url=old)))
        expected = with_section(published(), section(MEASURED))
        for _ in range(2):
            done = self.notes(MEASURED)
            self.assertEqual(done.returncode, 0, done.stderr)
            self.assertEqual(self.body(), expected)
        self.assertEqual(self.summary_text(), section(FAILED, url=old) + section(MEASURED) * 2)

    def test_notes_edited_on_the_web(self):
        # 在网页上改过的说明以 CRLF 换行：读回来替换这一节，写回的说明只用 LF
        edited = with_section(published(), section(FAILED)).replace("\n", "\r\n")
        self.world(releases=[{"tagName": TAG, "body": edited}])
        done = self.notes(MEASURED)
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(self.body(), with_section(published(), section(MEASURED)))

    def test_notes_without_the_download_anchor(self):
        # 没有下载一节的说明：这一节放在最后，与前面的正文之间至少空一行。在网页上改过的说明以 CRLF 换行，
        # 末尾也没有换行
        notes = f"## 更新日志\n\n{CHANGELOG}\n"
        for body in (notes, notes.rstrip("\n").replace("\n", "\r\n")):
            with self.subTest("网页上改过" if "\r" in body else "末尾有换行"):
                self.world(releases=[{"tagName": TAG, "body": body}])
                done = self.notes(MEASURED)
                self.assertEqual(done.returncode, 0, done.stderr)
                before, marker, rest = self.body().partition("<!-- bench -->\n")
                self.assertEqual(marker + rest, section(MEASURED))
                # 只空一行，再次运行时也不再多出空行（#1474）
                self.assertEqual(before, notes.rstrip("\n") + "\n\n")
                first = self.body()
                for _ in range(2):
                    self.assertEqual(self.notes(MEASURED).returncode, 0)
                    self.assertEqual(self.body(), first)

    def test_empty_notes_get_only_the_section(self):
        # 正文为空：这一节前面不空行，再次运行也一样（#1474）
        self.world(releases=[{"tagName": TAG, "body": ""}])
        for _ in range(2):
            done = self.notes(MEASURED)
            self.assertEqual(done.returncode, 0, done.stderr)
            self.assertEqual(self.body(), section(MEASURED))

    def test_a_start_marker_without_its_end_keeps_the_rest(self):
        # 改坏的说明只剩开始标记：只去掉这个标记，后面的内容（包括下载一节）都留着（#1474）
        broken = published().replace(ANCHOR, "<!-- bench -->\n- 旧的\n\n" + ANCHOR)
        self.world(releases=[{"tagName": TAG, "body": broken}])
        done = self.notes(MEASURED)
        self.assertEqual(done.returncode, 0, done.stderr)
        kept = published().replace(ANCHOR, "- 旧的\n\n" + ANCHOR)
        self.assertEqual(self.body(), with_section(kept, section(MEASURED)))

    def test_nothing_changes_without_the_highlights(self):
        # 两份结果不能比较时 cli.mjs 不写 highlights.md
        missing = self.tmp / "compare" / "highlights.md"
        done = self.script("release-bench-notes.sh", TAG, "v1.0.0", URL, missing)
        self.assertNotEqual(done.returncode, 0)
        self.assertIn(str(missing), done.stderr)
        self.assertEqual(self.calls(), [])
        self.assertEqual(self.body(), published())
        self.assertIsNone(self.summary_text())

    def test_a_tag_without_a_release(self):
        done = self.notes(MEASURED, tag="v1.2.0")
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("release not found", done.stderr)
        self.assertEqual([args[:2] for args, _ in self.calls()], [["release", "view"]])
        self.assertEqual(self.body(), published())
        self.assertIsNone(self.summary_text())

    def test_an_edit_that_fails_is_not_shown_as_done(self):
        self.world(releases=[{"tagName": TAG, "body": published()}], failures={"release edit": 1})
        done = self.notes(MEASURED)
        self.assertNotEqual(done.returncode, 0)
        self.assertEqual(self.body(), published())
        self.assertIsNone(self.summary_text())

    def test_without_a_step_summary(self):
        self.env.pop("GITHUB_STEP_SUMMARY")
        done = self.notes(MEASURED)
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(self.body(), with_section(published(), section(MEASURED)))
        self.assertIsNone(self.summary_text())


if __name__ == "__main__":
    unittest.main()
