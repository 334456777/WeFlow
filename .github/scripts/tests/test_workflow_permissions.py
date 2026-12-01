"""调用本仓库工作流（`uses: ./.github/workflows/<名>.yml`）的作业给出的权限，不少于被调用的工作流各处要求的权限。

被调用的工作流（工作流级或某个作业的 `permissions:`）要求的权限比调用方给的多时，调用方的工作流文件无效：
它的每次运行一开始就失败（startup failure），不论输入是什么，PR 上的检查也看不出来（#1504）。

工作流不是用 Python 写的，这里按它们现在的写法逐行读出权限：只认块写法的 `permissions:` 和 `permissions: {}`；
读不出来时测试失败，按新的写法改这里的读法。
"""
import re
import unittest

from common import ROOT

WORKFLOWS = ROOT / ".github" / "workflows"
LEVELS = {"none": 0, "read": 1, "write": 2}
JOB = re.compile(r"^  ([A-Za-z0-9_-]+):\s*(#.*)?$")
CALL = re.compile(r"^    uses:\s*\./\.github/workflows/([^\s#]+)")


def code(line):
    """去掉行尾注释后的内容。"""
    return line.split("#", 1)[0].rstrip()


def indent(line):
    return len(line) - len(line.lstrip())


def block(lines, start):
    """`lines[start]` 是一行 `permissions:`，读出它下面缩进更深的 `<权限>: <级别>`；`permissions: {}` 为空。"""
    head = code(lines[start]).strip()
    if head == "permissions: {}":
        return {}
    assert head == "permissions:", f"读不出这种写法的权限：{head}"
    found = {}
    for line in lines[start + 1:]:
        text = code(line)
        if not text.strip():
            continue
        if indent(text) <= indent(lines[start]):
            break
        scope, _, level = text.strip().partition(":")
        assert level.strip() in LEVELS, f"读不出权限的级别：{text.strip()}"
        found[scope.strip()] = level.strip()
    return found


def is_permissions(line):
    return code(line).strip().startswith("permissions:")


def requested(name):
    """工作流里各处 `permissions:` 要求的权限，每种权限取最高的级别。"""
    lines = (WORKFLOWS / name).read_text(encoding="utf-8").splitlines()
    wanted = {}
    for index, line in enumerate(lines):
        if is_permissions(line):
            for scope, level in block(lines, index).items():
                if LEVELS[level] > LEVELS[wanted.get(scope, "none")]:
                    wanted[scope] = level
    return wanted


def calls(name):
    """工作流里调用本仓库工作流的作业，每个是作业名、被调用的工作流和给出的权限组成的三元组。
    作业没有写 `permissions:` 时，给出的是工作流级的权限。"""
    lines = (WORKFLOWS / name).read_text(encoding="utf-8").splitlines()
    top = next((block(lines, i) for i, line in enumerate(lines) if indent(line) == 0 and is_permissions(line)), None)
    jobs = lines.index("jobs:")
    starts = [i for i in range(jobs + 1, len(lines)) if JOB.match(lines[i])] + [len(lines)]
    found = []
    for start, end in zip(starts, starts[1:]):
        body = lines[start:end]
        called = next((m[1] for m in map(CALL.match, body) if m), None)
        if called is None:
            continue
        own = next((block(body, i) for i, line in enumerate(body) if indent(line) == 4 and is_permissions(line)), None)
        granted = own if own is not None else top
        assert granted is not None, f"{name} 的作业 {JOB.match(lines[start])[1]} 没有写明给出的权限"
        found.append((JOB.match(lines[start])[1], called, granted))
    return found


def missing(granted, wanted):
    """`wanted` 中比 `granted` 给的级别高的权限，每个是权限、要求的级别和给出的级别组成的三元组。"""
    return [(scope, level, granted.get(scope, "none")) for scope, level in sorted(wanted.items())
            if LEVELS[level] > LEVELS[granted.get(scope, "none")]]


class CalledWorkflowPermissions(unittest.TestCase):
    def test_reads_the_permissions_of_a_caller_and_a_called_workflow(self):
        lines = [
            "permissions:",
            "  contents: read",
            "",
            "jobs:",
            "  build:",
            "    runs-on: ubuntu-latest",
            "    permissions:",
            "      contents: write   # 推送",
            "      # 只读",
            "      issues: read",
            "    steps: []",
        ]
        self.assertEqual(block(lines, 0), {"contents": "read"})
        self.assertEqual(block(lines, 6), {"contents": "write", "issues": "read"})
        self.assertEqual(block(["permissions: {}"], 0), {})
        with self.assertRaises(AssertionError):
            block(["permissions: write-all"], 0)

    def test_missing_permissions_are_the_ones_given_at_a_lower_level(self):
        granted = {"contents": "write", "pull-requests": "read"}
        wanted = {"contents": "read", "pull-requests": "write", "issues": "read"}
        self.assertEqual(missing(granted, wanted), [("issues", "read", "none"), ("pull-requests", "write", "read")])
        self.assertEqual(missing(granted, {"contents": "write"}), [])

    def test_callers_grant_what_the_called_workflows_request(self):
        checked = []
        for path in sorted(WORKFLOWS.glob("*.yml")):
            for job, called, granted in calls(path.name):
                with self.subTest(workflow=path.name, job=job, called=called):
                    self.assertEqual(missing(granted, requested(called)), [])
                checked.append((path.name, called))
        # release.yml 的 bench 作业调用 bench.yml：读不出这一处时，说明读法跟不上工作流的写法
        self.assertIn(("release.yml", "bench.yml"), checked)


if __name__ == "__main__":
    unittest.main()
