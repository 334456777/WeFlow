//! 结束测试启动的 `weflow serve`：先像 `systemctl stop`、关闭控制台窗口那样请它退出，等不到再强杀（#1323）。
//!
//! 服务收到请求后先清理（事件流以 `bye` 结束，删除它为返回的文件建的文件夹）再正常退出，
//! 插桩的构建也在这时才写出覆盖率的数据。Unix 上发 SIGTERM；Windows 上服务在自己的进程组里，对这个组发 Ctrl+Break。
//! 测试没有控制台时（如在后台运行），Windows 发不出 Ctrl+Break，这时关闭服务的 stdin：带 `WEFLOW_CANCEL_ON_STDIN` 时，
//! 服务把 stdin 的结束也当作退出的请求。测试进程意外结束时 stdin 同样随之关闭，服务不会留在后台。

use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

/// 请服务退出之后，等它自己退出的最长时间：插桩的构建在负载高时写出覆盖率的数据也要一段时间。
pub(crate) const PATIENCE: Duration = Duration::from_secs(30);

/// Windows 的 `CREATE_NEW_PROCESS_GROUP`：新进程自成一个进程组，组号就是它的进程号。
#[cfg(windows)]
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

/// 让 `cmd` 启动的服务能由 [`end`] 请它退出：Windows 上自成一个进程组；stdin 是测试持有的管道，
/// 关闭它也是退出的请求。
pub(crate) fn prepare(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(cmd, CREATE_NEW_PROCESS_GROUP);
    cmd.stdin(Stdio::piped()).env("WEFLOW_CANCEL_ON_STDIN", "1")
}

/// 像服务管理器那样请 `child`（由 [`prepare`] 过的命令启动）退出：Unix 上发 SIGTERM，
/// Windows 上对它的进程组发 Ctrl+Break。进程已经结束，或者发不出请求（Windows 上测试没有控制台）时返回 `false`。
pub(crate) fn ask_to_end(child: &mut Child) -> bool {
    // 已经回收的进程号可能已经属于别的进程
    if !matches!(child.try_wait(), Ok(None)) {
        return false;
    }
    request(child.id())
}

/// 给进程 `pid` 发 SIGTERM；发出了时返回 `true`。
#[cfg(unix)]
fn request(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    // SAFETY: `kill` 只读它的两个整数参数。`pid` 是这个测试启动、还没有回收的子进程：调用者持有它的 `Child`，
    // 刚看到它仍在运行，所以这个进程号不会属于别的进程。
    unsafe { libc::kill(pid, libc::SIGTERM) == 0 }
}

/// 对组号为 `pid` 的进程组发 Ctrl+Break；发出了时返回 `true`。
#[cfg(windows)]
fn request(pid: u32) -> bool {
    use windows_sys::Win32::System::Console::{GenerateConsoleCtrlEvent, CTRL_BREAK_EVENT};
    // SAFETY: 这个调用只读它的两个整数参数。组号是 `prepare` 让服务自成的进程组，组里只有服务和它启动的进程。
    unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, pid) != 0 }
}

/// 最多等 `within`，返回 `child` 的退出状态；到时它还在运行时为 `None`。
pub(crate) fn wait_for_exit(child: &mut Child, within: Duration) -> Option<ExitStatus> {
    let deadline = Instant::now() + within;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            _ => return None,
        }
    }
}

/// 请 `child` 退出，发不出请求时改为关闭它的 stdin；[`PATIENCE`] 内没有退出再强杀。
/// 返回它自己退出时的状态，强杀的为 `None`。
pub(crate) fn end(child: &mut Child) -> Option<ExitStatus> {
    if let Ok(Some(status)) = child.try_wait() {
        return Some(status);
    }
    if !ask_to_end(child) {
        drop(child.stdin.take());
    }
    if let Some(status) = wait_for_exit(child, PATIENCE) {
        return Some(status);
    }
    let _ = child.kill();
    let _ = child.wait();
    None
}
