//! 在默认浏览器中打开一个网页的地址。

use std::process::{Command, Stdio};

/// 在默认浏览器中打开 `url`。地址作为单独的一个参数交给系统的打开程序，不经过 shell，
/// 其中的 `&`、`%` 等字符没有别的含义：Windows 上是 `rundll32 url.dll,FileProtocolHandler`，macOS 上是 `open`，
/// 其他系统上是 `xdg-open`。
///
/// # Errors
///
/// 启动不了打开程序时，例如没有桌面的 Linux 上没有 `xdg-open`；打开程序启动之后浏览器没有打开不算错误。
pub(crate) fn open(url: &str) -> std::io::Result<()> {
    let mut opener = if cfg!(windows) {
        let mut cmd = Command::new("rundll32");
        cmd.args(["url.dll,FileProtocolHandler", url]);
        cmd
    } else if cfg!(target_os = "macos") {
        let mut cmd = Command::new("open");
        cmd.arg(url);
        cmd
    } else {
        let mut cmd = Command::new("xdg-open");
        cmd.arg(url);
        cmd
    };
    let mut child = opener
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    // 在另一个线程里等待打开浏览器的进程：它交出地址后就结束，等待它才能回收；
    // 不等待时，在 Unix 上它会在服务运行期间一直是僵尸进程
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}
