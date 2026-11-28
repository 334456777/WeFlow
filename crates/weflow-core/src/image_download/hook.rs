//! 原图自动下载的钩子在 Windows x64 上的实现：在微信进程中找到 `Weixin.dll` 和其中下载媒体的函数，
//! 改写函数开头，让它先运行 `shellcode` 模块的代码。
//!
//! 这是桌面版 `img_helper.dll` 的 Rust 实现，只用系统的 DLL，所以不需要 Visual C++ 运行库。

#[cfg(all(windows, target_arch = "x86_64"))]
mod imp {
    use std::ffi::c_void;

    use windows_sys::Win32::Foundation::{CloseHandle, FALSE, HANDLE, HMODULE};
    use windows_sys::Win32::System::Diagnostics::Debug::{
        FlushInstructionCache, ReadProcessMemory, WriteProcessMemory,
    };
    use windows_sys::Win32::System::Memory::{
        VirtualAllocEx, VirtualFreeEx, VirtualProtectEx, VirtualQueryEx, MEMORY_BASIC_INFORMATION,
        MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READWRITE, PAGE_GUARD, PAGE_NOACCESS,
    };
    use windows_sys::Win32::System::ProcessStatus::{
        K32EnumProcessModules, K32GetModuleBaseNameW, K32GetModuleInformation, MODULEINFO,
    };
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_ALL_ACCESS};

    use crate::image_download::shellcode;

    /// 钩子在目标函数开头替换的字节数。
    const PATCH_LEN: usize = 13;
    /// 函数的 `push rbp` 最多可能在 `lea` 之前多远。
    const PROLOGUE_SEARCH: usize = 0x800;

    /// 这个构建能否挂钩微信：只在 Windows x64 上能。
    pub fn supported() -> bool {
        true
    }

    /// 目标函数开头的样子。
    #[derive(Debug, PartialEq, Eq)]
    enum Start {
        /// 以函数自己的第一条指令 `push rbp` 开头：没有钩子。
        Plain(u64),
        /// 以 `at` 处跳到 `shellcode` 的钩子开头：钩子是仍在运行的 `weflow` 装的，
        /// 或者是结束时没有卸下它的 `weflow` 留下的（#809）。
        Hooked { at: u64, shellcode: u64 },
    }

    /// 装在运行中的微信进程里的钩子。
    pub struct Hook {
        process: usize,
        target: usize,
        original: [u8; PATCH_LEN],
        shellcode: usize,
    }

    impl Hook {
        /// 挂钩 `Weixin.exe` 的主进程 `pid`，让它为 `whitelist` 中的会话下载原图（以 NUL 分隔、两个 NUL 结尾；
        /// 为空表示没有）。失败时返回原因。
        pub fn install(pid: u32, whitelist: &[u8]) -> Result<Self, String> {
            // SAFETY: `OpenProcess` 只打开一个句柄，下面每条路径都会关闭它（成功时由 `uninstall` 关闭）。
            let process = unsafe { OpenProcess(PROCESS_ALL_ACCESS, FALSE, pid) };
            if process.is_null() {
                return Err("OpenProcess failed".into());
            }
            match Self::install_with(process, whitelist) {
                Ok(hook) => Ok(hook),
                Err(err) => {
                    // SAFETY: `process` 是上面打开的句柄，之后不再使用。
                    unsafe { CloseHandle(process) };
                    Err(err)
                }
            }
        }

        /// 用已打开的进程句柄 `process` 安装钩子；失败时返回原因，句柄由调用方关闭。
        fn install_with(process: HANDLE, whitelist: &[u8]) -> Result<Self, String> {
            let (base, size) = find_module(process).ok_or("Weixin.dll not found")?;
            let memory = read_module(process, base, size).ok_or("Memory read failed")?;
            let (target, original) =
                match find_target(&memory, base).ok_or("Target function not found")? {
                    Start::Plain(target) => {
                        let mut original = [0u8; PATCH_LEN];
                        read_remote(process, target, &mut original).ok_or("Backup failed")?;
                        (target, original)
                    }
                    // 函数原来的字节在先前那个钩子的 shellcode 里，钩子一个叠一个时在第一个钩子的 shellcode 里：
                    // 把它们当作我们的原始字节，下面用我们的跳转覆盖那里的跳转。
                    // 那些页面保留不动，因为装它们的 `weflow` 可能还在运行，会自己释放。
                    Start::Hooked { at, shellcode } => {
                        let read = |address: u64| {
                            let mut code = vec![0u8; shellcode::LEN];
                            read_remote(process, address, &mut code).map(|()| code)
                        };
                        shellcode::original_bytes(read, at, shellcode)
                            .map(|original| (at, original))
                            .ok_or("Target function is hooked by another program")?
                    }
                };

            let code = shellcode::build(&original, target);
            // SAFETY: 在目标进程中分配一页，在 `uninstall` 中释放。
            let remote = unsafe {
                VirtualAllocEx(
                    process,
                    std::ptr::null(),
                    code.len()
                        .max(shellcode::WHITELIST_OFFSET + whitelist.len() + 1),
                    MEM_COMMIT | MEM_RESERVE,
                    PAGE_EXECUTE_READWRITE,
                )
            };
            if remote.is_null() {
                return Err("VirtualAllocEx failed".into());
            }

            let mut written = 0usize;
            // SAFETY: `remote` 是目标进程中至少有 `code.len()` 个字节的一页。
            let ok = unsafe {
                WriteProcessMemory(
                    process,
                    remote,
                    code.as_ptr().cast::<c_void>(),
                    code.len(),
                    &raw mut written,
                )
            };
            if ok == 0 {
                // SAFETY: `remote` 是上面分配的，之后不再使用。
                unsafe { VirtualFreeEx(process, remote, 0, MEM_RELEASE) };
                return Err("Shellcode write failed".into());
            }

            // shellcode 从 +0x300 处读取白名单；空白名单写成一个 NUL。
            let whitelist = if whitelist.is_empty() {
                &[0u8][..]
            } else {
                whitelist
            };
            // SAFETY: 分配的大小足够在 +0x300 处放下白名单。
            let ok = unsafe {
                WriteProcessMemory(
                    process,
                    (remote as usize + shellcode::WHITELIST_OFFSET) as *const c_void,
                    whitelist.as_ptr().cast::<c_void>(),
                    whitelist.len(),
                    &raw mut written,
                )
            };
            if ok == 0 {
                // SAFETY: `remote` 是上面分配的，之后不再使用。
                unsafe { VirtualFreeEx(process, remote, 0, MEM_RELEASE) };
                return Err("Whitelist write failed".into());
            }

            let mut old = 0u32;
            // SAFETY: `target` 处是函数开头的 `PATCH_LEN` 个字节。
            let ok = unsafe {
                VirtualProtectEx(
                    process,
                    target as *const c_void,
                    PATCH_LEN,
                    PAGE_EXECUTE_READWRITE,
                    &raw mut old,
                )
            };
            if ok == 0 {
                // SAFETY: `remote` 是上面分配的，之后不再使用。
                unsafe { VirtualFreeEx(process, remote, 0, MEM_RELEASE) };
                return Err("VirtualProtectEx failed".into());
            }

            let jump = shellcode::jump_to(remote as u64);
            // SAFETY: 上面的调用之后，`target` 处的 `PATCH_LEN` 个字节可写。
            let ok = unsafe {
                WriteProcessMemory(
                    process,
                    target as *const c_void,
                    jump.as_ptr().cast::<c_void>(),
                    PATCH_LEN,
                    &raw mut written,
                )
            };
            // SAFETY: 恢复函数原来的保护属性，`old` 已在上面填好。
            unsafe {
                VirtualProtectEx(
                    process,
                    target as *const c_void,
                    PATCH_LEN,
                    old,
                    &raw mut old,
                )
            };
            if ok == 0 {
                // SAFETY: `remote` 是上面分配的，之后不再使用。
                unsafe { VirtualFreeEx(process, remote, 0, MEM_RELEASE) };
                return Err("Hook write failed".into());
            }
            // SAFETY: 改写过的代码在目标进程中。
            unsafe { FlushInstructionCache(process, target as *const c_void, PATCH_LEN) };

            Ok(Self {
                process: process as usize,
                target: usize::try_from(target).unwrap_or(0),
                original,
                shellcode: remote as usize,
            })
        }

        /// 恢复原来的字节并释放 shellcode 的页面。只在函数开头仍是这个钩子的跳转时恢复字节：
        /// 之后叠在它上面的钩子已把原始字节放进自己的 shellcode，保留不动（#809）。
        /// 页面总是释放，因为已经没有跳转通向它。
        pub fn uninstall(&self) {
            let process = self.process as HANDLE;
            let target = self.target as *const c_void;
            let mut now = [0u8; PATCH_LEN];
            let ours = read_remote(process, self.target as u64, &mut now).is_some()
                && now == shellcode::jump_to(self.shellcode as u64);
            let mut written = 0usize;
            // SAFETY: 句柄和地址是 `install` 保存的；原始字节长 `PATCH_LEN` 个字节。
            unsafe {
                if ours {
                    WriteProcessMemory(
                        process,
                        target,
                        self.original.as_ptr().cast::<c_void>(),
                        PATCH_LEN,
                        &raw mut written,
                    );
                    FlushInstructionCache(process, target, PATCH_LEN);
                }
                VirtualFreeEx(process, self.shellcode as *mut c_void, 0, MEM_RELEASE);
                CloseHandle(process);
            }
        }
    }

    /// 读取 `process` 中 `address` 处的 `buf.len()` 个字节；读不了时为 `None`。
    fn read_remote(process: HANDLE, address: u64, buf: &mut [u8]) -> Option<()> {
        // SAFETY: `ReadProcessMemory` 最多向 `buf` 写入 `buf.len()` 个字节，地址不属于该进程时失败。
        let read = unsafe {
            ReadProcessMemory(
                process,
                address as *const c_void,
                buf.as_mut_ptr().cast::<c_void>(),
                buf.len(),
                std::ptr::null_mut(),
            )
        };
        (read != 0).then_some(())
    }

    /// `process` 中的 `Weixin.dll` 模块：基地址和映像大小。
    fn find_module(process: HANDLE) -> Option<(u64, usize)> {
        let mut modules = [std::ptr::null_mut::<c_void>(); 1024];
        let mut needed = 0u32;
        // SAFETY: `modules` 是 `size_of_val` 个字节的缓冲区；`needed` 接收需要的字节数。
        let ok = unsafe {
            K32EnumProcessModules(
                process,
                modules.as_mut_ptr(),
                u32::try_from(size_of_val(&modules)).unwrap_or(u32::MAX),
                &raw mut needed,
            )
        };
        if ok == 0 {
            return None;
        }
        let count = (needed as usize / size_of::<HMODULE>()).min(modules.len());
        for &module in &modules[..count] {
            let mut name = [0u16; 260];
            // SAFETY: `name` 是 260 个宽字符的缓冲区。
            let len = unsafe {
                K32GetModuleBaseNameW(
                    process,
                    module,
                    name.as_mut_ptr(),
                    u32::try_from(name.len()).unwrap_or(u32::MAX),
                )
            };
            if len == 0 {
                continue;
            }
            let name = &name[..len as usize];
            if !eq_ignore_case(name, &wide("Weixin.dll")) {
                continue;
            }
            let mut info = MODULEINFO::default();
            // SAFETY: `info` 是 `MODULEINFO`，`module` 是该进程的模块之一。
            let ok = unsafe {
                K32GetModuleInformation(
                    process,
                    module,
                    &raw mut info,
                    u32::try_from(size_of::<MODULEINFO>()).unwrap_or(u32::MAX),
                )
            };
            if ok == 0 {
                return None;
            }
            return Some((info.lpBaseOfDll as u64, info.SizeOfImage as usize));
        }
        None
    }

    /// 把模块中已提交、可读的内存读进按距 `base` 的偏移编址的缓冲区；读不了的区域保持为 0。
    fn read_module(process: HANDLE, base: u64, size: usize) -> Option<Vec<u8>> {
        let mut buffer = vec![0u8; size];
        let end = base.checked_add(size as u64)?;
        let mut address = base;
        while address < end {
            let mut info = MEMORY_BASIC_INFORMATION::default();
            // SAFETY: `info` 是大小正确的 `MEMORY_BASIC_INFORMATION`。
            let written = unsafe {
                VirtualQueryEx(
                    process,
                    address as *const c_void,
                    &raw mut info,
                    size_of::<MEMORY_BASIC_INFORMATION>(),
                )
            };
            if written == 0 {
                break;
            }
            let region_start = info.BaseAddress as u64;
            let region_end = region_start.saturating_add(info.RegionSize as u64);
            let read_start = region_start.max(address);
            let read_end = region_end.min(end);
            if read_start < read_end
                && info.State == MEM_COMMIT
                && (info.Protect & PAGE_NOACCESS) == 0
                && (info.Protect & PAGE_GUARD) == 0
            {
                let offset = usize::try_from(read_start - base).unwrap_or(0);
                let len = usize::try_from(read_end - read_start).unwrap_or(0);
                // SAFETY: 目标区域在 `buffer` 之内，长 `len` 个字节。
                unsafe {
                    ReadProcessMemory(
                        process,
                        read_start as *const c_void,
                        buffer[offset..].as_mut_ptr().cast::<c_void>(),
                        len,
                        std::ptr::null_mut(),
                    );
                }
            }
            if region_end <= address {
                break;
            }
            address = region_end;
        }
        Some(buffer)
    }

    /// 下载媒体的函数：其中的 `lea reg, [rip+disp]` 指向字符串 `_startDownloadMedia`（或它前面的
    /// `mars::cdn::CdnCore::` 前缀），函数从它之前最近的 `push rbp` 开始。往回找时遇到钩子的跳转，
    /// 那里就是已经挂钩的函数开头：跳转地址的字节中可能有 `0x55`，而再往前的 `0x55` 属于另一个函数（#809）。
    fn find_target(module: &[u8], base: u64) -> Option<Start> {
        let mut string = memchr::memmem::find(module, b"_startDownloadMedia")?;
        // 这个字符串通常是 `mars::cdn::CdnCore::_startDownloadMedia` 的结尾，`lea` 指向整个字符串；
        // 有前缀时退到前缀的开头。
        const PREFIX: &[u8] = b"mars::cdn::CdnCore::";
        if string >= PREFIX.len() && &module[string - PREFIX.len()..string] == PREFIX {
            string -= PREFIX.len();
        }
        let string_addr = base + string as u64;
        for i in 0..module.len().saturating_sub(7) {
            let b0 = module[i];
            let b1 = module[i + 1];
            let b2 = module[i + 2];
            // `lea r64, [rip+disp32]`：REX.W、0x8d，以及 mod=00、rm=101 的 ModRM（不是 rsp 的 SIB 形式）。
            let is_lea = (b0 == 0x48 || b0 == 0x4c)
                && b1 == 0x8d
                && (b2 == 0x05 || ((b2.wrapping_sub(0x0d) & 0xe7) == 0 && b2 != 0x25));
            if !is_lea {
                continue;
            }
            let disp =
                i32::from_le_bytes([module[i + 3], module[i + 4], module[i + 5], module[i + 6]]);
            let target = (base + i as u64)
                .wrapping_add(7)
                .wrapping_add(i64::from(disp).cast_unsigned());
            if target != string_addr {
                continue;
            }
            let start = i.saturating_sub(PROLOGUE_SEARCH);
            for j in (start..=i).rev() {
                // 覆盖 `j` 的跳转，最多从它之前 `PATCH_LEN - 1` 个字节处开始
                let jump = (j.saturating_sub(PATCH_LEN - 1)..=j).find_map(|at| {
                    shellcode::jump_target(&module[at..]).map(|shellcode| (at, shellcode))
                });
                if let Some((at, shellcode)) = jump {
                    return Some(Start::Hooked {
                        at: base + at as u64,
                        shellcode,
                    });
                }
                if module[j] == 0x55 {
                    return Some(Start::Plain(base + j as u64));
                }
            }
        }
        None
    }

    /// `text` 的 UTF-16 编码。
    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    /// 两个 UTF-16 字符串按 ASCII 不分大小写比较是否相同；大于 255 的字符都当作 0 比较。
    fn eq_ignore_case(a: &[u16], b: &[u16]) -> bool {
        a.len() == b.len()
            && a.iter().zip(b).all(|(x, y)| {
                u8::try_from(*x)
                    .unwrap_or(0)
                    .eq_ignore_ascii_case(&u8::try_from(*y).unwrap_or(0))
            })
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn finds_the_function_through_the_lea_and_push_rbp() {
            // 0x10 处是 `push rbp`，0x20 处是指向 0x40 处字符串的 `lea rbx, [rip+disp]`。
            let mut module = vec![0u8; 0x80];
            module[0x10] = 0x55;
            module[0x20..0x27].copy_from_slice(&[0x48, 0x8d, 0x1d, 0x19, 0x00, 0x00, 0x00]);
            module[0x40..0x40 + 19].copy_from_slice(b"_startDownloadMedia");
            assert_eq!(find_target(&module, 0x1000), Some(Start::Plain(0x1010)));
        }

        #[test]
        fn finds_the_function_when_the_lea_points_at_the_whole_string() {
            // 同上，但字符串是 `mars::cdn::CdnCore::_startDownloadMedia`，`lea` 指向它的开头
            let mut module = vec![0u8; 0x80];
            module[0x10] = 0x55;
            module[0x20..0x27].copy_from_slice(&[0x48, 0x8d, 0x1d, 0x19, 0x00, 0x00, 0x00]);
            module[0x40..0x40 + 20].copy_from_slice(b"mars::cdn::CdnCore::");
            module[0x54..0x54 + 19].copy_from_slice(b"_startDownloadMedia");
            assert_eq!(find_target(&module, 0x1000), Some(Start::Plain(0x1010)));
        }

        /// 按 `Weixin.dll` 的布局构造的模块：前一个函数在 +0x40，目标函数在 +0x100，开头是微信 4.2.0.52 的
        /// 13 个字节，其中的 `lea` 指向 +0x300 处的字符串。
        fn module_with_target() -> Vec<u8> {
            let mut module = vec![0xccu8; 0x400];
            module[0x40] = 0x55;
            module[0x100..0x10d].copy_from_slice(&[
                0x55, 0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0x00, 0x03, 0x00, 0x00,
            ]);
            // +0x180 处的 lea rdx, [rip+disp]：+0x187 + 0x179 = +0x300
            module[0x180..0x187].copy_from_slice(&[0x48, 0x8d, 0x15, 0x79, 0x01, 0x00, 0x00]);
            module[0x300..0x300 + 19].copy_from_slice(b"_startDownloadMedia");
            module
        }

        #[test]
        fn a_hooked_target_is_found_as_hooked_not_as_the_function_before() {
            let base = 0x7ff8_0000_0000;
            let module = module_with_target();
            assert_eq!(find_target(&module, base), Some(Start::Plain(base + 0x100)));
            // 钩子的跳转：地址的字节中有 0x55 和没有 0x55 的两种
            for shellcode in [0x0000_0255_5500_0000_u64, 0x0000_0123_4567_0000] {
                let mut hooked = module.clone();
                hooked[0x100..0x10d].copy_from_slice(&shellcode::jump_to(shellcode));
                assert_eq!(
                    find_target(&hooked, base),
                    Some(Start::Hooked {
                        at: base + 0x100,
                        shellcode
                    }),
                    "{shellcode:#x}"
                );
            }
        }

        #[test]
        fn no_target_without_the_string() {
            let module = vec![0u8; 0x80];
            assert_eq!(find_target(&module, 0x1000), None);
        }
    }
}

#[cfg(not(all(windows, target_arch = "x86_64")))]
mod imp {
    /// 这个构建能否挂钩微信：只在 Windows x64 上能。
    pub fn supported() -> bool {
        false
    }

    /// 钩子只在 Windows x64 上实现，其他平台上从不安装。
    pub struct Hook;

    impl Hook {
        pub fn install(_pid: u32, _whitelist: &[u8]) -> Result<Self, String> {
            Err("image auto download is only supported on Windows x64".into())
        }

        pub fn uninstall(&self) {}
    }
}

pub use imp::{supported, Hook};
