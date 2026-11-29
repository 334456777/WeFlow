//! 按映像名查找运行中的进程、读取进程的命令行，以及判断进程号是否仍在运行。
//!
//! Windows 上的进程列表来自 Tool Help 的进程快照（`CreateToolhelp32Snapshot`）。

/// 进程 `pid` 是否可能仍在运行。只有系统明确回答「没有这个进程」时才为 `false`：其他用户的进程、读不懂的回答、
/// 没有检查办法的平台都为 `true`，这样为 `pid` 做清理的调用方就不会动它的文件。进程号被重新使用时也为 `true`。
#[cfg(windows)]
pub fn may_be_running(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, ERROR_INVALID_PARAMETER, STILL_ACTIVE,
    };
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    // SAFETY: 打开查询 `pid` 的句柄，下面会关闭；没有这个进程时得到空指针
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        // SAFETY: 没有前提条件；紧接着失败的调用读取
        return unsafe { GetLastError() } != ERROR_INVALID_PARAMETER;
    }
    let mut code = 0u32;
    // SAFETY: `handle` 以查询权限打开，`code` 是可以写入的有效 u32
    let read = unsafe { GetExitCodeProcess(handle, &raw mut code) } != 0;
    // SAFETY: 句柄是这里打开的，只关闭一次
    unsafe { CloseHandle(handle) };
    // 已退出的进程在还有其他句柄指向它时仍能打开；以 STILL_ACTIVE 为退出码退出的进程会被当作仍在运行
    !read || i32::try_from(code).is_ok_and(|code| code == STILL_ACTIVE)
}

/// 进程 `pid` 是否可能仍在运行，规则见 Windows 版。`kill(pid, 0)` 只检查、不发送信号。
#[cfg(unix)]
pub fn may_be_running(pid: u32) -> bool {
    // 0 和负数指的是进程组，不是某个进程
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    if pid <= 0 {
        return false;
    }
    // SAFETY: 信号 0 只检查 `pid` 是否存在、能否接收信号，不发送任何信号
    if unsafe { libc::kill(pid, 0) } == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

/// 进程 `pid` 是否可能仍在运行：这个平台上没有检查办法，总是 `true`。
#[cfg(not(any(windows, unix)))]
pub fn may_be_running(_pid: u32) -> bool {
    true
}

/// `(映像名, pid)` 条目中映像名是 `images` 之一（不分 ASCII 大小写）的进程号。
/// 按 `images` 的顺序分组，每组内按 `entries` 的顺序（即系统列出的顺序）。
#[cfg(any(windows, test))]
fn pick_pids(entries: impl IntoIterator<Item = (String, u32)>, images: &[&str]) -> Vec<u32> {
    let mut found: Vec<(usize, u32)> = entries
        .into_iter()
        .filter_map(|(name, pid)| {
            let rank = images
                .iter()
                .position(|image| image.eq_ignore_ascii_case(&name))?;
            Some((rank, pid))
        })
        .collect();
    // 稳定排序：同一映像名内保持系统给出的顺序
    found.sort_by_key(|(rank, _)| *rank);
    found.into_iter().map(|(_, pid)| pid).collect()
}

/// 一个运行中的进程：可执行文件名、进程号和父进程号。
#[cfg(windows)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Process {
    /// 可执行文件名，如 `Weixin.exe`。
    pub image: String,
    /// 进程号。
    pub pid: u32,
    /// 父进程的进程号。
    pub parent: u32,
}

/// 运行中的进程，按系统列出的顺序。读不了进程列表时为空。
#[cfg(windows)]
pub fn processes() -> Vec<Process> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };

    // SAFETY: 为所有进程拍快照（TH32CS_SNAPPROCESS 时忽略 pid 参数）
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Vec::new();
    }
    let mut list = Vec::new();
    #[expect(clippy::cast_possible_truncation, reason = "这个结构只有几百字节")]
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    // SAFETY: `snapshot` 是有效的快照句柄，`entry` 已按两个调用的要求设好大小
    let mut available = unsafe { Process32FirstW(snapshot, &raw mut entry) } != 0;
    while available {
        let length = entry
            .szExeFile
            .iter()
            .position(|c| *c == 0)
            .unwrap_or(entry.szExeFile.len());
        list.push(Process {
            image: String::from_utf16_lossy(&entry.szExeFile[..length]),
            pid: entry.th32ProcessID,
            parent: entry.th32ParentProcessID,
        });
        // SAFETY: 同 Process32FirstW
        available = unsafe { Process32NextW(snapshot, &raw mut entry) } != 0;
    }
    // SAFETY: 句柄是这里打开的，只关闭一次
    unsafe { CloseHandle(snapshot) };
    list
}

/// 可执行文件名是 `images` 之一的运行中进程的进程号（顺序见 `pick_pids`）。读不了进程列表时为空。
#[cfg(windows)]
pub fn pids_by_image(images: &[&str]) -> Vec<u32> {
    pick_pids(processes().into_iter().map(|p| (p.image, p.pid)), images)
}

/// 启动进程 `pid` 时的命令行（#101）。打不开这个进程（其他用户的进程，或者它以管理员身份运行而本进程不是），
/// 或者读不到命令行时为 `None`。
///
/// 只需要同一用户的进程都会授予的 `PROCESS_QUERY_LIMITED_INFORMATION`，
/// 并向系统查询命令行（`ProcessCommandLineInformation`，Windows 8.1 起），而不读取其他进程的内存。
#[cfg(windows)]
pub fn command_line(pid: u32) -> Option<String> {
    use windows_sys::Wdk::System::Threading::{
        NtQueryInformationProcess, ProcessCommandLineInformation,
    };
    use windows_sys::Win32::Foundation::{
        CloseHandle, STATUS_INFO_LENGTH_MISMATCH, UNICODE_STRING,
    };
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

    // SAFETY: 打开查询 `pid` 的句柄，下面会关闭；进程不在或不属于本用户时得到空指针
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return None;
    }
    // 一个 `UNICODE_STRING`，字符紧接在它后面；用 u64 数组保证对齐
    let mut buf: Vec<u64> = vec![0; 128];
    let mut status = 0;
    for _ in 0..2 {
        let mut needed = 0u32;
        let len = u32::try_from(buf.len() * 8).unwrap_or(u32::MAX);
        // SAFETY: `handle` 以查询权限打开，`buf` 有传入的 `len` 个字节
        status = unsafe {
            NtQueryInformationProcess(
                handle,
                ProcessCommandLineInformation,
                buf.as_mut_ptr().cast(),
                len,
                &raw mut needed,
            )
        };
        if status != STATUS_INFO_LENGTH_MISMATCH {
            break;
        }
        buf = vec![0; (needed as usize).div_ceil(8)];
    }
    // SAFETY: 句柄是这里打开的，只关闭一次
    unsafe { CloseHandle(handle) };
    if status < 0 {
        return None;
    }
    // SAFETY: 成功时缓冲区以 UNICODE_STRING 开头，u64 数组保证了对齐
    let text = unsafe { &*buf.as_ptr().cast::<UNICODE_STRING>() };
    let chars = usize::from(text.Length) / 2;
    if chars == 0 || text.Buffer.is_null() {
        return Some(String::new());
    }
    // SAFETY: 系统让 `Buffer` 指向 `buf` 中的 `Length` 个字节，`buf` 仍然存活
    let units = unsafe { std::slice::from_raw_parts(text.Buffer, chars) };
    Some(String::from_utf16_lossy(units))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(list: &[(&str, u32)]) -> Vec<(String, u32)> {
        list.iter()
            .map(|(name, pid)| (name.to_string(), *pid))
            .collect()
    }

    #[test]
    fn groups_by_image_in_system_order() {
        let list = entries(&[
            ("WeChat.exe", 7),
            ("Weixin.exe", 30),
            ("explorer.exe", 4),
            ("Weixin.exe", 12),
        ]);
        assert_eq!(pick_pids(list, &["Weixin.exe", "WeChat.exe"]), [30, 12, 7]);
    }

    #[test]
    fn matches_image_names_ignoring_case_only() {
        let list = entries(&[
            ("WEIXIN.EXE", 1),
            ("weixin.exe", 2),
            ("Weixin.exe.bak", 3),
            ("Weixin", 4),
            ("WeixinUpdate.exe", 5),
        ]);
        assert_eq!(pick_pids(list, &["Weixin.exe"]), [1, 2]);
        assert!(pick_pids(Vec::new(), &["Weixin.exe"]).is_empty());
    }

    #[test]
    fn tells_a_running_process_from_one_that_is_gone() {
        assert!(may_be_running(std::process::id()));
        // 大于 Linux 和 macOS 的最大进程号，也不像 Windows 的进程号那样是 4 的倍数
        assert!(!may_be_running(2_147_483_647));
    }

    #[cfg(windows)]
    #[test]
    fn finds_this_process() {
        let exe = std::env::current_exe().unwrap();
        let name = exe
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .to_ascii_uppercase();
        assert!(pids_by_image(&[&name]).contains(&std::process::id()));
        assert!(pids_by_image(&["no-such-image-weflow.exe"]).is_empty());
        let me = processes()
            .into_iter()
            .find(|p| p.pid == std::process::id())
            .unwrap();
        assert!(me.image.eq_ignore_ascii_case(&name));
        assert_ne!(me.parent, 0);
    }

    /// 由 `reads_the_command_line_of_another_process` 作为子进程运行，供它读取命令行。
    #[test]
    #[ignore = "另一个测试的子进程"]
    fn sleeps_while_its_command_line_is_read() {
        std::thread::sleep(std::time::Duration::from_secs(20));
    }

    #[cfg(windows)]
    #[test]
    fn reads_the_command_line_of_another_process() {
        let marker = "process::tests::sleeps_while_its_command_line_is_read";
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", marker])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let line = command_line(child.id());
        let _ = child.kill();
        let _ = child.wait();
        let line = line.expect("a child of this process can be queried");
        assert!(line.contains(marker), "{line}");
        assert!(line.contains("--exact"), "{line}");
        assert_eq!(command_line(u32::MAX), None, "no such process");
    }
}
