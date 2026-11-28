//! 只允许所有者读取的文件和文件夹（#812）。
//!
//! 配置文件中有数据库密钥、图片密钥和命令 API 的令牌，缓存中有解密后的图片和语音。
//! 在 Unix 上，它们按 0600（文件）和 0700（文件夹）的权限创建。在 Windows 上，它们沿用所在文件夹的访问权限，
//! 默认位置都在用户自己的用户目录中。

use std::fs;
use std::io;
use std::path::Path;

/// 创建 `dir` 和缺少的上级文件夹，这里新建的每个文件夹都只允许所有者访问。已经存在的文件夹保持原来的权限。
///
/// # Errors
/// 同 [`fs::create_dir_all`]。
pub fn create_dir_all(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(dir)
    }
}

/// 新建的文件只允许所有者访问的 [`fs::OpenOptions`]；已经存在的文件保持原来的权限。
#[must_use]
pub fn open_options() -> fs::OpenOptions {
    #[cfg_attr(not(unix), expect(unused_mut, reason = "只在 Unix 上设置权限"))]
    let mut options = fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
}

/// `path` 是否允许所有者以外的人访问。
///
/// 它的组或其他人可以读、写或（对文件夹）进入时为 `true`。读不到它的信息时为 `false`；
/// 在 Windows 上总是 `false`，这里不判断 Windows 的访问控制列表。
#[must_use]
pub fn open_to_others(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path).is_ok_and(|meta| meta.permissions().mode() & 0o077 != 0)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        false
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    /// `path` 的权限位；不存在时为 0。
    fn mode(path: &Path) -> u32 {
        fs::metadata(path).map_or(0, |meta| meta.permissions().mode() & 0o777)
    }

    #[test]
    fn what_is_made_here_is_the_owners_only() {
        let root = weflow_native::fixture::TestDir::new("private-files");
        let dir = root.join("a/b");
        create_dir_all(&dir).unwrap();
        assert_eq!(mode(&root.join("a")), 0o700);
        assert_eq!(mode(&dir), 0o700);
        assert!(!open_to_others(&dir));

        let file = dir.join("config.json");
        open_options()
            .write(true)
            .create_new(true)
            .open(&file)
            .unwrap()
            .write_all(b"{}")
            .unwrap();
        assert_eq!(mode(&file), 0o600);
        assert!(!open_to_others(&file));
    }

    #[test]
    fn a_mode_given_already_is_kept_and_seen() {
        let root = weflow_native::fixture::TestDir::new("private-files-kept");
        let dir = root.join("shared");
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        create_dir_all(&dir).unwrap();
        assert_eq!(mode(&dir), 0o755);
        assert!(open_to_others(&dir));

        let file = dir.join("config.json");
        fs::write(&file, b"{}").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
        assert!(open_to_others(&file));
        assert!(!open_to_others(&dir.join("missing")));
    }
}
