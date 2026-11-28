//! 一次运行使用的命令行。在资源管理器里双击 `weflow.exe` 时没有参数，帮助会显示在一个打印完就关闭的窗口里：
//! 这样的运行按 `weflow serve` 处理，它在浏览器中打开 WebUI，关闭那个窗口时停止（见 `stop`）。

use std::ffi::OsString;

/// 要解析的参数，从程序名开始：进程自己的参数；没有参数、又在自己独占的控制台中启动时为 `weflow serve`。
pub(crate) fn args() -> Vec<OsString> {
    let mut args: Vec<OsString> = std::env::args_os().collect();
    if args.len() == 1 && console_of_its_own() {
        args.push("serve".into());
    }
    args
}

/// Windows 是否专为这个进程建了控制台，程序结束时这个控制台随之关闭。从资源管理器（双击、开始菜单、「运行」）
/// 启动的控制台程序就是这样；从 shell 启动时，程序与 shell 共用 shell 的控制台。
#[cfg(windows)]
fn console_of_its_own() -> bool {
    use windows_sys::Win32::System::Console::GetConsoleProcessList;
    let mut id = 0u32;
    // SAFETY: 告诉调用的缓冲区只有 `id` 这一项；它最多写入这一项，返回连接这个控制台的进程数，
    // 这个进程没有控制台时返回 0。
    let attached = unsafe { GetConsoleProcessList(&raw mut id, 1) };
    attached == 1
}

/// 其他系统上从文件管理器打开程序时，不会给它单独的终端。
#[cfg(not(windows))]
fn console_of_its_own() -> bool {
    false
}
