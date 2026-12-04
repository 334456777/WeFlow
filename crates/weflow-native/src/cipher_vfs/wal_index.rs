//! wal-index（`-shm`，SQLite 的明文格式）中与 checkpoint 有关的内容。
//!
//! SQLite 的锁是它的第 120 到 127 字节上的字节锁，这些字节没有内容。Windows 上别的句柄读不出独占锁住的字节，
//! 读取的范围只要碰到一个就整个失败：微信的写事务独占第 120 字节，checkpoint 独占第 121 字节，
//! 读者换标记时短暂独占自己的那个。这时绕开它们读取（#1649）。第 128 字节既是 checkpoint 的进度，又是一个锁：
//! 第一个连接把文件截短时独占它一会儿，之后各个连接共用它，不影响读取。其他系统上字节锁都不影响读取。

use std::fs::File;
use std::io;
use std::ops::Range;
use std::path::Path;

use super::lock_bytes::is_lock_violation;
use super::read_at;

/// 头的两份副本和 checkpoint 的信息的字节数（SQLite 的 `WALINDEX_HDR_SIZE`）。
const HEAD: usize = 136;
/// SQLite 的锁所在的字节（`WALINDEX_LOCK_OFFSET` 起的 8 个）。
const LOCKS: Range<usize> = 120..128;

/// 两份头不一致时，连同第一次最多读几次。
const READS: usize = 3;

/// wal-index `file` 现在的状态。头还没初始化，或者几次读到的两份头都不一致（正在改写）时为 `None`。
///
/// # Errors
///
/// 文件太短（`UnexpectedEof`），或者系统读不出来。
pub(super) fn read(file: &File) -> io::Result<Option<ShmState>> {
    settled(|| read_head(file))
}

/// `read` 读出的开头的状态，直到两份头一致，最多读 [`READS`] 次（#1654）。
fn settled(mut read: impl FnMut() -> io::Result<[u8; HEAD]>) -> io::Result<Option<ShmState>> {
    for _ in 0..READS {
        let state = ShmState::parse(&read()?);
        if state.is_some() {
            return Ok(state);
        }
    }
    Ok(None)
}

/// wal-index `file` 现在的开头，供 [`ShmState::parse`] 使用；[`LOCKS`] 中的字节没有意义。
///
/// # Errors
///
/// 文件太短（`UnexpectedEof`），或者系统读不出来。
fn read_head(file: &File) -> io::Result<[u8; HEAD]> {
    let mut head = [0u8; HEAD];
    match read_at(file, &mut head, 0) {
        Err(e) if in_use(&e) => {
            // 先读锁之后的 checkpoint 的进度，再读它之前的盐：反过来的话，WAL 在两次读取之间换代时，
            // 会得到旧的盐和已经清零的进度，看不出旧的 WAL 上有过 checkpoint
            let after = LOCKS.end;
            read_at(file, &mut head[after..], after as u64)?;
            read_at(file, &mut head[..LOCKS.start], 0)?;
        }
        read => read?,
    }
    Ok(head)
}

/// 打开 `path` 处的 wal-index，读出它的状态。没有或不让打开时都为 `None`，
/// 太短、头还没初始化或正在改写时状态为 `None`。
///
/// # Errors
///
/// 别的程序正占着它（[`in_use`]），不知道里面是什么。
pub(super) fn open(path: &Path) -> io::Result<(Option<File>, Option<ShmState>)> {
    let file = match File::open(path) {
        Err(e) if in_use(&e) => return Err(e),
        opened => opened.ok(),
    };
    let state = match file.as_ref().map(read) {
        Some(Err(e)) if in_use(&e) => return Err(e),
        Some(Ok(state)) => state,
        Some(Err(_)) | None => None,
    };
    Ok((file, state))
}

/// 打不开或读不出来是因为别的程序正占着：锁住了要读的字节，或者打开它时不与别的程序共用。只有 Windows 上会这样。
fn in_use(error: &io::Error) -> bool {
    #[cfg(windows)]
    let unshared = {
        use windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION;
        error.raw_os_error().map(i32::cast_unsigned) == Some(ERROR_SHARING_VIOLATION)
    };
    #[cfg(not(windows))]
    let unshared = false;
    unshared || is_lock_violation(error)
}

/// wal-index 中与 checkpoint 有关的内容：WAL 的代次（盐），以及已经或正在写回主文件的帧数。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct ShmState {
    pub(super) salt: [u8; 8],
    pub(super) backfilled: u32,
    pub(super) attempted: u32,
}

impl ShmState {
    /// 解析 `-shm` 文件的前 136 字节（48 字节的头的两份副本，之后是 checkpoint 的信息）。
    /// 头还没初始化或正在改写（两份副本不一致）时为 `None`。
    pub(super) fn parse(b: &[u8]) -> Option<Self> {
        if b.len() < HEAD || b[12] == 0 || b[0..48] != b[48..96] {
            return None;
        }
        let u32_at = |i: usize| b.get(i..)?.first_chunk().copied().map(u32::from_ne_bytes);
        Some(Self {
            salt: *b.get(32..)?.first_chunk()?,
            backfilled: u32_at(96)?,
            attempted: u32_at(128)?,
        })
    }

    /// checkpoint 可能已经写进主文件的帧数。
    pub(super) fn written(&self) -> u32 {
        self.backfilled.max(self.attempted)
    }
}

#[cfg(test)]
mod tests {
    use std::fs::{self, File};

    use super::super::sibling;
    use super::super::tests::{shm, temp_dir};
    use super::{open, read_head, settled, ShmState, HEAD, READS};

    /// 没有 wal-index、它太短、头还没初始化或两份头不一致时都没有状态，不算读不出来。
    #[test]
    fn an_index_without_a_whole_header_has_no_state() {
        let dir = temp_dir("index-open");
        let path = dir.join("a.db-shm");
        let (file, state) = open(&path).unwrap();
        assert!(file.is_none() && state.is_none());
        let whole = shm((1, 2), 3, 5);
        let mut uninitialized = whole.clone();
        uninitialized[12] = 0;
        uninitialized[48 + 12] = 0;
        let mut rewritten = whole.clone();
        rewritten[48 + 16] ^= 0x01;
        for (tag, index) in [
            ("empty", &[][..]),
            ("short", &whole[..HEAD - 1]),
            ("uninitialized", &uninitialized),
            ("rewritten", &rewritten),
        ] {
            fs::write(&path, index).unwrap();
            let (file, state) = open(&path).unwrap();
            assert!(file.is_some() && state.is_none(), "{tag}");
        }
        fs::write(&path, &whole[..HEAD]).unwrap();
        let (_, state) = open(&path).unwrap();
        let state = state.unwrap();
        assert_eq!((state.backfilled, state.attempted), (3, 5));
    }

    /// 读到的两份头不一致（正在改写）时再读，一致了就有状态；一直不一致时读几次就不再读。读不出来时不再读。
    #[test]
    fn an_index_being_rewritten_is_read_again() {
        let whole: [u8; HEAD] = *shm((1, 2), 3, 5).first_chunk().unwrap();
        let mut rewritten = whole;
        rewritten[48 + 16] ^= 0x01;
        // 依次读到 `heads`（`None` 是读不出来）时的状态，以及读了几次
        let settle = |heads: &[Option<[u8; HEAD]>]| {
            let mut reads = 0;
            let state = settled(|| {
                reads += 1;
                heads[reads - 1].ok_or_else(|| std::io::ErrorKind::UnexpectedEof.into())
            });
            (state.map_err(|e| e.kind()), reads)
        };
        let state = ShmState::parse(&whole);
        assert!(state.is_some());
        assert_eq!(settle(&[Some(whole)]), (Ok(state), 1));
        assert_eq!(settle(&[Some(rewritten), Some(whole)]), (Ok(state), 2));
        let again = [Some(rewritten), Some(rewritten), Some(whole)];
        assert_eq!(settle(&again), (Ok(state), READS));
        assert_eq!(settle(&[Some(rewritten); READS]), (Ok(None), READS));
        let unreadable = Err(std::io::ErrorKind::UnexpectedEof);
        assert_eq!(settle(&[Some(rewritten), None]), (unreadable, 2));
    }

    /// SQLite 自己写的 wal-index：写事务没有结束（Windows 上独占着第 120 字节）时，从另一个句柄读到的盐与 WAL
    /// 头的相同；checkpoint 之后读到写回的帧数。
    #[test]
    fn the_index_of_a_database_being_written_is_read() {
        let dir = temp_dir("index-sqlite");
        let path = dir.join("plain.db");
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(
            "pragma journal_mode = wal; create table t(v); insert into t values (1);
             begin immediate; insert into t values (2);",
        )
        .unwrap();
        let shm = File::open(sibling(&path, "-shm")).unwrap();
        let state = || ShmState::parse(&read_head(&shm).unwrap()).unwrap();
        let wal = fs::read(sibling(&path, "-wal")).unwrap();
        let writing = state();
        assert_eq!(writing.salt, wal[16..24]);
        assert_eq!(writing.written(), 0);
        conn.execute_batch("commit").unwrap();
        let frames: u32 = conn
            .query_row("pragma wal_checkpoint(passive)", [], |r| r.get(2))
            .unwrap();
        assert!(frames > 0);
        let done = state();
        assert_eq!(
            (done.salt, done.backfilled, done.attempted),
            (writing.salt, frames, frames)
        );
    }

    /// Windows 上别的句柄锁住了 SQLite 的锁所在的字节（写、checkpoint、恢复和 5 个读者），跨过它们的一次读取失败，
    /// 这里照样读到头和 checkpoint 的信息；这些内容也被锁住时才读不出来。
    #[cfg(windows)]
    #[test]
    fn the_index_is_read_around_its_locks() {
        use super::super::read_at;
        use super::super::tests::lock;
        use windows_sys::Win32::Foundation::ERROR_LOCK_VIOLATION;
        let violation = |e: std::io::Error| {
            let code = e.raw_os_error().and_then(|code| u32::try_from(code).ok());
            assert_eq!(code, Some(ERROR_LOCK_VIOLATION), "{e}");
        };
        let dir = temp_dir("index-locks");
        let path = dir.join("a.db-shm");
        fs::write(&path, shm((1, 2), 3, 5)).unwrap();
        let file = File::open(&path).unwrap();
        let state = || read_head(&file).map(|head| ShmState::parse(&head).unwrap());
        let free = state().unwrap();
        let each = (120..128).map(|byte| byte..byte + 1);
        for bytes in each.chain([120..122, 120..128]) {
            let _held = lock(&path, bytes.clone());
            violation(read_at(&file, &mut [0u8; HEAD], 0).unwrap_err());
            assert_eq!(state().unwrap(), free, "{bytes:?}");
        }
        for bytes in [0..1, 100..101, 128..129, 0..136] {
            let _held = lock(&path, bytes);
            violation(state().unwrap_err());
        }
        assert_eq!(state().unwrap(), free);
    }
}
