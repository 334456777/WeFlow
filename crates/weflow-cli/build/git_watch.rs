//! `build.rs` 让 cargo 监视的 git 文件：它们变了，说明提交、tag 或修改过的文件变了。
//! 这些文件的位置问 git 得到，因为在链接的 worktree 中 `.git` 是一个文件，它指向的文件夹在别处。
//!
//! `build.rs` 和 `tests/build_script.rs` 都用 `#[path]` 引入这个文件，因为 `cargo test` 不测试构建脚本。

use std::path::{Path, PathBuf};
use std::process::Command;

/// 在 `dir` 中运行 `git <args>` 打印的内容，去掉首尾的空白；没有 git 或 git 失败（如在仓库之外）时为 `None`。
fn git(dir: &Path, args: &[&str]) -> Option<String> {
    Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
}

/// 包含 `dir` 的工作副本中这样一些已存在的文件和文件夹：它们变了，说明版本（tag）、提交或工作副本的状态变了。
/// 在仓库之外为空，那时版本取自 Cargo.toml，不会变。
///
/// worktree 在仓库的 git 文件夹下有自己的 git 文件夹（`HEAD`、`index`），其余的（`refs`、`packed-refs`）
/// 由仓库的 git 文件夹为它的所有 worktree 保存。只列出存在的路径：`rerun-if-changed` 的路径不存在时，
/// cargo 每次构建都会重新运行构建脚本，而浅克隆或刚 fetch 下来的仓库没有 `packed-refs`。
pub fn watched_paths(dir: &Path) -> Vec<PathBuf> {
    let Some((own, common)) = git_dirs(dir) else {
        return Vec::new();
    };
    let mut paths = vec![
        own.join("HEAD"),
        own.join("index"),
        common.join("refs/tags"),
        common.join("packed-refs"),
    ];
    // 提交移动的是 `HEAD` 指向的分支，`HEAD` 本身不变
    if let Some(branch) = git(dir, &["symbolic-ref", "--quiet", "HEAD"]) {
        paths.push(common.join(branch));
    }
    paths.retain(|path| path.exists());
    paths
}

/// 包含 `dir` 的工作副本自己的 git 文件夹，以及它与同一仓库的其他 worktree 共用的 git 文件夹；
/// 主工作副本的这两个是同一个文件夹。
fn git_dirs(dir: &Path) -> Option<(PathBuf, PathBuf)> {
    // `--path-format` 是 git 2.31 才有的：更早的 git 把它原样打印成单独的一行，回答因此不是两行；
    // 这时用第二组参数再问一次，它回答的相对路径在 `dirs_from` 里接到 `dir` 后面
    let attempts: [&[&str]; 2] = [
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-dir",
            "--git-common-dir",
        ],
        &["rev-parse", "--git-dir", "--git-common-dir"],
    ];
    attempts
        .iter()
        .find_map(|args| dirs_from(dir, &git(dir, args)?))
}

/// 在 `dir` 中运行 `git rev-parse --git-dir --git-common-dir` 的回答里的两个文件夹，相对路径以 `dir` 为起点；
/// 回答不是正好两行时为 `None`。
pub fn dirs_from(dir: &Path, answer: &str) -> Option<(PathBuf, PathBuf)> {
    let mut lines = answer.lines();
    let (own, common) = (lines.next()?, lines.next()?);
    if lines.next().is_some() {
        return None;
    }
    Some((dir.join(own), dir.join(common)))
}
