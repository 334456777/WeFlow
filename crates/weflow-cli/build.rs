//! 给二进制写入版本号（取自 git tag）、构建信息（提交和时间）和它对应的网页版本（取自 `web/package.json`），
//! 并在 Windows 上把主线程的栈设为 8 MiB。

use std::path::Path;
use std::process::Command;
use std::time::SystemTime;

#[path = "build/git_status.rs"]
mod git_status;
#[path = "build/git_watch.rs"]
mod git_watch;
#[path = "build/utc.rs"]
mod utc;

fn run(cmd: &str, args: &[&str]) -> Option<String> {
    Command::new(cmd)
        .args(args)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
}

/// 取自 git tag 的版本号（`v1.2.3` 得到 `1.2.3`，两个 tag 之间的提交得到 `1.2.3-4-gabc` 这样的版本），
/// 取不到时用 Cargo.toml 的版本。
fn tag_version() -> String {
    run("git", &["describe", "--tags", "--match", "v[0-9]*"])
        .and_then(|t| t.strip_prefix('v').map(str::to_string))
        .unwrap_or_else(|| std::env::var("CARGO_PKG_VERSION").unwrap_or_default())
}

/// web/package.json 的 `"version"`（取第一个以它开头的行），没有这个文件或字段时为空。
fn web_version() -> String {
    let text = std::fs::read_to_string("../../web/package.json").unwrap_or_default();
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

fn main() {
    println!("cargo:rustc-env=WEFLOW_VERSION={}", tag_version());
    let commit = run("git", &["rev-parse", "--short", "HEAD"]).unwrap_or_else(|| "unknown".into());
    let dirty = run("git", &git_status::DIRTY_CHECK).is_some_and(|s| !s.is_empty());
    let stamp = utc::utc_stamp(SystemTime::now()).unwrap_or_else(|| "unknown".into());
    println!(
        "cargo:rustc-env=WEFLOW_BUILD_INFO={commit}{} {stamp}",
        if dirty { "-dirty" } else { "" }
    );
    // 主线程的栈设为 8 MiB，与 Linux 和 macOS 相同：Windows 只给 1 MiB，
    // 调试构建中 clap 派生出的命令树（`serve` 还会再建一次）和各命令的 future 会超出这个大小
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        match std::env::var("CARGO_CFG_TARGET_ENV").as_deref() {
            Ok("msvc") => println!("cargo:rustc-link-arg-bin=weflow=/STACK:8388608"),
            Ok("gnu") => println!("cargo:rustc-link-arg-bin=weflow=-Wl,--stack,8388608"),
            _ => {}
        }
    }
    // `serve` 默认显示的网页版本（#148）：同一提交中 web/ 的版本，与这个二进制一起测试
    println!("cargo:rustc-env=WEFLOW_WEB_VERSION={}", web_version());
    println!("cargo:rerun-if-changed=../../web/package.json");
    for path in git_watch::watched_paths(Path::new(".")) {
        println!("cargo:rerun-if-changed={}", path.display());
    }
    println!("cargo:rerun-if-changed=src");
}
