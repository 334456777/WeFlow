//! 测试目录（`fixture::TestDir`）在丢弃时才删除。静态变量不会被丢弃，
//! 放进去的测试目录每运行一次测试就在系统的临时目录里留下一个（#1744）：
//! 这里扫描各 crate 的 Rust 源码，静态变量的类型里不能出现 `TestDir`。
#![expect(clippy::unwrap_used, reason = "测试辅助函数用 panic 让测试失败")]

use std::path::{Path, PathBuf};

use regex::Regex;

/// 工作区各 crate 所在的目录。
fn crates_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

/// `dir` 及其子目录中的 Rust 源文件，按路径排序；跳过编译产物和第三方代码的目录。
fn rust_files_under(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                if !path.ends_with("target") && !path.ends_with("vendor") {
                    pending.push(path);
                }
            } else if path.extension().is_some_and(|e| e == "rs") {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

#[test]
fn no_static_holds_a_test_dir() {
    // `static 名字: 类型 = …`，类型可以跨行；`thread_local!` 里的声明也是这样写的
    let declaration = Regex::new(r"\bstatic\s+(?:mut\s+)?\w+\s*:([^=;]*)").unwrap();
    let test_dir = Regex::new(r"\bTestDir\b").unwrap();
    let root = crates_dir();
    let mut found = Vec::new();
    for path in rust_files_under(&root) {
        let text = std::fs::read_to_string(&path).unwrap();
        for declared in declaration.captures_iter(&text) {
            if test_dir.is_match(&declared[1]) {
                let start = declared.get(0).unwrap().start();
                let line = text[..start].matches('\n').count() + 1;
                found.push(format!(
                    "{}:{line}",
                    path.strip_prefix(&root).unwrap().display()
                ));
            }
        }
    }
    assert!(
        found.is_empty(),
        "静态变量不会被丢弃，其中的 TestDir 不会删除自己的目录：每个测试持有自己的 TestDir\n{}",
        found.join("\n")
    );
}
