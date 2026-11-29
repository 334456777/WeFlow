"""list_comments.py 的测试：各种文件里的注释怎样认出来、几行合成一条，以及在一个临时的 git 仓库里分块写出。
在这个文件夹里运行 `python -m unittest`。"""
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import list_comments  # noqa: E402

SCRIPT = HERE / "list_comments.py"


def comments(path, *lines):
    return list_comments.comments(path, "\n".join(lines) + "\n")


class Comments(unittest.TestCase):
    def test_rust(self):
        self.assertEqual(comments(
            "src/lib.rs",
            "//! 模块的文档",
            "//! 第二行",
            "",
            "/// 函数的文档",
            "fn main() {",
            '    let s = "// 字符串里的不是注释";',
            "    let x = 1; // 代码后面的注释",
            "    /* 块注释",
            "     * 第二行",
            "     */",
            '    let y = "a"; let z = "b // 也不是"; // 行尾',
            "}",
        ), [(1, "模块的文档 第二行"), (4, "函数的文档"), (7, "代码后面的注释"), (8, "块注释 第二行"), (11, "行尾")])

    def test_python_and_shell(self):
        self.assertEqual(comments(
            "a.py",
            "#!/usr/bin/env python3",
            '"""模块的说明，',
            '跨两行。"""',
            "import os  # 代码后面的",
            "# 第一行",
            "# 第二行",
            'x = "# 字符串里的"',
        ), [(2, "模块的说明， 跨两行。"), (4, "代码后面的"), (5, "第一行 第二行")])
        self.assertEqual(comments("a.sh", "echo $# ${x#y}  # 参数的个数", 'echo "#"'), [(1, "参数的个数")])

    def test_markup_styles_and_ignore_files(self):
        self.assertEqual(comments("a.html", "<!-- 页面的说明", "     第二行 -->", "<style>", "/* 样式 */", "</style>"),
                         [(1, "页面的说明 第二行"), (4, "样式")])
        # CSS 没有 `//` 注释
        self.assertEqual(comments("a.css", "a { background: url(//cdn.example/x.png); }", "/* 颜色 */"), [(2, "颜色")])
        # 只认整行的注释，行中间的 `#` 是内容
        self.assertEqual(comments("web/.gitignore", "# 编译产物", "dist/", "*.log # 内容"), [(1, "编译产物")])
        self.assertEqual(comments(".npmrc", "; 分号开头", "# 井号开头", "save-exact=true"),
                         [(1, "分号开头 井号开头")])

    def test_powershell_with_a_bom_and_yaml(self):
        text = "\N{ZERO WIDTH NO-BREAK SPACE}# 第一行的注释\n<#\n.SYNOPSIS\n  说明\n#>\n$a = 1 # 行尾\n"
        self.assertEqual(list_comments.comments("x.ps1", text),
                         [(1, "第一行的注释"), (2, ".SYNOPSIS 说明"), (6, "行尾")])
        self.assertEqual(comments("ci.yml", "on: push  # 推送时", "run: echo \"#nope\""), [(1, "推送时")])


class Chunks(unittest.TestCase):
    """在临时的 git 仓库里运行：只列受版本控制、类型对的文件，跳过第三方和生成的文件，按大小分块。"""

    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name).resolve()
        self.env = {**os.environ, "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": str(self.root / "gitconfig")}
        (self.root / "gitconfig").touch()
        self.repo = self.root / "repo"
        self.repo.mkdir()
        self.git("init", "-q")

    def git(self, *args):
        subprocess.run(["git", *args], cwd=self.repo, env=self.env, check=True, capture_output=True)

    def put(self, path, text):
        file = self.repo / path
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(text, encoding="utf-8", newline="\n")

    def test_tracked_comments_in_chunks(self):
        long = "".join(f"x{i} = {i}  # 第 {i} 条注释，写得长一些，让一块装不下全部\n" for i in range(40))
        self.put("tools/long.py", long)
        self.put("crates/a/src/lib.rs", "/// 文档\nfn a() {}\n")
        # 跳过的：第三方的、生成的、不是要列的类型、没有加入版本控制的
        self.put("crates/silk/vendor/x.rs", "// 第三方\n")
        self.put("web/src/api/contract.gen.ts", "// 生成的\n")
        self.put("notes.md", "<!-- Markdown 要整篇读 -->\n")
        self.git("add", ".")
        self.put("new.py", "# 还没加入版本控制\n")
        out = self.root / "out"
        out.mkdir()
        (out / "chunk-99.txt").write_text("上一次的", encoding="utf-8")
        done = subprocess.run([sys.executable, str(SCRIPT), str(out), "1"], cwd=self.repo, env=self.env,
                              capture_output=True, text=True, encoding="utf-8", check=False)
        self.assertEqual(done.returncode, 0, done.stderr)
        chunks = sorted(out.glob("chunk-*.txt"))
        self.assertEqual(done.stdout, f"41 comments from 2 files in {len(chunks)} chunks under {out}\n")
        self.assertGreater(len(chunks), 2)
        self.assertNotIn("chunk-99.txt", [c.name for c in chunks])
        rows = []
        for chunk in chunks:
            data = chunk.read_bytes()
            self.assertLessEqual(len(data), 1024, chunk.name)
            lines = data.decode("utf-8").splitlines()
            # 每块都以文件的标题开头，文件跨块时下一块重复它的标题
            self.assertTrue(lines[0].startswith("== "), chunk.name)
            rows += [line for line in lines if not line.startswith("== ")]
        self.assertEqual(rows[0], "1: 文档")
        self.assertEqual(rows[1:], [f"{i + 1}: 第 {i} 条注释，写得长一些，让一块装不下全部" for i in range(40)])
        listed = "".join(c.read_text(encoding="utf-8") for c in chunks)
        self.assertEqual(listed.count("== crates/a/src/lib.rs"), 1)
        for skipped in ("vendor", "contract.gen.ts", "notes.md", "new.py"):
            self.assertNotIn(skipped, listed)

    def test_usage(self):
        done = subprocess.run([sys.executable, str(SCRIPT)], capture_output=True, text=True, encoding="utf-8",
                              check=False)
        self.assertEqual(done.returncode, 1)
        self.assertIn("用法：list_comments.py", done.stderr)


if __name__ == "__main__":
    unittest.main()
