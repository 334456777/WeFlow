"""靠手动同步的几份清单是否一致：检查注释写法的文件类型和跳过的文件，在 weflow-trim-prose 的 list_comments.py
（`PATTERNS`、`SKIPPED`）与 `make docs-check`（docs_consistency 的 `comments.rs` 的 `SKIPPED`、`comments/syntax.rs` 的
`Syntax::of`）里相同；docs-check.yml 在推送时的路径（`on.push.paths`）与 PR 上 `changes` 作业的 `case` 相同，
其中注释的文件类型与上面的清单相同，Rust 代码和 Makefile 由 ci.yml 检查。

这几处都不是 Python，这里按它们现在的写法读出清单；读不出来时测试失败，按新的写法改这里的读法。"""
import fnmatch
import importlib.util
import re
import subprocess
import unittest

from common import ROOT

NATIVE = ROOT / "crates" / "weflow-native" / "tests" / "docs_consistency"
WORKFLOWS = ROOT / ".github" / "workflows"
# ci.yml 检查的类型：它们不在 docs-check.yml 的路径里
CI_TYPES = {"*.rs", "Makefile"}


def list_comments():
    spec = importlib.util.spec_from_file_location(
        "list_comments", ROOT / ".agents" / "skills" / "weflow-trim-prose" / "scripts" / "list_comments.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def strings(text):
    return re.findall(r'"([^"\\]*)"', text)


def read(path):
    return path.read_text(encoding="utf-8")


def rust_types():
    """`Syntax::of` 认的文件，写成 list_comments.py 的 `git ls-files` 模式：文件名原样，扩展名写成 `*.<扩展名>`，
    以 `.` 开头的文件名（`.gitignore`）也写成 `*.gitignore`。"""
    text = read(NATIVE / "comments" / "syntax.rs")
    body = text[text.index("pub fn of("):]
    body = body[:body.index("\n    }\n")]
    names, extensions = body.split("rsplit_once('.')", 1)
    found = [f"*{n}" if n.startswith(".") else n for n in strings(names)] + [f"*.{e}" for e in strings(extensions)]
    assert found, "syntax.rs 里没有读出 Syntax::of 认的文件"
    return found


def rust_skipped():
    text = read(NATIVE / "comments.rs")
    match = re.search(r"const SKIPPED: \[&str; (\d+)\] = \[(.*?)\];", text, re.S)
    assert match, "comments.rs 里没有读出 SKIPPED"
    skipped = strings(match[2])
    assert len(skipped) == int(match[1])
    return skipped


def push_paths(workflow):
    """工作流 `on.push.paths` 的各项（跳过注释）。"""
    lines = read(WORKFLOWS / workflow).splitlines()
    paths = []
    for line in lines[lines.index("    paths:") + 1:]:
        if line.strip().startswith("#"):
            continue
        match = re.fullmatch(r' {6}- "(.+)"', line)
        if not match:
            break
        paths.append(match[1])
    assert paths, f"{workflow} 里没有读出 on.push.paths"
    return paths


def case_arms(workflow):
    """`changes` 作业的 `case "$path" in` 里的各个分支：`{分支做的事: [模式]}`。"""
    text = read(WORKFLOWS / workflow).replace("\\\n", " ")
    arms = {}
    for block in re.findall(r'case "\$path" in\n(.*?)\n\s*esac', text, re.S):
        body = "\n".join(line for line in block.splitlines() if not line.strip().startswith("#"))
        for arm in body.split(";;"):
            if ")" in arm:
                patterns, action = arm.split(")", 1)
                arms.setdefault(action.strip(), []).extend(p.strip() for p in patterns.split("|"))
    assert arms, f"{workflow} 里没有读出 changes 作业的 case"
    return arms


def as_case(path):
    """`on.push.paths` 的一项写成 `case` 的模式：`case` 的 `*` 也匹配 `/`。"""
    return path.replace("**", "*")


def starts_on_push(file, paths):
    """推送只改了 `file` 时，`on.push.paths` 为 `paths` 的工作流是否启动：取决于最后一个匹配的项，`!` 开头的是排除。"""
    matched = [p for p in paths if fnmatch.fnmatchcase(file, as_case(p.removeprefix("!")))]
    return bool(matched) and not matched[-1].startswith("!")


class CommentTypes(unittest.TestCase):
    def test_list_comments_and_docs_check_read_the_same_files(self):
        self.assertEqual(sorted(list_comments().PATTERNS), sorted(rust_types()))

    def test_they_skip_the_same_files(self):
        self.assertEqual(list(list_comments().SKIPPED), rust_skipped())

    def test_docs_check_runs_for_every_type_but_those_ci_checks(self):
        comment_types = set(list_comments().PATTERNS) - CI_TYPES
        on_push = {as_case(p) for p in push_paths("docs-check.yml") if p.startswith("**.")}
        on_prs = {p for p in case_arms("docs-check.yml")["docs=true"] if re.fullmatch(r"\*\.\w+", p)}
        self.assertEqual(on_push, comment_types)
        self.assertEqual(on_prs, comment_types)

    def test_ci_checks_the_rust_code_and_the_makefile(self):
        listed = subprocess.run(["git", "ls-files", "-z", "*.rs", "Makefile", "**/Makefile"], cwd=ROOT,
                                capture_output=True, text=True, check=False)
        if listed.returncode:
            self.skipTest(f"git ls-files 不能用：{listed.stderr.strip()}")
        files = [p for p in listed.stdout.split("\0") if p]
        self.assertIn("Makefile", files)
        self.assertGreater(len(files), 100)
        on_push = push_paths("ci.yml")
        self.assertEqual([p for p in files if not starts_on_push(p, on_push)], [],
                         "这些文件不在 ci.yml 的 on.push.paths 里，推送到 main 时没有人检查它们的注释")
        on_prs = case_arms("ci.yml")["code=true"]
        self.assertEqual([p for p in files if not any(fnmatch.fnmatchcase(p, a) for a in on_prs)], [],
                         "这些文件不在 ci.yml 的 changes 作业的 case 里，PR 上没有人检查它们的注释")

    def test_ci_runs_for_rust_code_and_makefiles_in_any_folder(self):
        """新增的顶层目录不用列进 ci.yml：本测试只在改了脚本时运行，路径按目录列时漏掉的要到推送 main
        才看得出（#1568）。"""
        on_push, on_prs = push_paths("ci.yml"), case_arms("ci.yml")["code=true"]
        for file in ("newdir/a.rs", "newdir/src/b.rs", "build.rs", "Makefile", "newdir/Makefile"):
            with self.subTest(file=file):
                self.assertTrue(starts_on_push(file, on_push), "推送到 main 时不运行 ci.yml")
                self.assertTrue(any(fnmatch.fnmatchcase(file, a) for a in on_prs), "PR 上不运行 ci.yml 的作业")


class DocsCheckPaths(unittest.TestCase):
    def test_pushes_and_prs_check_the_same_paths(self):
        arms = case_arms("docs-check.yml")
        on_push = {as_case(p) for p in push_paths("docs-check.yml")}
        docs, scripts = set(arms["docs=true"]), set(arms["scripts=true"])
        self.assertEqual(docs - on_push, set(), "PR 上检查、推送到 main 时不检查的路径")
        # 推送时的路径里其余的只为脚本的测试和工作流的检查而列
        self.assertEqual(on_push - docs - scripts - set(arms["workflows=true"]), set(),
                         "推送到 main 时检查、PR 上不检查的路径")

    def test_every_file_the_workflow_check_reads_starts_the_workflow_on_push(self):
        """actionlint、zizmor 和 shellcheck 检查的文件（`workflows` 的 `case`）都在 `on.push` 的路径里。"""
        on_push = [as_case(p) for p in push_paths("docs-check.yml")]
        arm = case_arms("docs-check.yml")["workflows=true"]
        listed = subprocess.run(["git", "ls-files", "-z"], cwd=ROOT, capture_output=True, text=True, check=False)
        if listed.returncode:
            self.skipTest(f"git ls-files 不能用：{listed.stderr.strip()}")
        files = [f for f in listed.stdout.split("\0") if f and any(fnmatch.fnmatchcase(f, p) for p in arm)]
        self.assertGreater(len(files), 10)
        missed = sorted(f for f in files if not any(fnmatch.fnmatchcase(f, p) for p in on_push))
        self.assertEqual(missed, [], "改了这些文件，推送到 main 时不检查工作流和 shell 脚本")

    def test_every_file_the_script_tests_cover_starts_the_workflow_on_push(self):
        on_push = [as_case(p) for p in push_paths("docs-check.yml")]
        files = set()
        for pattern in case_arms("docs-check.yml")["scripts=true"]:
            if "*" in pattern:
                files |= {p.relative_to(ROOT).as_posix() for p in ROOT.glob(pattern.replace("/*", "/**/*"))
                          if p.is_file() and "__pycache__" not in p.parts}
            else:
                self.assertTrue((ROOT / pattern).is_file(), pattern)
                files.add(pattern)
        self.assertGreater(len(files), 10)
        missed = sorted(f for f in files if not any(fnmatch.fnmatchcase(f, p) for p in on_push))
        self.assertEqual(missed, [], "改了这些文件，推送到 main 时不运行脚本的测试")


if __name__ == "__main__":
    unittest.main()
