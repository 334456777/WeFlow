//! 解密 VFS 的临时文件。
//!
//! 查询的中间结果多到页缓存放不下时，SQLite 把排序和物化的子查询写进临时文件（文件名为空指针），
//! 这些文件交给系统的 VFS，由它在系统的临时目录里创建。系统的临时目录写不进时改放在内存里，见 [`open`]。

use std::ffi::c_int;

use rusqlite::ffi;

/// SQLite 自带的内存 VFS，没有时为空指针。用空的文件名打开的是只属于这个文件的一块内存，关闭时释放，
/// 最大 1 GiB（`SQLITE_MEMDB_DEFAULT_MAXSIZE`）。
fn memory_vfs() -> *mut ffi::sqlite3_vfs {
    // SAFETY: 按名字查找已注册的 VFS，名字以 NUL 结尾
    unsafe { ffi::sqlite3_vfs_find(c"memdb".as_ptr()) }
}

/// 内存 VFS 的文件结构体的字节数，没有内存 VFS 时为 0：解密 VFS 的 `szOsFile` 也要容得下它。
pub(super) fn memory_file_size() -> c_int {
    // SAFETY: 内存 VFS 不为空时一直有效到进程结束
    unsafe { memory_vfs().as_ref() }.map_or(0, |m| m.szOsFile)
}

/// 用系统的 VFS `system` 打开 SQLite 要的一个临时文件，参数是 SQLite 交给 `xOpen` 的。
///
/// 系统的临时目录写不进时（如以低完整性运行的 Windows 进程）改放在内存里：否则读取的条数一多，就以
/// 「unable to open database file」失败（#1692）。
///
/// # Safety
///
/// `system` 一直有效到进程结束；`file` 是 SQLite 交给 `xOpen`、等待填写的文件结构体，字节数不小于 `system`
/// 的 `szOsFile` 和 [`memory_file_size`]。
pub(super) unsafe fn open(
    system: *mut ffi::sqlite3_vfs,
    file: *mut ffi::sqlite3_file,
    flags: c_int,
    out_flags: *mut c_int,
) -> c_int {
    // SAFETY: 按调用方的承诺，`system` 有效、`file` 等待填写；空的文件名让系统的 VFS 自己取一个临时文件的名字
    let rc = unsafe {
        match (*system).xOpen {
            Some(open) => open(system, std::ptr::null(), file, flags, out_flags),
            None => ffi::SQLITE_CANTOPEN,
        }
    };
    if rc == ffi::SQLITE_OK {
        return rc;
    }
    let memory = memory_vfs();
    // SAFETY: 内存 VFS 不为空时一直有效到进程结束，`file` 容得下它的文件结构体；
    // 系统的 VFS 打开失败时没有在其中留下要关闭的东西
    unsafe {
        (*file).pMethods = std::ptr::null();
        match memory.as_ref().and_then(|m| m.xOpen) {
            Some(open) => open(memory, std::ptr::null(), file, flags, out_flags),
            None => rc,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::{c_char, c_int, CStr};
    use std::fs;
    use std::path::Path;
    use std::sync::atomic::{AtomicI32, Ordering};
    use std::sync::{Arc, Mutex};

    use rusqlite::{ffi, Connection};

    use super::super::tests::{big, temp_dir};
    use super::super::{decrypting_vfs, open_connection_with, register_vfs, CipherFile};
    use crate::sqlcipher::testutil::{encrypt_db, KEY, SALT};
    use crate::sqlcipher::PageCipher;

    type Open = unsafe extern "C" fn(
        *mut ffi::sqlite3_vfs,
        *const c_char,
        *mut ffi::sqlite3_file,
        c_int,
        *mut c_int,
    ) -> c_int;

    /// 两种临时文件：排序溢出的部分和物化的中间结果。
    const KINDS: c_int = ffi::SQLITE_OPEN_TEMP_JOURNAL | ffi::SQLITE_OPEN_TRANSIENT_DB;

    /// `counted_open`、`refused_open` 各自收到过的临时文件的种类。
    static COUNTED: AtomicI32 = AtomicI32::new(0);
    static REFUSED: AtomicI32 = AtomicI32::new(0);

    fn system_vfs() -> *mut ffi::sqlite3_vfs {
        register_vfs().unwrap();
        // SAFETY: 查找默认的 VFS；解密 VFS 注册时没有设为默认
        unsafe { ffi::sqlite3_vfs_find(std::ptr::null()) }
    }

    /// 交给系统的 VFS 打开。
    unsafe fn pass(
        name: *const c_char,
        file: *mut ffi::sqlite3_file,
        flags: c_int,
        out: *mut c_int,
    ) -> c_int {
        let system = system_vfs();
        // SAFETY: 系统的 VFS 一直有效到进程结束，其余的参数是 SQLite 原样传来的
        unsafe { (*system).xOpen.unwrap()(system, name, file, flags, out) }
    }

    /// 照常打开，临时文件的种类记在 `COUNTED` 里。
    unsafe extern "C" fn counted_open(
        _: *mut ffi::sqlite3_vfs,
        name: *const c_char,
        file: *mut ffi::sqlite3_file,
        flags: c_int,
        out: *mut c_int,
    ) -> c_int {
        if name.is_null() {
            COUNTED.fetch_or(flags & KINDS, Ordering::Relaxed);
        }
        // SAFETY: 参数是 SQLite 原样传来的
        unsafe { pass(name, file, flags, out) }
    }

    /// 像写不进系统临时目录的进程那样打不开临时文件，它们的种类记在 `REFUSED` 里。
    unsafe extern "C" fn refused_open(
        _: *mut ffi::sqlite3_vfs,
        name: *const c_char,
        file: *mut ffi::sqlite3_file,
        flags: c_int,
        out: *mut c_int,
    ) -> c_int {
        if name.is_null() {
            REFUSED.fetch_or(flags & KINDS, Ordering::Relaxed);
            return ffi::SQLITE_CANTOPEN;
        }
        // SAFETY: 参数是 SQLite 原样传来的
        unsafe { pass(name, file, flags, out) }
    }

    /// 经名为 `name` 的解密 VFS 打开 `path`；这个 VFS 的系统 VFS 是默认 VFS 的副本，只把 `xOpen` 换成 `open`。
    fn open_over(name: &'static CStr, open: Open, path: &Path) -> Connection {
        static REGISTERING: Mutex<()> = Mutex::new(());
        let system = system_vfs();
        {
            let _held = REGISTERING.lock().unwrap();
            // SAFETY: 名字以 NUL 结尾
            if unsafe { ffi::sqlite3_vfs_find(name.as_ptr()) }.is_null() {
                // SAFETY: 系统的 VFS 一直有效到进程结束；副本和新的 VFS 被有意泄漏，名字是 `'static` 字符串，
                // 都比任何连接存活得久
                unsafe {
                    let under = Box::leak(Box::new(ffi::sqlite3_vfs {
                        pNext: std::ptr::null_mut(),
                        xOpen: Some(open),
                        ..*system
                    }));
                    let vfs = Box::leak(Box::new(decrypting_vfs(name, under)));
                    assert_eq!(ffi::sqlite3_vfs_register(vfs, 0), ffi::SQLITE_OK);
                }
            }
        }
        let cf = Arc::new(CipherFile::open(path, &KEY, None).unwrap());
        open_connection_with(cf, name).unwrap()
    }

    /// 约 3.6 MB 的排序，不带和带 `limit` 各一次，各返回行数和第一行的开头。
    ///
    /// 不带 `limit` 时由排序器排序，超过留在内存里的约 1 MB 就把排好的部分写进临时文件；
    /// 带 `limit` 时放进临时的索引，超过它约 2 MB 的页缓存就写进临时文件，如读取消息时的 `order by … limit`。
    fn sorts_that_spill(path: &Path, name: &'static CStr, open: Open) -> [(usize, String); 2] {
        let conn = open_over(name, open, path);
        conn.pragma_update(None, "cache_size", 10).unwrap();
        conn.pragma_update(None, "temp_store", 1).unwrap();
        ["", "limit 100000"].map(|limit| {
            let mut stmt = conn
                .prepare(&format!(
                    "select a.v from t a, (select 1 union all select 2 union all select 3)
                     order by substr(a.v, 3) desc {limit}"
                ))
                .unwrap();
            let sorted: Vec<String> = stmt
                .query_map([], |r| r.get(0))
                .unwrap()
                .map(Result::unwrap)
                .collect();
            (sorted.len(), sorted[0][..6].to_owned())
        })
    }

    fn database(tag: &str) -> (crate::fixture::TestDir, std::path::PathBuf) {
        let dir = temp_dir(tag);
        let path = dir.join("a.db");
        fs::write(
            &path,
            encrypt_db(&big("d"), &PageCipher::derive(&KEY, &SALT)),
        )
        .unwrap();
        (dir, path)
    }

    /// 两次排序的结果：最大的是第 1999 行，每行出现 3 次。
    fn expected() -> [(usize, String); 2] {
        [(6000, "d01999".to_owned()), (6000, "d01999".to_owned())]
    }

    #[test]
    fn temp_files_go_to_the_system_vfs() {
        let (_dir, path) = database("temp");
        let got = sorts_that_spill(&path, c"weflow-test-temp-counted", counted_open);
        assert_eq!(got, expected());
        assert_eq!(COUNTED.load(Ordering::Relaxed), KINDS, "both sorts spill");
    }

    #[test]
    fn temp_files_stay_in_memory_when_the_system_vfs_cannot_create_them() {
        // 写不进系统临时目录的进程（如以低完整性运行的 Windows 进程）建不出临时文件（#1692）
        let (_dir, path) = database("temp-refused");
        let got = sorts_that_spill(&path, c"weflow-test-temp-refused", refused_open);
        assert_eq!(got, expected());
        assert_eq!(REFUSED.load(Ordering::Relaxed), KINDS, "both sorts spill");
    }
}
