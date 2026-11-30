//! 取得进程的 task 端口，经它读取进程的内存。

use std::ffi::CStr;

use mach2::kern_return::KERN_SUCCESS;
use mach2::mach_port::mach_port_deallocate;
use mach2::mach_types::task_t;
use mach2::port::mach_port_t;
use mach2::vm::mach_vm_read_overwrite;
use mach2::vm_types::{mach_vm_address_t, mach_vm_size_t};

use super::attach;

extern "C" {
    static mach_task_self_: mach_port_t;
}

pub(super) fn this_task() -> mach_port_t {
    // SAFETY: `mach_task_self_` 是本进程的 task 端口，由 libSystem 在 `main` 之前初始化。
    unsafe { mach_task_self_ }
}

pub(super) fn mach_error(kr: i32) -> String {
    if kr == KERN_SUCCESS {
        return String::new();
    }
    // SAFETY: `mach_error_string` 返回 libSystem 拥有的、以 NUL 结尾的字符串或空指针；返回后立即复制。
    let text = unsafe { libc::mach_error_string(kr) };
    if text.is_null() {
        format!("kr={kr}")
    } else {
        // SAFETY: 指针指向上面返回的、有效的以 NUL 结尾的字符串。
        unsafe { CStr::from_ptr(text) }
            .to_string_lossy()
            .into_owned()
    }
}

/// 进程 `pid` 的 task 端口。
///
/// 失败时返回 `task_for_pid` 的错误码和说明；进程已经不存在时前面加上 [`attach::NO_SUCH_PROCESS`]。
pub(super) fn task_port(pid: u32) -> Result<task_t, String> {
    let mut task = 0;
    // SAFETY: `this_task()` 是本进程的 task 端口，`task` 是接收新端口权限的存活局部变量。
    let kr = unsafe { libc::task_for_pid(this_task(), pid as libc::pid_t, &raw mut task) };
    if kr != KERN_SUCCESS {
        return Err(attach::attach_error(
            format!("task_for_pid({kr}): {}", mach_error(kr)),
            attach::process_exists(pid),
        ));
    }
    Ok(task)
}

pub(super) fn deallocate_task(task: task_t) {
    // SAFETY: `task` 是从 `task_for_pid` 或 `mach_task_self` 得到的发送权限，只释放一次。
    let _ = unsafe { mach_port_deallocate(this_task(), task) };
}

pub(super) fn read_memory(task: task_t, address: u64, size: usize) -> Result<Vec<u8>, String> {
    let mut buffer = vec![0u8; size];
    let mut read = 0u64;
    // SAFETY: `buffer` 有 `size` 个可写字节，`read` 是存活的局部变量；`mach_vm_read_overwrite` 最多写入 `size` 字节。
    let kr = unsafe {
        mach_vm_read_overwrite(
            task,
            address,
            size as mach_vm_size_t,
            buffer.as_mut_ptr() as mach_vm_address_t,
            &raw mut read,
        )
    };
    if kr != KERN_SUCCESS {
        return Err(format!("mach_vm_read_overwrite({kr}): {}", mach_error(kr)));
    }
    if read != size as u64 {
        buffer.truncate(usize::try_from(read).unwrap_or(buffer.len()));
    }
    Ok(buffer)
}
