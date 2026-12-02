//! 正在运行的微信的版本（#1533）。

/// 微信进程 `pid` 的版本，如 `4.1.7.31`：Windows x64 上是它加载的 `Weixin.dll` 的文件版本，macOS 上是它所在的应用包的
/// `Info.plist` 中的版本。只读取系统对这个进程的记录和这些文件，不附加、不读取微信的内存。
///
/// 没有这个进程、它不是微信，或者这个平台上没有读取的办法时为 `None`。
pub fn of_process(pid: u32) -> Option<String> {
    #[cfg(all(windows, target_arch = "x86_64"))]
    let version = crate::windows_db_key::weixin_version(pid).ok();
    #[cfg(target_os = "macos")]
    let version = crate::macos_key_helper::wechat_version(pid);
    #[cfg(not(any(all(windows, target_arch = "x86_64"), target_os = "macos")))]
    let version = {
        let _ = pid;
        None
    };
    version
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 不是微信的进程没有版本。
    #[test]
    fn a_process_that_is_not_wechat_has_no_version() {
        assert_eq!(of_process(std::process::id()), None);
    }
}
