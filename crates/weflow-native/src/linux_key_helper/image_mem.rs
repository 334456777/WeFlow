//! `image_mem` 模式：在微信可写的内存中搜索图片 AES 密钥。

use crate::image_key_scan::{find_key, Block, MemoryScanError, READ_OVERLAP};

use super::process;

const CHUNK: usize = 4 * 1024 * 1024;
const MAX_MAPPING: usize = 0x3200001;

/// 微信私有的可写映射中第一个能把 `ciphertexts` 之一解密成图片开头、且被 `accept` 接受的密钥（见
/// [`crate::image_key_scan`]）；没有这样的密钥时为 `Ok(None)`。
///
/// # Errors
///
/// 系统拒绝读取这个进程的任何内存时返回 [`MemoryScanError::PermissionDenied`]，没有 root 权限且
/// `/proc/sys/kernel/yama/ptrace_scope` 为 1 或更大时就是这样；读不了内存映射时返回 [`MemoryScanError::Failed`]。
pub fn image_mem(
    pid: u32,
    ciphertexts: &[Block],
    accept: &mut dyn FnMut(&Block) -> bool,
) -> Result<Option<Block>, MemoryScanError> {
    let mappings = process::mappings(pid).map_err(|error| match error.kind() {
        std::io::ErrorKind::PermissionDenied => {
            MemoryScanError::PermissionDenied(error.to_string())
        }
        _ => MemoryScanError::Failed(error.to_string()),
    })?;
    let mut buffer = vec![0u8; CHUNK];
    let mut read_any = false;
    for mapping in mappings {
        if mapping.permissions != "rw-p" || mapping.end - mapping.start >= MAX_MAPPING {
            continue;
        }
        let mut start = mapping.start;
        while start < mapping.end {
            let length = (mapping.end - start).min(CHUNK);
            match process::read_memory_partial(pid, start, &mut buffer[..length]) {
                Ok(read) => {
                    read_any = true;
                    if let Some(key) = find_key(&buffer[..read], ciphertexts, accept) {
                        return Ok(Some(key));
                    }
                }
                // 同样的拒绝适用于这个进程的每个地址
                Err(error) if !read_any && error.kind() == std::io::ErrorKind::PermissionDenied => {
                    return Err(MemoryScanError::PermissionDenied(format!(
                        "cannot read the memory of process {pid}: {error}"
                    )));
                }
                Err(_) => {}
            }
            if start + length >= mapping.end {
                break;
            }
            start += length - READ_OVERLAP;
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linux_key_helper::{ptrace_access, PtraceAccess};
    use std::os::unix::fs::MetadataExt;
    use std::process::{Command, Stdio};

    /// 一个不是本进程后代的进程，与微信一样：shell 在后台启动 `sleep` 后退出，`sleep` 改由 init（或更上层的收养者）
    /// 收养。丢弃时结束它。
    struct Orphan(u32);

    impl Orphan {
        fn spawn() -> Self {
            let out = Command::new("sh")
                .args(["-c", "sleep 60 >/dev/null 2>&1 & echo $!"])
                .stdin(Stdio::null())
                .output()
                .expect("start sh");
            let pid = String::from_utf8(out.stdout).unwrap();
            Self(pid.trim().parse().expect("the pid of sleep"))
        }
    }

    impl Drop for Orphan {
        fn drop(&mut self) {
            let _ = Command::new("kill")
                .args(["-9", &self.0.to_string()])
                .status();
        }
    }

    /// 能否读微信的内存取决于 `ptrace_scope`，[`ptrace_access`] 事先就能判断：判断为需要 `CAP_SYS_PTRACE`
    /// 或已禁用时，读不是本进程后代的进程被拒绝，报告为没有权限（`key image-mem` 据此提示以 root 运行或放宽
    /// `ptrace_scope`）；判断为允许时能读，只是这个进程的内存里没有要找的密钥。
    #[test]
    fn reading_a_process_that_is_not_a_descendant_follows_the_ptrace_scope() {
        let orphan = Orphan::spawn();
        let found = image_mem(orphan.0, &[[0x5a; 16]], &mut |_| true);
        match ptrace_access() {
            PtraceAccess::Allowed => assert_eq!(found, Ok(None)),
            PtraceAccess::NeedsCapability { .. } | PtraceAccess::Disabled => {
                let Err(MemoryScanError::PermissionDenied(why)) = &found else {
                    panic!("{found:?}");
                };
                assert!(
                    why.starts_with(&format!("cannot read the memory of process {}: ", orphan.0)),
                    "{why}"
                );
            }
        }
    }

    /// 读不了内存映射时：别的用户的进程（这里是 1 号进程）报告没有权限，不存在的进程报告读取失败，
    /// 报错写明读的是哪个文件。
    #[test]
    fn a_process_whose_mappings_cannot_be_read_says_why() {
        let missing = image_mem(0, &[[0; 16]], &mut |_| true).unwrap_err();
        assert!(
            matches!(&missing, MemoryScanError::Failed(why) if why.starts_with("cannot read /proc/0/maps: ")),
            "{missing:?}"
        );
        assert!(
            missing
                .to_string()
                .starts_with("cannot read WeChat's memory: cannot read /proc/0/maps: "),
            "{missing}"
        );
        // root 或与 1 号进程同一用户（如容器里）时读得了它的映射，不在这里检查
        let me = std::fs::metadata("/proc/self").unwrap().uid();
        let init = std::fs::metadata("/proc/1").unwrap().uid();
        if me != 0 && me != init {
            let denied = image_mem(1, &[[0; 16]], &mut |_| true).unwrap_err();
            assert!(
                matches!(&denied, MemoryScanError::PermissionDenied(why) if why.starts_with("cannot read /proc/1/maps: ")),
                "{denied:?}"
            );
            assert!(
                denied
                    .to_string()
                    .starts_with("permission denied reading WeChat's memory: "),
                "{denied}"
            );
        }
    }
}
