"""用两个假的 weflow 测试 compare_commands.py，不用真实的账号：在这个文件夹里运行 `python -m unittest`。

假的 weflow 是一个 Python 脚本，按测试给的表回答每组参数，并记下收到的参数和环境变量。
"""
import json
import os
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import compare_commands  # noqa: E402

SCRIPT = HERE / "compare_commands.py"
# 假的 weflow：第一个参数是回答表（`参数 → [退出码, 标准输出]`），其余是 compare_commands.py 传来的参数
FAKE = """\
import json, os, sys
table, args = sys.argv[1], sys.argv[2:]
with open(table, encoding="utf-8") as f:
    answers = json.load(f)
with open(table + ".log", "a", encoding="utf-8") as f:
    f.write(json.dumps({"args": args, "home": os.environ.get("WEFLOW_HOME"), "lang": os.environ.get("WEFLOW_LANG")})
            + "\\n")
code, out = answers.get(" ".join(args), [2, "unknown command"])
sys.stdout.write(out)
sys.exit(code)
"""


class Strip(unittest.TestCase):
    def test_keys_that_change_every_run_are_left_out_at_any_depth(self):
        answer = {"success": True, "diagnostics": {"elapsed_ms": 5}, "data": [
            {"username": "a", "updatedAt": 1, "nested": {"createdAt": "x", "keep": [{"elapsed_ms": 1, "n": 2}]}}]}
        self.assertEqual(compare_commands.strip(answer),
                         {"success": True, "data": [{"username": "a", "nested": {"keep": [{"n": 2}]}}]})

    def test_values_keep_their_types(self):
        for a, b in (("1", "1.0"), ("true", "1"), ('"1"', "1"), ("null", "0"), ("[]", "{}")):
            self.assertNotEqual(json.dumps(compare_commands.strip(json.loads(a)), sort_keys=True),
                                json.dumps(compare_commands.strip(json.loads(b)), sort_keys=True), (a, b))


class PickSessions(unittest.TestCase):
    def test_the_first_session_of_each_kind_in_order(self):
        names = ["weixin", "notifymessage", "gh_3dfda90e39d6", "a@openim", "gh_b", "x@chatroom", "f1", "y@chatroom",
                 "f2", "gh_c"]
        self.assertEqual(compare_commands.pick_sessions(names),
                         {"{biz}": "gh_b", "{group}": "x@chatroom", "{friend}": "f1"})

    def test_usernames_are_found_at_any_depth_in_order(self):
        answer = {"data": [{"username": "a", "members": [{"username": "b"}]}, {"username": 3}, {"username": "c"}]}
        self.assertEqual(list(compare_commands.usernames(answer)), ["a", "b", "c"])


class Compare(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name).resolve()
        (self.root / "fake.py").write_text(FAKE, encoding="utf-8")
        self.home = self.root / "home"

    def binary(self, name, answers):
        """按 `answers`（不带 `--json` 的命令 → `(退出码, 回答)`，回答是 JSON 值或文字）回答的假 weflow。"""
        table = self.root / f"{name}.json"
        table.write_text(json.dumps({f"--json {k}": [code, out if isinstance(out, str) else json.dumps(out)]
                                     for k, (code, out) in answers.items()}), encoding="utf-8")
        fake = [sys.executable, str(self.root / "fake.py"), str(table)]
        if os.name == "nt":
            path = self.root / f"{name}.cmd"
            path.write_text("@" + subprocess.list2cmdline(fake) + " %*\r\n", encoding="utf-8")
        else:
            path = self.root / name
            path.write_text("#!/bin/sh\nexec " + " ".join(f"'{a}'" for a in fake) + ' "$@"\n', encoding="utf-8")
            path.chmod(0o755)
        return path

    def compare(self, old, new, commands):
        listed = self.root / "commands.txt"
        listed.write_text(commands, encoding="utf-8")
        return subprocess.run([sys.executable, str(SCRIPT), str(old), str(new), str(self.home), str(listed)],
                              capture_output=True, text=True, encoding="utf-8", check=False)

    def calls(self, name):
        with open(self.root / f"{name}.json.log", encoding="utf-8") as f:
            return [json.loads(line) for line in f]

    def test_each_command_is_counted_and_only_line_numbers_are_printed(self):
        sessions = {"success": True, "data": [{"username": "a", "unread": 2, "updatedAt": 1}],
                    "diagnostics": {"elapsed_ms": 4}}
        old = self.binary("old", {
            "chat sessions --limit 5": (0, sessions),
            "chat messages group a@chatroom --limit 2": (0, {"success": True, "data": [{"localId": 7}]}),
            "stats count": (0, {"success": True, "data": {"count": 1}}),
            "chat search 明天": (1, {"success": False, "error": "no account"}),
            "chat export-stats": (0, "plain text\n"),
            "chat date-counts": (0, "plain text\n"),
            "report annual": (0, {"success": True, "data": {}}),
        })
        new = self.binary("new", {
            # 键的顺序和每次运行都变的键不同，其余相同
            "chat sessions --limit 5": (0, {"diagnostics": {"elapsed_ms": 9}, "data": [
                {"updatedAt": 2, "unread": 2, "username": "a"}], "success": True}),
            "chat messages group a@chatroom --limit 2": (0, {"success": True, "data": [{"localId": 7}]}),
            # `1` 与 `1.0` 不同
            "stats count": (0, {"success": True, "data": {"count": 1.0}}),
            # 两边都失败也算不同
            "chat search 明天": (1, {"success": False, "error": "no account"}),
            "chat export-stats": (0, "plain text\n"),
            "chat date-counts": (0, "other text\n"),
            "report annual": (3, {"success": True, "data": {}}),
        })
        done = self.compare(old, new, "\n".join([
            "# 注释和空行不算命令",
            "chat sessions --limit 5",
            "",
            "  chat messages 'group a@chatroom' --limit 2",
            "stats count",
            "   # 缩进的注释",
            "chat search 明天",
            "chat export-stats",
            "chat date-counts",
            "report annual",
        ]) + "\n")
        self.assertEqual(done.returncode, 1, done.stderr)
        lines = done.stdout.splitlines()
        self.assertEqual(lines[:4], ["  line 5 differs (exit 0 / 0)", "  line 7 differs (exit 1 / 1)",
                                     "  line 9 differs (exit 0 / 0)", "  line 10 differs (exit 0 / 3)"])
        self.assertRegex(lines[4], r"^7 commands: 3 identical, 4 differ; time old \d+\.\ds, new \d+\.\ds$")
        self.assertEqual(len(lines), 5)
        # 输出可以公开：不含命令的参数和回答
        for private in ("a@chatroom", "明天", "username", "plain text", "no account"):
            self.assertNotIn(private, done.stdout)
        # 每条命令带 `--json`，在 WEFLOW_HOME 里以英文运行；参数按 shell 的规则拆分
        first, second = self.calls("old")[:2]
        self.assertEqual(first, {"args": ["--json", "chat", "sessions", "--limit", "5"], "home": str(self.home),
                                 "lang": "en"})
        self.assertEqual(second["args"], ["--json", "chat", "messages", "group a@chatroom", "--limit", "2"])
        self.assertEqual(len(self.calls("new")), 7)

    def test_placeholders_take_sessions_from_the_old_binary_and_are_not_printed(self):
        sessions = {"success": True, "data": [
            {"username": "filehelper"}, {"username": "gh_3dfda90e39d6"}, {"username": "g1@chatroom"},
            {"username": "gh_news"}, {"username": "friend_a"}, {"username": "g2@chatroom"}, {"username": "friend_b"}]}
        answers = {
            "chat sessions": (0, sessions),
            "chat counts g1@chatroom friend_a": (0, {"success": True, "data": {}}),
            "biz messages gh_news --limit 0": (0, {"success": True, "data": []}),
            "report dual generate --friend friend_a": (0, {"success": True, "data": {}}),
        }
        old, new = self.binary("old", answers), self.binary("new", answers)
        done = self.compare(old, new, "chat counts {group} {friend}\nbiz messages {biz} --limit 0\n"
                                      "report dual generate --friend {friend}\n")
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        self.assertTrue(done.stdout.startswith("3 commands: 3 identical, 0 differ; "), done.stdout)
        for private in ("g1@chatroom", "friend_a", "gh_news"):
            self.assertNotIn(private, done.stdout + done.stderr)
        # 会话列表只问旧二进制一次
        self.assertEqual([c["args"] for c in self.calls("old")][0], ["--json", "chat", "sessions"])
        self.assertEqual(len(self.calls("old")), 4)
        self.assertEqual(len(self.calls("new")), 3)

    def test_a_member_and_a_message_are_taken_from_the_group_and_not_printed(self):
        answers = {
            "chat sessions": (0, {"success": True, "data": [{"username": "g1@chatroom"}]}),
            "group members g1@chatroom": (0, {"success": True, "data": {
                "chatroomId": "g1@chatroom", "members": [{"username": "m_one"}, {"username": "m_two"}]}}),
            "chat messages g1@chatroom --limit 5000": (0, {"success": True, "data": [
                {"localId": 4322, "localType": 1, "createTime": 1700000002},
                {"localId": 4321, "localType": 3, "createTime": 1700000001}]}),
            "group member g1@chatroom m_one": (0, {"success": True, "data": {}}),
            "chat message g1@chatroom --local-id 4322 --create-time 1700000002": (0, {"success": True, "data": {}}),
            "chat image-info g1@chatroom 4321 --create-time 1700000001": (0, {"success": True, "data": {}}),
        }
        old, new = self.binary("old", answers), self.binary("new", answers)
        done = self.compare(old, new, "group member {group} {member}\n"
                                      "chat message {group} --local-id {message} --create-time {message_time}\n"
                                      "chat image-info {group} {image} --create-time {image_time}\n")
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        for private in ("g1@chatroom", "m_one", "4321", "4322", "1700000001", "1700000002"):
            self.assertNotIn(private, done.stdout + done.stderr)
        # 没用到的占位符不问
        done = self.compare(old, new, "group member {group} {member}\n")
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        asked = [" ".join(c["args"]) for c in self.calls("old")]
        self.assertEqual(asked.count("--json chat messages g1@chatroom --limit 5000"), 1)

    def test_a_group_without_members_or_messages_stops_before_running_anything(self):
        answers = {
            "chat sessions": (0, {"success": True, "data": [{"username": "g1@chatroom"}]}),
            "group members g1@chatroom": (0, {"success": True, "data": {"members": []}}),
            "chat messages g1@chatroom --limit 5000": (0, {"success": True, "data": []}),
        }
        old, new = self.binary("old", answers), self.binary("new", answers)
        done = self.compare(old, new, "group member {group} {member}\n"
                                      "chat message {group} --local-id {message} --create-time {message_time}\n"
                                      "chat image-info {group} {image} --create-time {image_time}\n")
        self.assertEqual(done.returncode, 1)
        self.assertIn("{member}, {message}, {message_time}, {image}, {image_time}", done.stderr)
        self.assertNotIn("g1@chatroom", done.stdout + done.stderr)
        self.assertFalse((self.root / "new.json.log").exists())

    def test_a_placeholder_without_a_session_stops_before_running_anything(self):
        answers = {"chat sessions": (0, {"success": True, "data": [{"username": "g1@chatroom"}]})}
        old, new = self.binary("old", answers), self.binary("new", answers)
        done = self.compare(old, new, "chat detail {group}\nbiz messages {biz}\n")
        self.assertEqual(done.returncode, 1)
        self.assertIn("{biz}", done.stderr)
        self.assertNotIn("{group}", done.stderr)
        self.assertNotIn("g1@chatroom", done.stdout + done.stderr)
        self.assertEqual(len(self.calls("old")), 1)
        self.assertFalse((self.root / "new.json.log").exists())

    def test_the_same_answers_exit_0(self):
        answers = {"chat sessions": (0, {"success": True, "data": []})}
        done = self.compare(self.binary("old", answers), self.binary("new", answers), "chat sessions\n")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertTrue(re.match(r"^1 commands: 1 identical, 0 differ; ", done.stdout), done.stdout)

    def test_usage(self):
        done = subprocess.run([sys.executable, str(SCRIPT), "only-one"], capture_output=True, text=True,
                              encoding="utf-8", check=False)
        self.assertEqual(done.returncode, 1)
        self.assertIn("用法：compare_commands.py", done.stderr)


if __name__ == "__main__":
    unittest.main()
