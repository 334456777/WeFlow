//! 获取数据库密钥，每个平台各有一份 [`WxKey`] 的实现。

use anyhow::Result;

/// 没有实现的平台上的数据库密钥获取：`is_available` 为 `false`，`key db` 会报告这一点。
#[cfg(not(any(
    windows,
    target_os = "macos",
    all(target_os = "linux", target_arch = "x86_64")
)))]
#[derive(Clone, Copy, Debug)]
pub struct WxKey;

#[cfg(not(any(
    windows,
    target_os = "macos",
    all(target_os = "linux", target_arch = "x86_64")
)))]
impl WxKey {
    /// 这个平台的取钥实现。
    ///
    /// # Errors
    ///
    /// 总是返回 `Ok`。
    pub fn new() -> Result<Self> {
        Ok(Self)
    }

    /// 总是 `false`：这个平台不支持获取数据库密钥。
    pub fn is_available(&self) -> bool {
        false
    }

    /// 总是失败：这个平台不支持获取数据库密钥。
    ///
    /// # Errors
    ///
    /// 总是返回 [`DbKeyError::Other`]。
    pub fn get_db_key_with_tick(
        &self,
        _pid: u32,
        _timeout: std::time::Duration,
        _on_status: &mut dyn FnMut(&str, i32),
        _on_tick: &mut dyn FnMut(u64),
    ) -> std::result::Result<String, DbKeyError> {
        Err(DbKeyError::Other(
            "database-key extraction is not available on this platform".into(),
        ))
    }
}

/// Windows 上的数据库密钥获取：在微信进程中挂钩，用户登录时截获密钥。
#[cfg(windows)]
#[derive(Clone, Copy, Debug)]
pub struct WxKey;

#[cfg(windows)]
impl WxKey {
    /// 这个平台的取钥实现。
    ///
    /// # Errors
    ///
    /// 总是返回 `Ok`。
    pub fn new() -> Result<Self> {
        Ok(Self)
    }
    /// 这个构建能否获取密钥：只有 x64 能。
    pub fn is_available(&self) -> bool {
        cfg!(target_arch = "x86_64")
    }
    /// 挂钩微信进程 `pid`，最多等待 `timeout`，得到 64 个小写十六进制字符的密钥。
    ///
    /// `on_status` 收到每一步的消息和级别（0 为信息，1 为进度，2 为失败时的诊断）；
    /// `on_tick` 在剩余秒数变化时收到剩余的秒数。
    ///
    /// # Errors
    ///
    /// 返回 [`DbKeyError`]：进程无法打开或还没准备好、超时没有得到密钥，或者被中断。
    pub fn get_db_key_with_tick(
        &self,
        pid: u32,
        timeout: std::time::Duration,
        on_status: &mut dyn FnMut(&str, i32),
        on_tick: &mut dyn FnMut(u64),
    ) -> std::result::Result<String, DbKeyError> {
        #[cfg(target_arch = "x86_64")]
        {
            let start = std::time::Instant::now();
            let mut hook = crate::windows_db_key::Hook::start(pid).map_err(|error| {
                let error = error.to_string();
                if error == "interrupted by user" {
                    DbKeyError::Interrupted
                } else if error.contains("ACCESS_DENIED") {
                    DbKeyError::AccessDenied(error)
                } else if error.contains("is not loaded yet") || error.contains("os error 24") {
                    DbKeyError::NotReady(error)
                } else {
                    DbKeyError::Other(error)
                }
            })?;
            on_status(&format!("WeChat version {}", hook.version), 0);
            on_status("Hook installed; log in to WeChat now", 1);
            let mut last_tick = u64::MAX;
            while start.elapsed() < timeout {
                let left = timeout.saturating_sub(start.elapsed()).as_secs();
                if left != last_tick {
                    last_tick = left;
                    on_tick(left);
                }
                if let Some(key) = hook.poll().map_err(|e| {
                    if e.to_string() == "interrupted by user" {
                        DbKeyError::Interrupted
                    } else {
                        DbKeyError::Other(e.to_string())
                    }
                })? {
                    hook.cleanup()
                        .map_err(|e| DbKeyError::Other(e.to_string()))?;
                    on_status("key obtained", 1);
                    return Ok(key);
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            hook.cleanup()
                .map_err(|e| DbKeyError::Other(e.to_string()))?;
            let diagnostics = hook.diagnostics();
            on_status(
                &format!(
                    "Capture diagnostics: {}",
                    serde_json::to_string(&diagnostics).unwrap_or_default()
                ),
                2,
            );
            Err(DbKeyError::Timeout)
        }
        #[cfg(not(target_arch = "x86_64"))]
        {
            let _ = (pid, timeout, on_status, on_tick);
            Err(DbKeyError::Other(
                "Windows database-key extraction requires x64".into(),
            ))
        }
    }
}

/// Linux x64 上的数据库密钥获取：用 `ptrace` 让微信停在接收密钥的位置。
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[derive(Clone, Copy, Debug)]
pub struct WxKey;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
impl WxKey {
    /// 这个平台的取钥实现。
    ///
    /// # Errors
    ///
    /// 总是返回 `Ok`。
    pub fn new() -> Result<Self> {
        Ok(Self)
    }

    /// 总是 `true`。
    pub fn is_available(&self) -> bool {
        true
    }

    /// 读取微信的 ELF 映像，用 ptrace 附加到进程上，等待密钥。
    ///
    /// # Errors
    ///
    /// 返回 [`DbKeyError`]：无法附加到进程、进程还没准备好、超时没有得到密钥，或者被中断。
    pub fn get_db_key_with_tick(
        &self,
        pid: u32,
        timeout: std::time::Duration,
        on_status: &mut dyn FnMut(&str, i32),
        on_tick: &mut dyn FnMut(u64),
    ) -> std::result::Result<String, DbKeyError> {
        let mut hook = crate::linux_key_helper::Hook::start(pid).map_err(db_key_error)?;
        on_status("Hook installed; log in to WeChat now", 1);
        match hook.wait(timeout, on_tick) {
            Ok(key) => {
                on_status("key obtained", 1);
                Ok(key)
            }
            Err(error) => Err(db_key_error(error)),
        }
    }
}

/// 按报错的文字判断 Linux 取钥失败的种类。
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn db_key_error(message: String) -> DbKeyError {
    if message == "interrupted by user" {
        DbKeyError::Interrupted
    } else if message == "Timeout waiting for 32-byte key" {
        DbKeyError::Timeout
    } else if message.contains("Failed to attach to any thread")
        || message.contains("ACCESS_DENIED")
    {
        DbKeyError::AccessDenied(message)
    } else if message == "CANNOT_GET_EXEC_PATH"
        || message == "CANNOT_GET_BASE_ADDR"
        || message.contains("Failed to open task directory")
    {
        DbKeyError::NotReady(message)
    } else {
        DbKeyError::Other(message)
    }
}

/// macOS 上的数据库密钥获取：x86_64 上用 DTrace，ARM64 上用 `ptrace` 停在密钥的 sink 处。
#[cfg(target_os = "macos")]
#[derive(Clone, Copy, Debug)]
pub struct WxKey;

#[cfg(target_os = "macos")]
impl WxKey {
    /// 这个平台的取钥实现。
    ///
    /// # Errors
    ///
    /// 总是返回 `Ok`。
    pub fn new() -> Result<Self> {
        Ok(Self)
    }

    /// 总是 `true`。
    pub fn is_available(&self) -> bool {
        true
    }

    /// x86_64 上由 DTrace 监视微信对 CommonCrypto 的 `CCKeyDerivationPBKDF` 的调用，从中得到密钥；
    /// ARM64 上由 Rust 写的扫描器找到数据库密钥的 sink，再用 `ptrace` 让微信停在那里。
    ///
    /// # Errors
    ///
    /// 返回 [`DbKeyError`]：无法附加到进程或权限不足、找不到 sink、超时没有得到密钥，或者被中断。
    pub fn get_db_key_with_tick(
        &self,
        pid: u32,
        timeout: std::time::Duration,
        on_status: &mut dyn FnMut(&str, i32),
        on_tick: &mut dyn FnMut(u64),
    ) -> std::result::Result<String, DbKeyError> {
        #[cfg(target_arch = "x86_64")]
        {
            let mut hook =
                crate::macos_key_helper::DTraceHook::start(pid).map_err(macos_db_key_error)?;
            on_status("Hook installed; log in to WeChat now", 1);
            match hook.wait(timeout, on_tick) {
                Ok(key) => {
                    on_status("key obtained", 1);
                    Ok(key)
                }
                Err(error) => Err(macos_db_key_error(error)),
            }
        }
        #[cfg(target_arch = "aarch64")]
        {
            let mut hook =
                crate::macos_key_helper::Hook::start(pid, timeout).map_err(macos_db_key_error)?;
            on_status("Hook installed; log in to WeChat now", 1);
            match hook.wait(on_tick) {
                Ok(key) => {
                    on_status("key obtained", 1);
                    Ok(key)
                }
                Err(error) => Err(macos_db_key_error(error)),
            }
        }
    }
}

/// 按报错的文字判断 macOS 取钥失败的种类。
#[cfg(any(target_os = "macos", test))]
fn macos_db_key_error(message: String) -> DbKeyError {
    if message == "interrupted by user" {
        DbKeyError::Interrupted
    } else if crate::macos_key_helper::attach::is_no_such_process(&message) {
        DbKeyError::NoSuchProcess(message)
    } else if message.starts_with("HOOK_TIMEOUT") {
        DbKeyError::Timeout
    } else if let Some(reason) = message.strip_prefix("scan:") {
        DbKeyError::Unsupported(reason.to_string())
    } else if message.starts_with("dtrace_privileges") {
        DbKeyError::AccessDenied(message)
    } else if message.starts_with("dtrace_probe") {
        DbKeyError::Unsupported(message)
    } else if message.starts_with("dtrace_start_failed") {
        DbKeyError::Other(message)
    } else if message.contains("task_for_pid")
        || message.contains("ptrace_attach_failed")
        || message.contains("ATTACH_FAILED")
    {
        DbKeyError::AccessDenied(message)
    } else if message.contains("CANNOT_GET_EXEC_PATH") || message.contains("attach_wait_timeout") {
        DbKeyError::NotReady(message)
    } else {
        DbKeyError::Other(message)
    }
}

/// 没有取得数据库密钥的原因。
#[derive(Debug, PartialEq, Eq)]
pub enum DbKeyError {
    /// 无法打开微信进程（需要管理员权限，或者安全软件阻止了访问）。
    AccessDenied(String),
    /// 没有这个进程：微信已经退出（macOS，#1466）。
    NoSuchProcess(String),
    /// 超时前没有得到密钥：用户没有登录，或者微信没有用到密钥。
    Timeout,
    /// 运行被中断（Ctrl+C）。
    Interrupted,
    /// 微信刚刚启动，模块还没准备好，无法检查。
    NotReady(String),
    /// 在这个版本的微信里找不到可以停下的位置（macOS：没有可扫描的模块，或者模块中没有接收数据库密钥的调用）：
    /// 再试一次结果也一样（#806）。
    Unsupported(String),
    /// 其他失败，内容是取钥代码给出的报错。
    Other(String),
}

impl std::fmt::Display for DbKeyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AccessDenied(d) => write!(f, "access denied: cannot open the WeChat process: {d}"),
            Self::NoSuchProcess(d) => write!(f, "no such process: {d}"),
            Self::Timeout => write!(f, "timed out waiting for the key; log in to WeChat, or restart it, while the command is running"),
            Self::Interrupted => write!(f, "interrupted by user"),
            Self::NotReady(m) | Self::Unsupported(m) | Self::Other(m) => write!(f, "{m}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// macOS 取钥代码（`macos_key_helper::platform`）的报错，以及每一条被判断成的种类（#806）。
    #[test]
    fn the_macos_hooks_failures_are_told_apart() {
        let kind = |m: &str| macos_db_key_error(m.to_string());
        for scan in [
            "scan:No suitable module found: neither wechat.dylib nor a WeChat binary over 100MB",
            "scan:Both wechat.dylib and the main binary are over 100MB, so which to scan is ambiguous",
            "scan:Sink pattern not found",
        ] {
            assert_eq!(
                kind(scan),
                DbKeyError::Unsupported(scan["scan:".len()..].to_string())
            );
        }
        assert!(matches!(
            kind("attach:task_for_pid(5): (os/kern) failure"),
            DbKeyError::AccessDenied(_)
        ));
        assert!(matches!(
            kind("attach_wait_timeout"),
            DbKeyError::NotReady(_)
        ));
        assert_eq!(kind("HOOK_TIMEOUT"), DbKeyError::Timeout);
        assert_eq!(kind("HOOK_TIMEOUT:no_breakpoint_hit"), DbKeyError::Timeout);
        assert_eq!(kind("interrupted by user"), DbKeyError::Interrupted);
        for other in [
            "patch_breakpoint_failed:ptrace_word:-1",
            "thread_get_state(5): (os/kern) failure",
            "process_died_while_waiting",
        ] {
            assert_eq!(kind(other), DbKeyError::Other(other.to_string()));
        }
        for denied in [
            "ptrace_attach_failed:Operation not permitted (os error 1)",
            "ERROR:ATTACH_FAILED:task_for_pid(5): (os/kern) failure",
        ] {
            assert_eq!(kind(denied), DbKeyError::AccessDenied(denied.to_string()));
        }
        // 已经退出的进程同样取不到 task 端口，但不是没有权限（#1466）
        for gone in [
            "attach:no_such_process:task_for_pid(5): (os/kern) failure",
            "ERROR:ATTACH_FAILED:no_such_process:task_for_pid(5): (os/kern) failure",
        ] {
            assert_eq!(kind(gone), DbKeyError::NoSuchProcess(gone.to_string()));
        }
        assert_eq!(
            kind("attach:no_such_process:task_for_pid(5): (os/kern) failure").to_string(),
            "no such process: attach:no_such_process:task_for_pid(5): (os/kern) failure"
        );
        assert_eq!(
            kind("CANNOT_GET_EXEC_PATH: pid 42"),
            DbKeyError::NotReady("CANNOT_GET_EXEC_PATH: pid 42".into())
        );
    }

    /// Intel Mac 上 DTrace 的报错（`macos_key_helper::dtrace` 的 `classify_failure`）被判断成的种类，
    /// 以及给用户看的文字：权限不足是没有权限，探针与这个微信不匹配是不支持（再试也一样），
    /// DTrace 启动不了或退出是其他失败。
    #[test]
    fn the_dtrace_failures_are_told_apart() {
        let kind = |m: &str| macos_db_key_error(m.to_string());
        let privileges =
            "dtrace_privileges:dtrace: failed to initialize dtrace: DTrace requires additional privileges";
        assert_eq!(
            kind(privileges),
            DbKeyError::AccessDenied(privileges.to_string())
        );
        assert_eq!(
            kind(privileges).to_string(),
            format!("access denied: cannot open the WeChat process: {privileges}")
        );
        let probe = "dtrace_probe:dtrace: invalid probe specifier pid$target::CCKeyDerivationPBKDF:entry: probe description pid42::CCKeyDerivationPBKDF:entry does not match any probes";
        assert_eq!(kind(probe), DbKeyError::Unsupported(probe.to_string()));
        assert_eq!(kind(probe).to_string(), probe);
        for other in [
            "dtrace_start_failed:No such file or directory (os error 2)",
            "dtrace_exited:exit status: 1",
            "dtrace_wait_failed:Interrupted system call (os error 4)",
        ] {
            assert_eq!(kind(other), DbKeyError::Other(other.to_string()));
        }
    }

    /// 经公开的入口在不是微信的进程上取钥（Apple Silicon）：已经退出的进程取不到 task 端口，判断为进程不存在
    /// （#1466）；普通用户运行时其他程序的进程也取不到，判断为没有权限；本进程取得到，但其中没有微信的模块，
    /// 判断为不支持。都在挂钩之前失败，不报告「已挂钩」。
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[test]
    fn a_process_that_is_gone_or_is_not_wechat_gives_no_key_on_apple_silicon() {
        use crate::macos_key_helper::test_processes::{gone_pid, running_as_root, Sleeper};

        let wxkey = WxKey::new().unwrap();
        assert!(wxkey.is_available());
        let mut statuses = Vec::new();
        let mut get = |pid: u32| {
            wxkey.get_db_key_with_tick(
                pid,
                std::time::Duration::from_secs(1),
                &mut |message, level| statuses.push((message.to_string(), level)),
                &mut |_| {},
            )
        };
        assert_eq!(
            get(gone_pid()),
            Err(DbKeyError::NoSuchProcess(
                "attach:no_such_process:task_for_pid(5): (os/kern) failure".into()
            ))
        );
        let denied = Err(DbKeyError::AccessDenied(
            "attach:task_for_pid(5): (os/kern) failure".into(),
        ));
        if !running_as_root() {
            let sleeper = Sleeper::spawn();
            assert_eq!(get(sleeper.pid()), denied);
        }
        assert_eq!(
            get(std::process::id()),
            Err(DbKeyError::Unsupported(
                "No suitable module found: neither wechat.dylib nor a WeChat binary over 100MB"
                    .into()
            ))
        );
        assert!(statuses.is_empty(), "{statuses:?}");
    }

    /// Linux 取钥代码（`linux_key_helper::platform`）的每一种报错被判断成的种类，以及给用户看的文字。
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    #[test]
    fn the_linux_hooks_failures_are_told_apart() {
        let kind = |m: &str| db_key_error(m.to_string());
        assert_eq!(kind("interrupted by user"), DbKeyError::Interrupted);
        assert_eq!(kind("Timeout waiting for 32-byte key"), DbKeyError::Timeout);
        let denied = "Failed to attach to any thread; permission may be denied.";
        assert_eq!(kind(denied), DbKeyError::AccessDenied(denied.to_string()));
        assert_eq!(
            kind(denied).to_string(),
            format!("access denied: cannot open the WeChat process: {denied}")
        );
        for not_ready in [
            "CANNOT_GET_EXEC_PATH",
            "CANNOT_GET_BASE_ADDR",
            "Failed to open task directory.",
        ] {
            assert_eq!(kind(not_ready), DbKeyError::NotReady(not_ready.to_string()));
            assert_eq!(kind(not_ready).to_string(), not_ready);
        }
        for other in [
            "String not found in .rodata.",
            "Failed to find function prologue.",
            "All threads exited or crashed.",
            "No such process (os error 3)",
        ] {
            assert_eq!(kind(other), DbKeyError::Other(other.to_string()));
        }
        assert!(DbKeyError::Timeout
            .to_string()
            .starts_with("timed out waiting for the key; log in to WeChat"));
    }

    /// 经公开的入口在不是微信的进程上取钥：进程不存在时判断为还没准备好（读不到它的可执行文件），
    /// 不是微信的进程得到扫描器的报错；两种都在挂钩之前失败，不报告「已挂钩」（#796）。
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    #[test]
    fn a_process_that_is_gone_or_is_not_wechat_gives_no_key() {
        let wxkey = WxKey::new().unwrap();
        assert!(wxkey.is_available());
        let mut statuses = Vec::new();
        let mut get = |pid: u32| {
            wxkey.get_db_key_with_tick(
                pid,
                std::time::Duration::from_secs(1),
                &mut |message, level| statuses.push((message.to_string(), level)),
                &mut |_| {},
            )
        };
        assert_eq!(
            get(0),
            Err(DbKeyError::NotReady("CANNOT_GET_EXEC_PATH".into()))
        );
        let mut sleeper = std::process::Command::new("sleep")
            .arg("60")
            .stdin(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let not_wechat = get(sleeper.id());
        let _ = sleeper.kill();
        let _ = sleeper.wait();
        assert_eq!(
            not_wechat,
            Err(DbKeyError::Other("String not found in .rodata.".into()))
        );
        assert!(statuses.is_empty(), "{statuses:?}");
    }
}
