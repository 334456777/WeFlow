//! 本机 cargo 的 `rustc-wrapper`：去掉只说明 target 目录在哪里的环境变量，再运行 sccache。
//!
//! sccache 把每个 `CARGO_` 环境变量都算进缓存键（<https://github.com/mozilla/sccache/issues/2494>），设了
//! `CARGO_TARGET_DIR` 的编译换一个目录就一次也命中不了缓存。rustc 不读这些变量，cargo 只是把自己的环境原样传了下去。
//!
//! 安装和使用（Windows，sccache 用 scoop 安装）：
//!
//! ```text
//! RUSTC_WRAPPER= cargo install --path scripts/windows/sccache-wrap
//! ```
//!
//! 再在 `~/.cargo/config.toml` 里写 `[build] rustc-wrapper = '<…>\.cargo\bin\sccache-wrap.exe'`。单条命令里
//! `RUSTC_WRAPPER=`（空值）关掉它。sccache 修好上面的问题以后，可以不用它，直接指向 sccache。

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::{self, Command};

/// 只说明 cargo 写到哪里、不影响 rustc 产物的变量。
const DROPPED: [&str; 2] = ["CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR"];

/// sccache 的位置：`SCCACHE_WRAP_SCCACHE` 给出时用它，否则用 scoop 在更新之间保持不变的路径。
fn sccache() -> PathBuf {
    if let Some(path) = std::env::var_os("SCCACHE_WRAP_SCCACHE") {
        return PathBuf::from(path);
    }
    let home = std::env::var_os("USERPROFILE").unwrap_or_else(|| OsString::from("."));
    [
        home.as_os_str(),
        "scoop".as_ref(),
        "apps".as_ref(),
        "sccache".as_ref(),
        "current".as_ref(),
        "sccache.exe".as_ref(),
    ]
    .iter()
    .collect()
}

fn main() {
    let program = sccache();
    let mut sccache = Command::new(&program);
    sccache.args(std::env::args_os().skip(1));
    for name in DROPPED {
        sccache.env_remove(name);
    }
    let code = match sccache.status() {
        // 没有退出码：被信号结束，包装程序按失败报告
        Ok(status) => status.code().unwrap_or(1),
        Err(error) => {
            eprintln!("sccache-wrap: cannot run {}: {error}", program.display());
            1
        }
    };
    process::exit(code);
}
