//! 写出用户要求的文件（`--out` 指定的，或者导出文件夹里的）：写完才替换原有的文件，写不完时它保持不变（#1605）。
//!
//! 内容先写进旁边的临时文件，写完再改名替换，与打包的 zip（[`crate::export::zip_folder`]）和备份相同：
//! 替换的是符号链接本身，新文件不沿用旧文件的权限，替换之前新旧两份同时占用磁盘。与它们不同的是：
//!
//! - 原有的文件不能写（只读、没有权限、Windows 上被别的程序占用）时失败，不因为改名只看文件夹的权限就替换它。
//! - 已有的特殊文件（设备、命名管道、`/dev/stdout`）不能换成新文件，直接写进去。
//!
//! 从微信复制出来的媒体和缓存由 `fs_atomic` 的 `write_atomically`、`copy_atomically` 写，只读的旧文件也替换。

use std::fs;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::fs_atomic::{is_temporary_of, Temporary};

/// 流式写出的文件和它的暂存文件的缓冲区大小。
pub(crate) const BUFFER: usize = 1 << 20;

/// 把 `content` 写成文件 `path`，需要时先创建所在的文件夹。
///
/// # Errors
///
/// 无法创建文件夹，`path` 处是文件夹或不能写的文件，写不进去或无法替换它时返回错误，报错里写出 `path`（或文件夹）。
pub fn write_file(path: &Path, content: impl AsRef<[u8]>) -> Result<()> {
    WholeFile::of(path, content.as_ref())?.place()
}

/// 把文件 `from` 复制成 `path`，需要时先创建所在的文件夹；返回字节数。
///
/// # Errors
///
/// 读不出 `from`，其余同 [`write_file`]。
pub fn copy_file(from: &Path, path: &Path) -> Result<u64> {
    let target = Target::of(path)?;
    let size = target.wrote(if target.temporary.is_some() {
        fs::copy(from, target.file())
    } else {
        copy_into(from, path)
    })?;
    target.place()?;
    Ok(size)
}

/// 把文件 `from` 的内容写进特殊文件 `to`：`fs::copy` 还要复制文件的属性（macOS 上还要截断），特殊文件不支持。
fn copy_into(from: &Path, to: &Path) -> io::Result<u64> {
    let mut from = fs::File::open(from)?;
    io::copy(&mut from, &mut fs::File::create(to)?)
}

/// 把 `workbook` 存成文件 `path`，需要时先创建所在的文件夹。
///
/// # Errors
///
/// 工作簿不能保存，其余同 [`write_file`]。
pub(crate) fn save_workbook(workbook: &mut rust_xlsxwriter::Workbook, path: &Path) -> Result<()> {
    let target = Target::of(path)?;
    target.wrote(workbook.save(target.file()))?;
    target.place()
}

/// 创建 `path` 所在的文件夹（已经有时什么都不做）。
///
/// # Errors
///
/// 无法创建时返回错误，报错里写出文件夹的路径（#816）。
pub fn create_folder_of(path: &Path) -> Result<()> {
    match path.parent().filter(|p| !p.as_os_str().is_empty()) {
        Some(parent) => fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display())),
        None => Ok(()),
    }
}

/// 删掉进程 `process` 写 `out`（文件，或导出到的文件夹）时留下的临时文件：它被终止时来不及自己删。
/// 只在进程结束之后调用；删不掉的留下。
pub fn remove_unfinished(process: u32, out: &Path) {
    if is_special(out) {
        return;
    }
    for folder in [folder_of(out), out] {
        let Ok(entries) = fs::read_dir(folder) else {
            continue;
        };
        for entry in entries.flatten() {
            if is_temporary_of(&entry.file_name().to_string_lossy(), process) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

/// 正在写的文件：内容在 [`finish`](Self::finish) 之后才算写完，没有写完就丢弃时，原有的文件保持不变。
#[derive(Debug)]
pub(crate) struct PartialFile {
    // 先丢弃写入器（关闭文件），再由 `target` 删掉临时文件
    writer: BufWriter<fs::File>,
    target: Target,
}

impl PartialFile {
    /// 开始写 `path`，需要时先创建所在的文件夹。
    ///
    /// # Errors
    ///
    /// 同 [`write_file`]。
    pub(crate) fn create(path: &Path) -> Result<Self> {
        let target = Target::of(path)?;
        let file = target.wrote(fs::File::create(target.file()))?;
        Ok(Self {
            writer: BufWriter::with_capacity(BUFFER, file),
            target,
        })
    }

    /// 写入内容的写入器。
    pub(crate) fn writer(&mut self) -> &mut BufWriter<fs::File> {
        &mut self.writer
    }

    /// 内容全部写进了 [`writer`](Self::writer)：写出缓冲着的部分，关闭文件。
    ///
    /// # Errors
    ///
    /// 写不进去时返回错误。
    pub(crate) fn finish(mut self) -> Result<WholeFile> {
        self.target.wrote(self.writer.flush())?;
        Ok(WholeFile(self.target))
    }
}

/// 写完、还没有放到要求的路径上的文件：[`place`](Self::place) 放好，丢弃时原有的文件保持不变。
#[derive(Debug)]
#[must_use = "没有 `place` 的文件会被删掉"]
pub(crate) struct WholeFile(Target);

impl WholeFile {
    /// 内容为 `content`、要放到 `path` 的文件，需要时先创建所在的文件夹。
    ///
    /// # Errors
    ///
    /// 同 [`write_file`]。
    pub(crate) fn of(path: &Path, content: &[u8]) -> Result<Self> {
        let target = Target::of(path)?;
        target.wrote(fs::write(target.file(), content))?;
        Ok(Self(target))
    }

    /// 替换要求的路径上原有的文件。
    ///
    /// # Errors
    ///
    /// 无法替换时返回错误，原有的文件保持不变。
    pub(crate) fn place(self) -> Result<()> {
        self.0.place()
    }
}

/// 要求的路径，以及内容先写到哪里。
#[derive(Debug)]
struct Target {
    path: PathBuf,
    /// 旁边的临时文件；直接写进 `path`（已有的特殊文件）时为 `None`。
    temporary: Option<Temporary>,
}

impl Target {
    /// 准备写 `path`：先创建所在的文件夹，确认原有的文件可以写。
    fn of(path: &Path) -> Result<Self> {
        let special = is_special(path);
        let target = Self {
            path: path.to_path_buf(),
            temporary: (!special).then(|| Temporary::beside(path)),
        };
        if !special {
            create_folder_of(path)?;
            target.wrote(check_writable(path))?;
        }
        Ok(target)
    }

    /// 内容写到这个文件。
    fn file(&self) -> &Path {
        self.temporary
            .as_ref()
            .map_or(self.path.as_path(), Temporary::file)
    }

    /// 写 [`file`](Self::file) 的结果；失败时报错里写要求的路径，不写临时文件的（#816）。
    fn wrote<T, E>(&self, result: std::result::Result<T, E>) -> Result<T>
    where
        std::result::Result<T, E>: Context<T, E>,
    {
        result.with_context(|| format!("failed to write {}", self.path.display()))
    }

    /// 内容写完了：用临时文件替换要求的路径上原有的文件。
    fn place(self) -> Result<()> {
        match self.temporary {
            Some(temporary) => temporary
                .replace()
                .with_context(|| format!("failed to write {}", self.path.display())),
            None => Ok(()),
        }
    }
}

/// `path` 处没有文件或者有可以写的文件时成功，否则是打开它写入时的错误：改名替换只看文件夹的权限，所以另外检查。
fn check_writable(path: &Path) -> io::Result<()> {
    match fs::File::options().write(true).open(path) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}

/// `path` 所在的文件夹。
pub(crate) fn folder_of(path: &Path) -> &Path {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    }
}

/// `path` 处是不是已有的特殊文件：设备、命名管道和套接字等，以及 `/dev/stdout` 这样指向本进程打开着的文件的名字。
#[cfg(unix)]
fn is_special(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    !meta.is_dir() && (!meta.is_file() || names_an_open_file(path))
}

/// `path`，或者它作为符号链接经过的某个链接，是不是 `/dev`、`/proc` 里的名字（如 `/dev/stdout`、`/proc/self/fd/1`）：
/// 它们指向进程打开着的文件，即使打开的是普通文件（`> chat.wav`），替换的也不应是 `/dev` 里的名字。
#[cfg(unix)]
fn names_an_open_file(path: &Path) -> bool {
    /// 最多经过的链接数，与 Linux 解析路径时的上限相同。
    const MAX_LINKS: usize = 40;
    let mut at = path.to_path_buf();
    for _ in 0..MAX_LINKS {
        let Ok(folder) = fs::canonicalize(folder_of(&at)) else {
            return false;
        };
        if folder == Path::new("/dev")
            || folder.starts_with("/dev/fd")
            || folder.starts_with("/proc")
        {
            return true;
        }
        let Ok(next) = fs::read_link(&at) else {
            return false;
        };
        at = folder.join(next);
    }
    false
}

/// `path` 是不是设备（`NUL`、`CON`、`COM1` 等）或命名管道（`\\.\pipe\…`）的名字。
///
/// 按 Windows 展开的完整路径判断，不打开它：设备没有文件的属性可读，打开命名管道会占用它的一个连接。
#[cfg(windows)]
fn is_special(path: &Path) -> bool {
    use std::path::{Component, Prefix};
    let Ok(full) = std::path::absolute(path) else {
        return false;
    };
    let Some(Component::Prefix(prefix)) = full.components().next() else {
        return false;
    };
    match prefix.kind() {
        // `\\.\C:\folder\file` 是普通的文件
        Prefix::DeviceNS(device) => {
            full.file_name().is_none() || device.eq_ignore_ascii_case("pipe")
        }
        Prefix::UNC(_, share) => share.eq_ignore_ascii_case("pipe"),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use weflow_native::fixture::TestDir;

    const EARLIER: &[u8] = b"an earlier file";

    /// 文件夹 `dir` 里各条目的名字，按名字排列。
    fn names_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// 设置或去掉 `path` 的只读属性（Unix 上是所有的写权限）。
    fn set_read_only(path: &Path, read_only: bool) {
        let mut permissions = fs::metadata(path).unwrap().permissions();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            permissions.set_mode(if read_only { 0o444 } else { 0o644 });
        }
        #[cfg(windows)]
        permissions.set_readonly(read_only);
        fs::set_permissions(path, permissions).unwrap();
    }

    /// 一种写法：名字、写出的内容，以及写到 `path` 的函数。
    type Way = (&'static str, &'static [u8], fn(&Path) -> Result<()>);

    /// 写出文件的每种写法；复制的来源是 `path` 旁边的 `source`。
    const WRITES: [Way; 3] = [
        ("write_file", b"whole", |path| write_file(path, b"whole")),
        ("copy_file", b"source", |path| {
            let source = path.with_file_name("source");
            copy_file(&source, path).map(|size| assert_eq!(size, 6))
        }),
        ("PartialFile", b"in parts", |path| {
            let mut file = PartialFile::create(path)?;
            file.writer().write_all(b"in ")?;
            file.writer().write_all(b"parts")?;
            file.finish()?.place()
        }),
    ];

    /// 写完替换原有的文件，缺少的文件夹先建好，不留下临时文件。
    #[test]
    fn a_file_written_whole_replaces_what_was_there() {
        for (name, content, write) in WRITES {
            let root = TestDir::new("output-file");
            let dir = root.join("in a").join("folder");
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("source"), b"source").unwrap();
            let out = dir.join("chat.json");
            for _ in 0..2 {
                write(&out).unwrap();
                assert_eq!(fs::read(&out).unwrap(), content, "{name}");
                assert_eq!(names_in(&dir), ["chat.json", "source"], "{name}");
            }
        }
        let root = TestDir::new("output-file-folder");
        let out = root.join("made").join("chat.json");
        write_file(&out, "text").unwrap();
        assert_eq!(fs::read(&out).unwrap(), b"text");
        let mut workbook = rust_xlsxwriter::Workbook::new();
        workbook.add_worksheet().write_string(0, 0, "cell").unwrap();
        let xlsx = root.join("made too").join("list.xlsx");
        fs::create_dir(root.join("made too")).unwrap();
        fs::write(&xlsx, EARLIER).unwrap();
        save_workbook(&mut workbook, &xlsx).unwrap();
        assert!(fs::read(&xlsx).unwrap().starts_with(b"PK"));
        assert_eq!(names_in(&root.join("made too")), ["list.xlsx"]);
    }

    /// 写到一半出错、panic 或者忘了完成，写完之后没有放好，都与没有写过一样：原有的文件保持不变，不留下临时文件。
    #[test]
    fn a_file_not_written_whole_leaves_what_was_there() {
        let half = |path: &Path| {
            let mut file = PartialFile::create(path).unwrap();
            // 比缓冲区大，已经写进磁盘
            file.writer().write_all(&[b'x'; BUFFER * 2]).unwrap();
            file
        };
        let check = |name: &str, leave: &dyn Fn(&Path)| {
            let dir = TestDir::new("output-file-left");
            let out = dir.join("chat.json");
            leave(&out);
            assert!(names_in(&dir).is_empty(), "{name}");
            fs::write(&out, EARLIER).unwrap();
            leave(&out);
            assert_eq!(fs::read(&out).unwrap(), EARLIER, "{name}");
            assert_eq!(names_in(&dir), ["chat.json"], "{name}");
        };
        check("dropped half way", &|path| drop(half(path)));
        check("not placed", &|path| drop(half(path).finish().unwrap()));
        check("content not placed", &|path| {
            drop(WholeFile::of(path, b"whole").unwrap());
        });
        check("panicked", &|path| {
            let panicked = std::panic::catch_unwind(|| {
                let _file = half(path);
                panic!("half way");
            });
            assert!(panicked.is_err());
        });
    }

    /// 来源读不出来、工作簿不能保存时，原有的文件保持不变，报错里写要求的路径。
    #[test]
    fn a_copy_or_a_workbook_that_fails_leaves_what_was_there() {
        let dir = TestDir::new("output-file-failed");
        let out = dir.join("list.xlsx");
        fs::write(&out, EARLIER).unwrap();
        let mut broken = rust_xlsxwriter::Workbook::new();
        for _ in 0..2 {
            // 两个工作表同名的工作簿在保存时才报错
            broken.add_worksheet().set_name("same").unwrap();
        }
        for failed in [
            copy_file(&dir.join("missing"), &out).map(drop),
            save_workbook(&mut broken, &out),
        ] {
            let message = format!("{:#}", failed.unwrap_err());
            assert!(message.contains("list.xlsx"), "{message}");
            assert!(!message.contains(".tmp"), "{message}");
            assert_eq!(fs::read(&out).unwrap(), EARLIER);
            assert_eq!(names_in(&dir), ["list.xlsx"]);
        }
    }

    /// 与直接写一样，不替换只读的文件，也不写成文件夹；失败时报错里写要求的路径，什么都不留下。
    #[test]
    fn a_read_only_file_or_a_folder_is_refused() {
        for (name, _, write) in WRITES {
            let dir = TestDir::new("output-file-refused");
            fs::write(dir.join("source"), b"source").unwrap();
            let out = dir.join("chat.json");
            let refused = || {
                let message = format!("{:#}", write(&out).unwrap_err());
                assert!(message.starts_with("failed to write "), "{name}: {message}");
                assert!(message.contains("chat.json: "), "{name}: {message}");
                assert_eq!(names_in(&dir), ["chat.json", "source"], "{name}");
            };
            fs::create_dir(&out).unwrap();
            refused();
            assert!(out.is_dir());
            fs::remove_dir(&out).unwrap();

            fs::write(&out, EARLIER).unwrap();
            set_read_only(&out, true);
            // root 不受权限的限制：直接写得进去时，也照样替换
            if fs::File::options().write(true).open(&out).is_err() {
                refused();
                assert_eq!(fs::read(&out).unwrap(), EARLIER, "{name}");
            }
            set_read_only(&out, false);
            write(&out).unwrap();
            assert_ne!(fs::read(&out).unwrap(), EARLIER, "{name}");
        }
    }

    /// Windows 上，原有的文件正被别人打开着：不许写的一开始就失败，许写不许换的在替换时失败，两种都保持不变。
    #[cfg(windows)]
    #[test]
    fn a_file_someone_has_open_is_left_as_it_was() {
        use std::os::windows::fs::OpenOptionsExt;
        const READ: u32 = 1;
        const READ_WRITE: u32 = 3;
        for (name, _, write) in WRITES {
            for share in [READ, READ_WRITE] {
                let dir = TestDir::new("output-file-busy");
                let source = dir.join("source");
                fs::write(&source, b"source").unwrap();
                // 复制出来的临时文件也是只读的，照样删得掉
                set_read_only(&source, true);
                let out = dir.join("chat.json");
                fs::write(&out, EARLIER).unwrap();
                let held = fs::File::options()
                    .read(true)
                    .share_mode(share)
                    .open(&out)
                    .unwrap();
                let message = format!("{:#}", write(&out).unwrap_err());
                assert!(message.contains("chat.json: "), "{name}: {message}");
                assert!(!message.contains(".tmp"), "{name}: {message}");
                assert_eq!(fs::read(&out).unwrap(), EARLIER, "{name}");
                assert_eq!(names_in(&dir), ["chat.json", "source"], "{name}");
                drop(held);
                write(&out).unwrap();
                if out.metadata().unwrap().permissions().readonly() {
                    set_read_only(&out, false);
                }
                set_read_only(&source, false);
            }
        }
    }

    /// Unix 上替换的是链接本身，它指向的文件保持不变；悬空的链接也替换。指向文件夹的链接与文件夹一样拒绝，
    /// 指向只读文件的链接与只读文件一样拒绝。
    #[cfg(unix)]
    #[test]
    fn a_link_is_replaced_not_followed() {
        use std::os::unix::fs::symlink;
        for (name, content, write) in WRITES {
            let dir = TestDir::new("output-file-link");
            fs::write(dir.join("source"), b"source").unwrap();
            let elsewhere = dir.join("elsewhere");
            fs::write(&elsewhere, EARLIER).unwrap();
            let out = dir.join("chat.json");
            for target in ["elsewhere", "missing"] {
                let _ = fs::remove_file(&out);
                symlink(target, &out).unwrap();
                write(&out).unwrap();
                assert!(fs::symlink_metadata(&out).unwrap().is_file(), "{name}");
                assert_eq!(fs::read(&out).unwrap(), content, "{name}");
                assert_eq!(fs::read(&elsewhere).unwrap(), EARLIER, "{name}");
                assert_eq!(
                    names_in(&dir),
                    ["chat.json", "elsewhere", "source"],
                    "{name}"
                );
            }
            fs::remove_file(&out).unwrap();
            fs::create_dir(dir.join("folder")).unwrap();
            symlink("folder", &out).unwrap();
            write(&out).unwrap_err();
            assert!(fs::symlink_metadata(&out).unwrap().is_symlink(), "{name}");

            fs::remove_file(&out).unwrap();
            symlink("elsewhere", &out).unwrap();
            set_read_only(&elsewhere, true);
            if fs::File::options().write(true).open(&out).is_err() {
                write(&out).unwrap_err();
                assert!(fs::symlink_metadata(&out).unwrap().is_symlink(), "{name}");
            }
        }
    }

    /// 已有的特殊文件直接写：命名管道的读取方收到全部内容，管道仍在；指向它的链接也一样。
    /// 普通的文件夹、文件、不存在的文件和指向普通文件的链接都不算。
    #[cfg(unix)]
    #[test]
    fn a_special_file_is_written_directly() {
        use std::os::unix::fs::{symlink, FileTypeExt};
        let dir = TestDir::new("output-file-special");
        fs::write(dir.join("source"), b"source").unwrap();
        let pipe = dir.join("pipe");
        let made = std::process::Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .unwrap();
        assert!(made.success());
        let link = dir.join("link");
        symlink("pipe", &link).unwrap();
        for (name, content, write) in WRITES {
            for out in [&pipe, &link] {
                assert!(is_special(out));
                let reader = {
                    let pipe = pipe.clone();
                    std::thread::spawn(move || fs::read(pipe).unwrap())
                };
                write(out).unwrap();
                assert_eq!(reader.join().unwrap(), content, "{name}");
            }
        }
        assert!(fs::symlink_metadata(&pipe).unwrap().file_type().is_fifo());
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(names_in(&dir), ["link", "pipe", "source"]);

        for special in ["/dev/null", "/dev/stdout", "/dev/fd/1", "/dev/stderr"] {
            // 测试的标准输出可能是管道、终端或普通文件，都算特殊文件；已经关闭的不存在
            assert!(
                is_special(Path::new(special)) || fs::metadata(special).is_err(),
                "{special}"
            );
        }
        symlink("source", dir.join("ordinary")).unwrap();
        for ordinary in ["", "source", "missing", "ordinary"] {
            assert!(!is_special(&dir.join(ordinary)), "{ordinary}");
        }
    }

    /// 指向本进程打开着的普通文件的名字（重定向的 `/dev/stdout` 就是这样）也直接写，不替换那个名字。
    #[cfg(target_os = "linux")]
    #[test]
    fn a_name_of_an_open_file_is_written_directly() {
        use std::os::fd::AsRawFd;
        let dir = TestDir::new("output-file-open");
        let redirected = fs::File::create(dir.join("redirected")).unwrap();
        let name = PathBuf::from(format!("/dev/fd/{}", redirected.as_raw_fd()));
        assert!(fs::metadata(&name).unwrap().is_file());
        assert!(is_special(&name));
        let link = dir.join("link");
        std::os::unix::fs::symlink(&name, &link).unwrap();
        write_file(&link, b"through the link").unwrap();
        assert_eq!(
            fs::read(dir.join("redirected")).unwrap(),
            b"through the link"
        );
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(names_in(&dir), ["link", "redirected"]);
    }

    /// 设备和命名管道的名字直接写，旁边不留下文件；普通的路径，包括只是像设备的文件名，不算。
    #[cfg(windows)]
    #[test]
    fn a_device_is_written_directly() {
        let dir = TestDir::new("output-file-device");
        fs::write(dir.join("source"), b"source").unwrap();
        for (name, _, write) in WRITES {
            write(&dir.join("NUL")).unwrap_or_else(|e| panic!("{name}: {e:#}"));
        }
        write_file(Path::new("NUL"), "nothing").unwrap();
        assert_eq!(names_in(&dir), ["source"]);
        for special in [
            "nul",
            "CON",
            "CONOUT$",
            "COM1",
            r"\\.\NUL",
            r"\\.\pipe\weflow",
            r"\\server\pipe\weflow",
        ] {
            assert!(is_special(Path::new(special)), "{special}");
        }
        for ordinary in [
            "chat.json",
            "nullable",
            "missing folder/chat.json",
            r"C:\Windows\win.ini",
            r"\\?\C:\Windows\win.ini",
            r"\\.\C:\Windows\win.ini",
            r"\\server\share\pipe",
        ] {
            assert!(!is_special(Path::new(ordinary)), "{ordinary}");
        }
        assert!(!is_special(&dir));
    }

    /// 被终止的进程写一个文件或一个文件夹时留下的临时文件都删掉，其他的文件不动。
    #[test]
    fn what_a_killed_process_left_is_removed() {
        let dir = TestDir::new("output-file-killed");
        let out = dir.join("out");
        fs::create_dir(&out).unwrap();
        for name in ["chat.json.4321-0.tmp", "chat.json.4321-17.tmp"] {
            fs::write(dir.join(name), b"half").unwrap();
            fs::write(out.join(name), b"half").unwrap();
        }
        for name in [
            "chat.json",
            "chat.json.432-0.tmp",
            "chat.json.4321-0.tmp.txt",
        ] {
            fs::write(dir.join(name), b"kept").unwrap();
        }
        remove_unfinished(4321, &out);
        assert!(names_in(&out).is_empty());
        assert_eq!(
            names_in(&dir),
            [
                "chat.json",
                "chat.json.432-0.tmp",
                "chat.json.4321-0.tmp.txt",
                "out"
            ]
        );
        fs::write(dir.join("chat.json.4321-0.tmp"), b"half").unwrap();
        remove_unfinished(4321, &dir.join("chat.json"));
        assert!(!dir.join("chat.json.4321-0.tmp").exists());
        remove_unfinished(4321, &dir.join("missing").join("chat.json"));
    }
}
