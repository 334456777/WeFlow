"""发布包的许可页面（`.github/about/licenses.hbs`）与复制许可文件的 `third-party-licenses.sh` 是否与依赖一致。

脚本只在 release.yml 里运行，复制许可的 crate 已经不是依赖时以 `exit 1` 结束、发版停下；这里在改动 `Cargo.lock`
的 PR 上就查出来。页面链接的每个许可文件都由脚本放进输出目录，脚本放进去的每个文件页面上都有链接。"""
import re
import unittest

from common import ROOT, SCRIPTS

ABOUT = ROOT / ".github" / "about"


def read(path):
    return path.read_text(encoding="utf-8")


def locked_packages():
    names = set(re.findall(r'^name = "([^"]+)"$', read(ROOT / "Cargo.lock"), re.M))
    assert names, "Cargo.lock 里没有读出包名"
    return names


def script():
    return read(SCRIPTS / "third-party-licenses.sh")


def copied():
    """`copy <crate> <源码里的路径> <输出的文件名>`：`{输出的文件名: crate}`。"""
    found = {name: crate for crate, name in re.findall(r"^copy (\S+) '[^']+' (\S+)$", script(), re.M)}
    assert found, "third-party-licenses.sh 里没有读出 copy"
    return found


def written():
    """脚本放进输出目录的许可文件：`copy` 的和直接 `cp` 进 `$OUT` 的。"""
    plain = re.findall(r'^cp \S+ "\$OUT/([^"]+)"$', script(), re.M)
    assert plain, "third-party-licenses.sh 里没有读出 cp"
    return set(plain) | set(copied())


class ThirdPartyLicenses(unittest.TestCase):
    def test_every_crate_the_script_copies_from_is_a_dependency(self):
        packages = locked_packages()
        missing = sorted(crate for crate in copied().values() if crate not in packages)
        self.assertEqual(missing, [], "这些 crate 已经不是依赖，从 third-party-licenses.sh 和 licenses.hbs 里删掉")

    def test_every_crate_the_page_names_is_a_dependency(self):
        named = re.findall(r"built in by the <code>([^<]+)</code> crate", read(ABOUT / "licenses.hbs"))
        self.assertTrue(named, "licenses.hbs 里没有读出内置 C 库的 crate")
        packages = locked_packages()
        self.assertEqual(sorted(c for c in named if c not in packages), [], "licenses.hbs 列出的这些 crate 已经不是依赖")

    def test_the_page_links_the_files_the_script_writes(self):
        linked = set(re.findall(r'<a href="([^"/:#]+\.txt)">', read(ABOUT / "licenses.hbs")))
        self.assertEqual(linked, written())


if __name__ == "__main__":
    unittest.main()
