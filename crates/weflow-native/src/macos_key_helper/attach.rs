//! 附加不到进程时，分辨进程已经退出和没有权限（#1466、#1488）。
//!
//! Apple Silicon 上 `task_for_pid` 对这两种情况都返回 `KERN_FAILURE`；Intel 上普通用户运行的 DTrace
//! 在找进程之前就因权限不足退出。所以失败后再用 `kill(pid, 0)` 看进程还在不在：
//! 进程不在时报错带上 [`NO_SUCH_PROCESS`]，调用方据此说明微信已经不在运行，而不是提示用 `sudo` 运行。

/// 进程不存在时，附加的报错以这个前缀开头。
pub(crate) const NO_SUCH_PROCESS: &str = "no_such_process:";

/// 附加失败（`task_for_pid` 或 DTrace）的报错 `detail`：进程不存在（`exists` 为 false）时在前面加上
/// [`NO_SUCH_PROCESS`]。
pub(super) fn attach_error(detail: String, exists: bool) -> String {
    if exists {
        detail
    } else {
        format!("{NO_SUCH_PROCESS}{detail}")
    }
}

/// Apple Silicon 上找 sink（`platform` 的 `locate`）失败的报错 `detail`：
/// - 进程已经不存在（`exists` 为 false）时加上 [`NO_SUCH_PROCESS`]：
///   扫描中途微信退出，读不到它的可执行文件或内存（#1497）；
/// - 进程还在、读不到可执行文件的路径（`CANNOT_GET_EXEC_PATH`）时原样返回，调用方当作还没准备好；
/// - 其余是扫描器的结论，加上 `scan:`（已经有的不重复加）。
#[cfg_attr(
    all(target_os = "macos", target_arch = "x86_64", not(test)),
    expect(dead_code, reason = "只有 Apple Silicon 上找 sink，Intel 上用 DTrace")
)]
pub(super) fn locate_error(detail: String, exists: bool) -> String {
    if !exists {
        attach_error(detail, false)
    } else if detail.starts_with("scan:") || detail.starts_with("CANNOT_GET_EXEC_PATH") {
        detail
    } else {
        format!("scan:{detail}")
    }
}

/// 报错 `message` 是否说明进程不存在；前面可以有 `attach:` 等其他前缀。
pub(crate) fn is_no_such_process(message: &str) -> bool {
    message.contains(NO_SUCH_PROCESS)
}

/// 进程 `pid` 是否存在。`kill(pid, 0)` 只检查、不发送信号：只有 `ESRCH` 说明进程不存在，
/// 普通用户检查其他用户的进程时得到的 `EPERM` 仍算存在。
#[cfg(target_os = "macos")]
pub(super) fn process_exists(pid: u32) -> bool {
    // 超出 `pid_t` 的数不是任何进程的 ID；0 号进程（`kernel_task`）总在，`kill` 的 0 却指本进程组
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    if pid == 0 {
        return true;
    }
    // SAFETY: 信号 0 只检查 `pid` 是否存在、能否接收信号，不发送任何信号。
    if unsafe { libc::kill(pid, 0) } == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 进程不存在时报错带上前缀，从带着其他前缀的报错中也认得出来；进程还在时报错不变，不算不存在。
    #[test]
    fn only_a_missing_process_is_marked() {
        let detail = "task_for_pid(5): (os/kern) failure";
        let gone = attach_error(detail.to_string(), false);
        assert_eq!(gone, "no_such_process:task_for_pid(5): (os/kern) failure");
        assert!(is_no_such_process(&gone));
        assert!(is_no_such_process(&format!("attach:{gone}")));
        let denied = attach_error(detail.to_string(), true);
        assert_eq!(denied, detail);
        assert!(!is_no_such_process(&denied));
        assert!(!is_no_such_process(&format!("attach:{denied}")));
    }

    /// 找 sink 的途中进程退出时，不论哪一步失败都说明进程不存在；进程还在时，读不到可执行文件的路径原样返回，
    /// 其余是扫描器的结论，只加一次 `scan:`（#1497）。
    #[test]
    fn a_failed_scan_is_told_apart_from_a_process_that_left() {
        let path = "CANNOT_GET_EXEC_PATH: pid 42";
        let read = "mach_vm_read_overwrite(1): (os/kern) invalid address";
        let sink = "scan:Sink pattern not found";
        for detail in [path, read, sink] {
            let gone = locate_error(detail.to_string(), false);
            assert_eq!(gone, format!("no_such_process:{detail}"));
            assert!(is_no_such_process(&gone));
        }
        assert_eq!(locate_error(path.to_string(), true), path);
        assert_eq!(locate_error(sink.to_string(), true), sink);
        assert_eq!(locate_error(read.to_string(), true), format!("scan:{read}"));
    }

    /// 本进程、普通用户运行时其他程序的进程都存在，已经退出并被回收的进程和超出 `pid_t` 的 ID 不存在。
    #[cfg(target_os = "macos")]
    #[test]
    fn a_process_exists_until_it_is_gone() {
        use crate::macos_key_helper::test_processes::{gone_pid, Sleeper};

        assert!(process_exists(std::process::id()));
        assert!(process_exists(1), "launchd");
        assert!(process_exists(0), "kernel_task");
        let sleeper = Sleeper::spawn();
        assert!(process_exists(sleeper.pid()));
        assert!(!process_exists(gone_pid()));
        assert!(!process_exists(u32::MAX));
    }
}
