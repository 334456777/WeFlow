"""用假的 `gh` 和 `sleep` 测试 wait-pr.sh：在这个文件夹里运行 `python -m unittest`。
测试要用 bash 和 jq，只在 Linux、macOS 上运行。

假的 `gh` 按测试给的时间线回答：每查一次 PR 的状态，时间线前进一步，`gh pr checks --required` 回答这一步的必需检查；
`-q`（即 `--jq`）交给系统的 jq。`sleep` 只记下等了多久，不真的等。两者都是 shell 脚本：
等满 90 分钟的测试要调用它们几百次。
"""
import json
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
SCRIPT = HERE / "wait-pr.sh"
REQUIRED = ["CI passed", "Docs check passed", "WebUI passed"]
# 第 i 步的回答在 `view-<i>.json`、`checks-<i>.json` 里，`fail-<i>` 存在时这一步查 PR 的状态失败
FAKE_GH = r"""#!/usr/bin/env bash
dir=$FAKE_GH
expr= prev=
for a in "$@"; do
  if [ "$prev" = -q ] || [ "$prev" = --jq ]; then expr=$a; fi
  prev=$a
done
echo "$*" >> "$dir/calls"
step=0
[ -e "$dir/step" ] && read -r step < "$dir/step"
read -r last < "$dir/last"
case "$1 $2" in
  "pr view")
    if [[ " $* " == *" --json baseRefName "* ]]; then
      answer='{"baseRefName":"main"}'
    else
      echo $((step + 1)) > "$dir/step"
      i=$((step < last ? step : last))
      [ -e "$dir/fail-$i" ] && exit 1
      read -r answer < "$dir/view-$i.json"
    fi ;;
  "pr checks")
    i=$((step - 1 < last ? step - 1 : last))
    read -r answer < "$dir/checks-$i.json" ;;
  "api repos/owner/repo/rules/branches/main")
    read -r answer < "$dir/rules.json" ;;
  *)
    echo "fake gh does not know $*" >&2
    exit 2 ;;
esac
printf '%s' "$answer" | jq -r -c "$expr"
"""


@unittest.skipUnless(os.name == "posix" and shutil.which("bash") and shutil.which("jq"), "要 bash、jq 和带 #! 的假命令")
class WaitPr(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name).resolve()
        bin_dir = self.root / "bin"
        bin_dir.mkdir()
        self.command(bin_dir / "gh", FAKE_GH)
        self.command(bin_dir / "sleep", f'#!/bin/sh\necho "$*" >> "{self.root / "slept"}"\n')
        self.env = {**os.environ, "PATH": f"{bin_dir}{os.pathsep}{os.environ['PATH']}", "FAKE_GH": str(self.root)}
        # 目标分支的规则：同一个检查可以出现在几条规则里
        rules = [{"type": "pull_request", "parameters": {}},
                 {"type": "required_status_checks", "parameters": {"required_status_checks": [
                     {"context": c} for c in REQUIRED + ["CI passed"]]}}]
        self.write("rules.json", rules)

    @staticmethod
    def command(path, text):
        path.write_text(text, encoding="utf-8")
        path.chmod(0o755)

    def write(self, name, value):
        (self.root / name).write_text(json.dumps(value), encoding="utf-8")

    def wait(self, *timeline):
        """时间线的每一步：`state`、是否开了自动合并（`auto`）、各个检查的结果（`checks`），或者 `fail`。"""
        for name in ("step", "slept", "calls"):
            (self.root / name).unlink(missing_ok=True)
        (self.root / "last").write_text(str(len(timeline) - 1), encoding="utf-8")
        for i, now in enumerate(timeline):
            if now.get("fail"):
                (self.root / f"fail-{i}").touch()
            self.write(f"view-{i}.json", {"state": now.get("state", "OPEN"),
                                           "autoMergeRequest": {"mergeMethod": "MERGE"} if now.get("auto") else None})
            # `--required` 只列出必需的检查
            self.write(f"checks-{i}.json", [{"name": n, "bucket": b} for n, b in now.get("checks", {}).items()
                                            if n in REQUIRED])
        return subprocess.run(["bash", str(SCRIPT), "1500", "owner/repo"], env=self.env, capture_output=True,
                              text=True, check=False)

    def slept(self):
        path = self.root / "slept"
        return path.read_text(encoding="utf-8").split() if path.exists() else []

    def test_it_waits_until_every_required_check_has_passed(self):
        # 汇总检查要等它的作业开始后才出现：两个已经通过时还不算完；不是必需的检查失败了也接着等
        done = self.wait({"checks": {"CI passed": "pass", "Docs check passed": "pass"}},
                         {"checks": {"CI passed": "pass", "Docs check passed": "pass", "WebUI passed": "pending",
                                     "lint": "fail"}},
                         {"checks": {name: "pass" for name in REQUIRED}})
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(done.stdout,
                         "PR #1500: every required check passed (CI passed,Docs check passed,WebUI passed)\n")
        self.assertEqual(self.slept(), ["30", "30"])
        calls = (self.root / "calls").read_text(encoding="utf-8").splitlines()
        self.assertTrue(calls[1].startswith("api repos/owner/repo/rules/branches/main --jq"), calls[1])

    def test_a_required_check_that_fails_or_is_cancelled(self):
        done = self.wait({"checks": {"CI passed": "fail", "Docs check passed": "cancel", "WebUI passed": "pass"}})
        self.assertEqual((done.returncode, done.stdout), (1, "PR #1500: failed: CI passed, Docs check passed\n"))
        self.assertEqual(self.slept(), [])

    def test_with_auto_merge_it_waits_for_the_merge(self):
        passed = {name: "pass" for name in REQUIRED}
        done = self.wait({"auto": True, "checks": passed}, {"auto": True, "checks": passed},
                         {"state": "MERGED", "checks": passed})
        self.assertEqual((done.returncode, done.stdout), (0, "PR #1500: merged\n"))
        self.assertEqual(self.slept(), ["30", "30"])

    def test_auto_merge_turned_off_while_waiting(self):
        passed = {name: "pass" for name in REQUIRED}
        done = self.wait({"auto": True, "checks": passed}, {"checks": passed})
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertIn("every required check passed", done.stdout)

    def test_a_pr_closed_without_merging(self):
        done = self.wait({"checks": {}}, {"state": "CLOSED"})
        self.assertEqual((done.returncode, done.stdout), (1, "PR #1500: closed without merging\n"))

    def test_a_failed_read_is_not_an_answer(self):
        done = self.wait({"fail": True}, {"checks": {name: "pass" for name in REQUIRED}})
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(self.slept(), ["30"])

    def test_it_gives_up_after_90_minutes(self):
        done = self.wait({"checks": {"CI passed": "pending"}})
        self.assertEqual((done.returncode, done.stdout), (2, "PR #1500: still waiting after 90 minutes\n"))
        self.assertEqual(self.slept(), ["30"] * 180)
        done = self.wait({"auto": True, "checks": {name: "pass" for name in REQUIRED}})
        self.assertEqual(done.returncode, 2)
        self.assertEqual(done.stdout, "PR #1500: every required check passed, but auto-merge has not merged it after "
                                      "90 minutes\n")


if __name__ == "__main__":
    unittest.main()
