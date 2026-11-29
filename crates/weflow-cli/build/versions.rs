//! `build.rs` 写进二进制的两个版本号：取自 git tag 的 weflow 版本，以及同一提交中 `web/package.json` 的网页版本。
//!
//! `build.rs` 和 `tests/build_script.rs` 都用 `#[path]` 引入这个文件，因为 `cargo test` 不测试构建脚本。

use std::path::Path;
use std::process::Command;

/// 在 `dir` 中由 git tag 得到的版本号（`v1.2.3` 得到 `1.2.3`，两个 tag 之间的提交得到 `1.2.3-4-gabc` 这样的版本）：
/// 只看以 `v` 和数字开头的 tag，网页的 `web-v…` 不算。没有这样的 tag、没有 git 或不在仓库里时为 `None`。
pub fn tag_version(dir: &Path) -> Option<String> {
    Command::new("git")
        .current_dir(dir)
        .args(["describe", "--tags", "--match", "v[0-9]*"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .and_then(|t| t.strip_prefix('v').map(str::to_string))
}

/// `web/package.json` 的内容 `text` 中的 `"version"`（取第一个以它开头的行）；没有这一行时为空。
pub fn web_version(text: &str) -> String {
    text.lines()
        .find_map(|line| {
            let rest = line.trim().strip_prefix("\"version\":")?;
            Some(
                rest.trim()
                    .trim_end_matches(',')
                    .trim_matches('"')
                    .to_string(),
            )
        })
        .unwrap_or_default()
}
