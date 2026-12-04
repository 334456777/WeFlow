//! 主文件里 SQLite 用来加锁的字节（#1654）。
//!
//! 它们在文件的 1 GiB 处，只有大于 1 GiB 的数据库才有这一页。SQLite 从不用这一页存数据，也从不写它：
//! 数据库长过它时留下的是 0，WAL 里没有它，SQLCipher 的完整性检查跳过它。Windows 上别的程序读不出独占锁住的字节，
//! 读取的范围只要碰到一个就整个失败；SQLite 的最后一个连接关闭时，在独占它们期间做完 checkpoint。
//! 其他系统上字节锁都不影响读取。

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::ops::Range;

use crate::sqlcipher::PAGE_SIZE;

/// 锁住的字节：SQLite 的 `PENDING_BYTE`、`RESERVED_BYTE` 和 `SHARED_SIZE` 个字节。
const LOCK_BYTES: Range<u64> = 0x4000_0000..0x4000_0200;

/// 锁住的字节所在的页（SQLite 的 `PAGER_SJ_PGNO`）。
#[expect(clippy::cast_possible_truncation, reason = "值为 262145")]
pub(super) const LOCK_PAGE: u32 = (LOCK_BYTES.start / PAGE_SIZE as u64) as u32 + 1;

/// 读不出来是因为要读的字节被别的程序锁住了。只有 Windows 上会这样。
pub(super) fn is_lock_violation(error: &io::Error) -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::ERROR_LOCK_VIOLATION;
        error.raw_os_error().map(i32::cast_unsigned) == Some(ERROR_LOCK_VIOLATION)
    }
    #[cfg(not(windows))]
    {
        let _ = error;
        false
    }
}

/// 从头到尾读出一个数据库的主文件，供备份用。
///
/// 读到 SQLite 的锁、它们又被独占着时，同一页其余的字节都是 0 的话，锁住的字节也当作 0：SQLite 从不写这一页。
/// 其余的字节不全是 0，或者这一页不完整时，不知道锁住的是什么，读取失败。
#[derive(Debug)]
pub struct DatabaseBytes {
    file: File,
}

impl DatabaseBytes {
    /// 从 `file` 现在的位置读起。
    pub fn new(file: File) -> Self {
        Self { file }
    }

    /// 从 `at` 起的 `buf.len()` 个字节中有锁住的字节，因 `locked` 没有读出来：读出它们之前的部分，
    /// 或者把锁住的填成 0。
    fn read_around(&mut self, buf: &mut [u8], at: u64, locked: io::Error) -> io::Result<usize> {
        if at + buf.len() as u64 <= LOCK_BYTES.start || at >= LOCK_BYTES.end {
            return Err(locked); // 锁住的是别的字节
        }
        if at < LOCK_BYTES.start {
            return (&mut self.file).take(LOCK_BYTES.start - at).read(buf);
        }
        let mut rest = Vec::new();
        let length = LOCK_BYTES.start + PAGE_SIZE as u64 - LOCK_BYTES.end;
        self.file.seek(SeekFrom::Start(LOCK_BYTES.end))?;
        (&mut self.file).take(length).read_to_end(&mut rest)?;
        if rest.len() as u64 != length || rest.iter().any(|b| *b != 0) {
            return Err(locked);
        }
        let mut zeros = io::repeat(0).take(LOCK_BYTES.end - at);
        let filled = zeros.read(buf)?;
        self.file.seek(SeekFrom::Start(at + filled as u64))?;
        Ok(filled)
    }
}

impl Read for DatabaseBytes {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.file.read(buf) {
            Err(e) if is_lock_violation(&e) => {
                let at = self.file.stream_position()?;
                self.read_around(buf, at, e)
            }
            read => read,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::io::{Read, Seek, SeekFrom, Write};
    use std::path::Path;

    use super::super::tests::temp_dir;
    use super::super::CipherFile;
    use super::{DatabaseBytes, LOCK_BYTES, LOCK_PAGE, PAGE_SIZE};
    use crate::sqlcipher::testutil::{encrypt_db, encrypt_page, plain_db, KEY, SALT};
    use crate::sqlcipher::{PageCipher, RESERVE};

    /// 第 `pgno` 页从文件的哪个字节起。
    fn start(pgno: u32) -> u64 {
        u64::from(pgno - 1) * PAGE_SIZE as u64
    }

    /// 让 `path` 处的文件没有写的部分不占磁盘；别的系统上本来就不占，不支持的卷上照样能写，只是占满磁盘。
    fn set_sparse(path: &Path) {
        if cfg!(windows) {
            let _ = std::process::Command::new("fsutil")
                .args(["sparse", "setflag"])
                .arg(path)
                .output();
        }
    }

    /// 在 `path` 建一个 `pages` 页的文件，没有写的部分不占磁盘。
    fn sparse(path: &Path, pages: u32) -> File {
        let file = File::create(path).unwrap();
        set_sparse(path);
        file.set_len(start(pages + 1)).unwrap();
        file
    }

    /// 把 `bytes` 写在第 `pgno` 页的开头。
    fn write_page(mut file: &File, pgno: u32, bytes: &[u8]) {
        file.seek(SeekFrom::Start(start(pgno))).unwrap();
        file.write_all(bytes).unwrap();
    }

    /// 锁住的字节就是 SQLite 锁住的字节：独占数据库期间，Windows 上别的句柄恰好读不出它们，前后都读得出来。
    #[cfg(windows)]
    #[test]
    fn the_lock_bytes_are_those_sqlite_locks() {
        use super::super::read_at;
        use super::is_lock_violation;
        let dir = temp_dir("lock-bytes");
        let path = dir.join("plain.db");
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch("create table t(v); begin exclusive")
            .unwrap();
        set_sparse(&path);
        let file = File::options().read(true).write(true).open(&path).unwrap();
        file.set_len(LOCK_BYTES.end + 1).unwrap();
        let mut byte = [0u8; 1];
        for at in [LOCK_BYTES.start - 1, LOCK_BYTES.end] {
            read_at(&file, &mut byte, at).unwrap();
        }
        // `PENDING_BYTE`、`RESERVED_BYTE` 和 `SHARED_SIZE` 的两头
        for at in [0, 1, 2, 511].map(|n| LOCK_BYTES.start + n) {
            let locked = read_at(&file, &mut byte, at).unwrap_err();
            assert!(is_lock_violation(&locked), "{at:#x}: {locked}");
        }
        conn.execute_batch("rollback").unwrap();
        read_at(&file, &mut byte, LOCK_BYTES.start).unwrap();
        // SQLite 按文件头里的页数读数据库，不受文件多长影响
        let tables: i64 = conn
            .query_row("select count(*) from sqlite_master", [], |r| r.get(0))
            .unwrap();
        assert_eq!(tables, 1);
    }

    /// 大于 1 GiB 的库：锁页前后的页照常读取，锁页当作没有写过；锁着（Windows 上读不出来）的时候也一样。
    #[test]
    fn the_pages_around_the_lock_page_are_read_while_it_is_locked() {
        let dir = temp_dir("lock-page");
        let path = dir.join("a.db");
        let cipher = PageCipher::derive(&KEY, &SALT);
        let file = sparse(&path, LOCK_PAGE + 2);
        write_page(&file, 1, &encrypt_db(&plain_db(&["row"]), &cipher));
        let pages = [LOCK_PAGE - 1, LOCK_PAGE + 1, LOCK_PAGE + 2];
        let plain = |pgno: u32| {
            let mut page = vec![pgno.to_le_bytes()[0]; PAGE_SIZE];
            page[PAGE_SIZE - RESERVE..].fill(0);
            page
        };
        for pgno in pages {
            write_page(
                &file,
                pgno,
                &encrypt_page(&cipher, pgno, &plain(pgno), [5; 16]),
            );
        }
        drop(file);
        #[cfg(windows)]
        let _held = super::super::tests::lock(&path, 0x4000_0000..0x4000_0200);
        let cf = CipherFile::open(&path, &KEY, None).unwrap();
        assert_eq!(cf.page_count(), LOCK_PAGE + 2);
        let mut page = vec![0u8; PAGE_SIZE];
        for pgno in pages {
            cf.page(pgno, &mut page).unwrap();
            assert_eq!(page, plain(pgno), "page {pgno}");
        }
        page.fill(0xaa);
        cf.page(LOCK_PAGE, &mut page).unwrap();
        assert!(page.iter().all(|b| *b == 0));
        assert!(!cf.is_stale());
        // 数据库的最后一页是锁页的前一页时，文件也可能长到锁页为止
        let len = start(LOCK_PAGE + 1);
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(len)
            .unwrap();
        let cf = CipherFile::open(&path, &KEY, None).unwrap();
        cf.page(LOCK_PAGE - 1, &mut page).unwrap();
        assert_eq!(page, plain(LOCK_PAGE - 1));
        cf.page(LOCK_PAGE, &mut page).unwrap();
        assert!(page.iter().all(|b| *b == 0));
    }

    /// [`tail`] 从锁住的字节之前多少字节读起：不是 64 KiB 的整数倍，有一次读取从中间碰到它们。
    const BEFORE: u64 = 64 * 1024 + 100;

    /// 从锁住的字节之前 [`BEFORE`] 字节起的全部内容，像备份那样一次读 64 KiB。
    fn tail(path: &Path) -> std::io::Result<Vec<u8>> {
        let mut file = File::open(path).unwrap();
        file.seek(SeekFrom::Start(LOCK_BYTES.start - BEFORE))
            .unwrap();
        let mut reader = DatabaseBytes::new(file);
        let (mut out, mut buf) = (Vec::new(), vec![0xaa; 64 * 1024]);
        loop {
            match reader.read(&mut buf)? {
                0 => return Ok(out),
                n => out.extend_from_slice(&buf[..n]),
            }
        }
    }

    /// 备份读出的内容与文件的相同，锁着的时候也一样，不论锁住了多少、从哪里读起。
    #[test]
    fn a_database_is_read_whole_around_its_lock_bytes() {
        let dir = temp_dir("lock-backup");
        let path = dir.join("a.db");
        let file = sparse(&path, LOCK_PAGE + 20);
        for pgno in [LOCK_PAGE - 1, LOCK_PAGE + 1, LOCK_PAGE + 20] {
            let byte = pgno.to_le_bytes()[0];
            write_page(&file, pgno, &[byte; PAGE_SIZE]);
        }
        let mut whole = Vec::new();
        let mut direct = File::open(&path).unwrap();
        direct
            .seek(SeekFrom::Start(LOCK_BYTES.start - BEFORE))
            .unwrap();
        direct.read_to_end(&mut whole).unwrap();
        assert!(tail(&path).unwrap() == whole);
        #[cfg(windows)]
        {
            use super::super::tests::lock;
            use super::is_lock_violation;
            let first = 0x4000_0000;
            // 独占时、只有 `PENDING_BYTE`、`RESERVED_BYTE` 或 `SHARED_SIZE` 的，以及只有其中一个字节的
            for bytes in [0..512, 0..1, 1..2, 2..512, 511..512] {
                let _held = lock(&path, first + bytes.start..first + bytes.end);
                assert!(tail(&path).unwrap() == whole, "{bytes:?}");
            }
            // 锁住的不是 SQLite 的锁，或者不知道锁住的是什么：读不出来
            let others = [
                first - 1..first,
                first - 1..first + 1,
                first..first + 513,
                first + 512..first + 513,
                first + 4096..first + 4097,
            ];
            for bytes in others {
                let _held = lock(&path, bytes.clone());
                let locked = tail(&path).unwrap_err();
                assert!(is_lock_violation(&locked), "{bytes:?}: {locked}");
            }
            write_page(&file, LOCK_PAGE, &[1; PAGE_SIZE]);
            assert!(tail(&path).unwrap() != whole);
            {
                let _held = lock(&path, first..first + 512);
                assert!(is_lock_violation(&tail(&path).unwrap_err()));
            }
            file.set_len(LOCK_BYTES.start + 100).unwrap();
            assert_eq!(tail(&path).unwrap().len() as u64, BEFORE + 100);
            let _held = lock(&path, first..first + 512);
            assert!(is_lock_violation(&tail(&path).unwrap_err()));
        }
    }
}
