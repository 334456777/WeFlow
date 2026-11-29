//! `key image-mem` 的内存扫描：在微信可写的页中找出 16 字节的图片 AES 密钥（见 [`crate::image_key_scan`]）。

use mach2::kern_return::KERN_SUCCESS;
use mach2::mach_port::mach_port_deallocate;
use mach2::port::mach_port_t;
use mach2::vm::mach_vm_region;
use mach2::vm_region::{vm_region_basic_info_64, VM_REGION_BASIC_INFO_64};
use mach2::vm_types::{integer_t, mach_vm_size_t};

use super::attach;
use super::platform::{deallocate_task, read_memory, task_port, this_task};
use crate::image_key_scan::{find_key, Block, MemoryScanError, READ_OVERLAP};

const CHUNK: usize = 4 * 1024 * 1024;
const MAX_MAPPING: u64 = 0x320_0001;

/// 微信可读写的区域中第一个能把 `ciphertexts` 之一解密成图片开头、且被 `accept` 接受的密钥；
/// 没有这样的密钥时为 `Ok(None)`。
///
/// # Errors
///
/// 进程 `pid` 不存在时返回 [`MemoryScanError::NoSuchProcess`]；进程还在、但没有 root 权限等原因使 `task_for_pid`
/// 拒绝给出微信的 task 端口时，返回 [`MemoryScanError::PermissionDenied`]。
pub fn scan_image_key(
    pid: u32,
    ciphertexts: &[Block],
    accept: &mut dyn FnMut(&Block) -> bool,
) -> Result<Option<Block>, MemoryScanError> {
    let task =
        task_port(pid).map_err(|error| match error.strip_prefix(attach::NO_SUCH_PROCESS) {
            Some(detail) => MemoryScanError::NoSuchProcess(detail.to_string()),
            None => MemoryScanError::PermissionDenied(error),
        })?;
    let result = scan(task, ciphertexts, accept);
    deallocate_task(task);
    Ok(result)
}

fn scan(
    task: mach2::mach_types::task_t,
    ciphertexts: &[Block],
    accept: &mut dyn FnMut(&Block) -> bool,
) -> Option<Block> {
    let mut address = 0u64;
    loop {
        let mut size: mach_vm_size_t = 0;
        let mut object: mach_port_t = 0;
        let mut info = vm_region_basic_info_64::default();
        let mut count = vm_region_basic_info_64::count();
        // SAFETY: 所有输出参数都是存活的局部变量，类型与这个查询类别（flavor）写入的一致；
        // `address` 是要查询的区域的起点。
        let kr = unsafe {
            mach_vm_region(
                task,
                &raw mut address,
                &raw mut size,
                VM_REGION_BASIC_INFO_64,
                (&raw mut info).cast::<integer_t>(),
                &raw mut count,
                &raw mut object,
            )
        };
        if kr != KERN_SUCCESS || size == 0 {
            break;
        }
        if object != 0 {
            // SAFETY: 这个对象的端口权限是 `mach_vm_region` 返回的。
            let _ = unsafe { mach_port_deallocate(this_task(), object) };
        }
        if info.protection & (libc::VM_PROT_READ | libc::VM_PROT_WRITE)
            == (libc::VM_PROT_READ | libc::VM_PROT_WRITE)
            && size < MAX_MAPPING
        {
            let mut offset = 0;
            while offset < size {
                let length = usize::try_from((size - offset).min(CHUNK as u64)).unwrap_or(CHUNK);
                if let Ok(read) = read_memory(task, address + offset, length) {
                    if let Some(key) = find_key(&read, ciphertexts, accept) {
                        return Some(key);
                    }
                }
                if offset + length as u64 >= size {
                    break;
                }
                offset += (length - READ_OVERLAP) as u64;
            }
        }
        address = address.saturating_add(size);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::macos_key_helper::test_processes::{gone_pid, running_as_root, Sleeper};
    use aes::cipher::{Array, BlockCipherEncrypt, KeyInit};

    /// JFIF 格式的 JPEG 的第一个块，微信的缩略图就是这样开头的。
    const JFIF: Block = *b"\xff\xd8\xff\xe0\x00\x10JFIF\x00\x01\x01\x00\x00\x01";

    /// 取不到 task 端口时写明 `task_for_pid` 的错误：已经退出的进程报告为进程不存在（#1466），
    /// 普通用户运行时其他程序的进程报告为没有权限，`key image-mem` 据此提示用 `sudo` 运行。
    #[test]
    fn a_process_whose_task_port_is_refused_says_why() {
        let gone = MemoryScanError::NoSuchProcess("task_for_pid(5): (os/kern) failure".into());
        assert_eq!(
            scan_image_key(gone_pid(), &[JFIF], &mut |_| true),
            Err(gone.clone())
        );
        assert_eq!(
            gone.to_string(),
            "no such process: task_for_pid(5): (os/kern) failure"
        );
        let denied = MemoryScanError::PermissionDenied("task_for_pid(5): (os/kern) failure".into());
        assert_eq!(
            denied.to_string(),
            "permission denied reading WeChat's memory: task_for_pid(5): (os/kern) failure"
        );
        if !running_as_root() {
            let sleeper = Sleeper::spawn();
            assert_eq!(
                scan_image_key(sleeper.pid(), &[JFIF], &mut |_| true),
                Err(denied)
            );
        }
    }

    /// 在进程可读写的内存里找图片密钥。普通用户只能读本进程的内存，测试进程里同时运行的其他测试占着很多内存，
    /// 搜一遍要几十秒：在只运行 `searches_its_own_memory_for_the_thumbnail_key` 的子进程里搜，由它检查找到的密钥。
    #[test]
    fn finds_the_key_that_decrypts_a_thumbnail_in_the_memory_of_a_process() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "macos_key_helper::image_mem::tests::searches_its_own_memory_for_the_thumbnail_key",
                "--ignored",
            ])
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && said.contains("test result: ok. 1 passed"),
            "{said}{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// 本进程堆上的一个密钥能把缩略图的第一个块解密成 JPEG 的开头。被拒绝的候选不结束搜索：
    /// 一个也不接受时搜完全部内存，没有找到，这个密钥被提出过；接受它时找到的就是它。
    #[test]
    #[ignore = "在只运行它的子进程里搜索自己的内存，由 finds_the_key_that_decrypts_a_thumbnail_in_the_memory_of_a_process 启动"]
    fn searches_its_own_memory_for_the_thumbnail_key() {
        let key: Box<Block> = Box::new(*b"weflow image key");
        let mut block = Array::from(JFIF);
        aes::Aes128::new((&*key).into()).encrypt_block(&mut block);
        let ciphertext: Block = block.into();
        let pid = std::process::id();

        let mut offered = 0;
        let rejected = scan_image_key(pid, &[ciphertext], &mut |candidate| {
            if candidate == &*key {
                offered += 1;
            }
            false
        });
        assert_eq!(rejected, Ok(None));
        assert!(offered > 0, "the key was never offered");
        assert_eq!(
            scan_image_key(pid, &[ciphertext], &mut |candidate| candidate == &*key),
            Ok(Some(*key))
        );
    }
}
