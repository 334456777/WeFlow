//! macOS 上从正在运行的微信取得数据库密钥和图片密钥。
//!
//! 代码用 Rust 重写自 WeFlow 桌面版（`hicccc77/WeFlow`，CC BY-NC-SA 4.0，许可证见本目录中的 `LICENSE`）的
//! `xkey_helper`、`libwx_key.dylib` 和 `image_scan_helper`。
//!
//! ARM64 上，`Hook` 先按桌面版的规则扫描微信的代码找到接收数据库密钥的 sink；新版微信里这个形态不存在时，
//! 改为在 `CCKeyDerivationPBKDF` 的桩上设断点。两者都用 `ptrace` 附加到微信并让它停在那里。
//! x86_64 上用 DTrace 从微信对 CommonCrypto 的 `CCKeyDerivationPBKDF` 的调用中读出密钥，不让微信停下。
//! `scan_image_key` 用于图片密钥的内存扫描，`wechat_processes` 列出正在运行的微信。
//!
//! 桌面版的可执行文件用 Mach 异常端口捕获断点，这里的 ARM64 实现则由 `ptrace` 报告断点：进程只在读取密钥时停下，
//! 旧 sink 用与桌面版相同的寄存器规则，PBKDF 桩用与 x86_64 DTrace 相同的参数规则。
//! x86_64 上用 DTrace，是因为强化运行时会拒绝修改线程状态和改写代码。

pub(crate) mod attach;
#[cfg(any(test, target_os = "macos"))]
mod bundle;
#[cfg(all(target_os = "macos", target_arch = "x86_64"))]
mod dtrace;
#[cfg(target_os = "macos")]
mod image_mem;
#[cfg(target_os = "macos")]
mod interrupt;
#[cfg(any(test, all(target_os = "macos", target_arch = "aarch64")))]
mod locator;
#[cfg(any(test, all(target_os = "macos", target_arch = "aarch64")))]
mod macho;
#[cfg(any(test, all(target_os = "macos", target_arch = "aarch64")))]
mod module;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod platform;
#[cfg(target_os = "macos")]
mod process;
#[cfg(target_os = "macos")]
mod task;
#[cfg(test)]
#[cfg(target_os = "macos")]
pub(crate) mod test_processes;

#[cfg(all(target_os = "macos", target_arch = "x86_64"))]
pub use dtrace::DTraceHook;
#[cfg(target_os = "macos")]
pub use image_mem::scan_image_key;
#[cfg(target_os = "macos")]
pub use interrupt::interrupt;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub use platform::Hook;
#[cfg(target_os = "macos")]
pub use process::{wechat_processes, WeChatProcess};

/// 进程 `pid` 所在的应用包的版本；进程不在，或者它不是 [`wechat_processes`] 会列出的主程序时为 `None`。
#[cfg(target_os = "macos")]
pub(crate) fn wechat_version(pid: u32) -> Option<String> {
    let executable = process::executable_path(pid).ok()?;
    process::is_main(&executable)
        .then(|| bundle::read_version(&executable))
        .flatten()
}
