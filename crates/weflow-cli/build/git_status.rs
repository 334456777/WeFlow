//! `build.rs` 用来判断工作副本有没有未提交修改的 `git status`。
//!
//! `build.rs` 和 `tests/build_script.rs` 都用 `#[path]` 引入这个文件，因为 `cargo test` 不测试构建脚本。

/// git 命令的参数：工作副本没有修改时它什么也不打印，否则列出修改过的受版本控制的文件。
///
/// `--no-optional-locks` 让 git 不把刷新过的 stat 信息写回索引（`index`）。文件与索引在同一秒内写入的工作副本，
/// 索引里的 stat 信息是过期的；而索引是 `build.rs` 让 cargo 监视的文件：脚本运行的 git 一旦写了它，
/// 构建之后就算作改动，下次构建会再次运行脚本。
pub const DIRTY_CHECK: [&str; 4] = [
    "--no-optional-locks",
    "status",
    "--porcelain",
    "--untracked-files=no",
];
