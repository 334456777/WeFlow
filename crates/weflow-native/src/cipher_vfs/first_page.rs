//! 打开时主文件的第 1 页没有通过校验：分清密钥不对和这一页正在被改写（#1644）。

use std::fs::File;
use std::io;

use super::{read_at, OPEN_ATTEMPTS, PAGE_SIZE};
use crate::sqlcipher::PageCipher;

/// 主文件 `file` 现在的第 1 页的加密字节。
pub(super) fn read(file: &File) -> io::Result<Vec<u8>> {
    let mut page = vec![0u8; PAGE_SIZE];
    read_at(file, &mut page, 0)?;
    Ok(page)
}

/// 主文件的第 1 页读出来是 `first`、没有通过 `cipher` 的校验，是因为它正在被改写：在几次之内读到了通过校验的。
/// 读不出来，或者还是上一次的字节、不是在改写时为 `false`。
///
/// `read` 再读一次这一页，`wait` 在第几次（从 1 起）之后、下一次之前等一会儿。第一次读之前不等：
/// 密钥是在读出 `first` 之后派生的，约 0.1 秒，比写一页长得多。所以密钥不对时只多读一页。
pub(super) fn settles(
    first: &[u8],
    cipher: &PageCipher,
    mut read: impl FnMut() -> io::Result<Vec<u8>>,
    mut wait: impl FnMut(u64),
) -> bool {
    let mut seen = first.to_vec();
    for attempt in 0..OPEN_ATTEMPTS - 1 {
        if attempt > 0 {
            wait(attempt);
        }
        match read() {
            Ok(now) if now != seen => {
                if cipher.verify(1, &now).is_ok() {
                    return true;
                }
                seen = now;
            }
            _ => return false,
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::Arc;

    use super::super::tests::{temp_dir, wal_of_page};
    use super::super::{open_connection, sibling, CipherFile, OPEN_ATTEMPTS, PAGE_SIZE};
    use super::settles;
    use crate::sqlcipher::testutil::{encrypt_db, encrypt_page, plain_db, SALT};
    use crate::sqlcipher::{key_slot, PageCipher};

    /// 一个数据库文件，它的原始密钥 `raw` 只有一个测试用，所以打开时还没有派生过。
    struct World {
        raw: [u8; 32],
        path: PathBuf,
        plain: Vec<u8>,
        cipher: PageCipher,
        _dir: crate::fixture::TestDir,
    }

    impl World {
        fn new(tag: &str, raw: [u8; 32]) -> Self {
            let dir = temp_dir(tag);
            Self {
                raw,
                path: dir.join("a.db"),
                plain: plain_db(&["row"]),
                cipher: PageCipher::derive(&raw, &SALT),
                _dir: dir,
            }
        }

        /// 加密后的数据库，第 1 页改写到一半：前半是新写的，后半还是旧的。
        fn torn(&self) -> Vec<u8> {
            let mut enc = encrypt_db(&self.plain, &self.cipher);
            let new = encrypt_page(&self.cipher, 1, &self.plain[..PAGE_SIZE], [9; 16]);
            enc[..PAGE_SIZE / 2].copy_from_slice(&new[..PAGE_SIZE / 2]);
            enc
        }

        fn write(&self, bytes: &[u8]) {
            fs::write(&self.path, bytes).unwrap();
        }

        /// 打开文件，读出唯一的一行。
        fn read(&self) -> anyhow::Result<String> {
            let file = Arc::new(CipherFile::open(&self.path, &self.raw, None)?);
            let conn = open_connection(file)?;
            Ok(conn.query_row("select v from t", [], |r| r.get(0))?)
        }

        /// 打不开文件的报错。
        fn refusal(&self) -> String {
            format!("{:#}", self.read().unwrap_err())
        }
    }

    /// 微信正在把 WAL 中的第 1 页写回主文件：密钥由 WAL 中的副本确认。
    #[test]
    fn a_first_page_being_checkpointed_is_read_from_the_wal() {
        let world = World::new("checkpointing-page-1", [0x31; 32]);
        world.write(&world.torn());
        let wal = wal_of_page(&world.cipher, &world.plain, 1, |_| ());
        fs::write(sibling(&world.path, "-wal"), wal).unwrap();
        assert_eq!(world.read().unwrap(), "row");
    }

    /// 读到的第 1 页是撕裂的，派生密钥期间写完了：重新读，不说密钥不对。
    #[test]
    fn a_first_page_written_while_the_key_is_derived_is_read_again() {
        let world = World::new("settling-page-1", [0x32; 32]);
        world.write(&world.torn());
        let slot = key_slot(&world.raw, SALT);
        let held = slot.lock().unwrap();
        let read = std::thread::scope(|s| {
            let reading = s.spawn(|| world.read());
            // 表、这里和打开文件的线程各有一份：那个线程读过第 1 页，正等着派生
            while Arc::strong_count(&slot) < 3 && !reading.is_finished() {
                std::thread::yield_now();
            }
            world.write(&encrypt_db(&world.plain, &world.cipher));
            drop(held);
            reading.join().unwrap()
        });
        assert_eq!(read.unwrap(), "row");
    }

    /// 第 1 页对不上而文件一直没有变：报告密钥不对。第 1 页完整了就打得开。
    #[test]
    fn a_first_page_that_stays_wrong_is_reported_as_the_wrong_key() {
        let world = World::new("wrong-page-1", [0x33; 32]);
        world.write(&world.torn());
        let start = format!(
            "cannot decrypt {} with the configured database key: ",
            world.path.display()
        );
        let why = world.refusal();
        assert!(why.starts_with(&start), "{why}");
        // WAL 里的副本也对不上
        let wal = wal_of_page(&world.cipher, &world.plain, 1, |page| page[300] ^= 1);
        fs::write(sibling(&world.path, "-wal"), wal).unwrap();
        let why = world.refusal();
        assert!(why.starts_with(&start), "{why}");
        fs::remove_file(sibling(&world.path, "-wal")).unwrap();
        world.write(&encrypt_db(&world.plain, &world.cipher));
        assert_eq!(world.read().unwrap(), "row");
    }

    /// 依次读到 `pages`（编号的页，`None` 是读不出来）时的结果，以及读了几次、等了几次；`WHOLE` 是通过校验的那一页。
    fn settled(cipher: &PageCipher, pages: &[Option<u8>]) -> (bool, usize, usize) {
        let whole = encrypt_page(cipher, 1, &plain_db(&["row"])[..PAGE_SIZE], [1; 16]);
        let page = |n: u8| {
            let mut page = whole.clone();
            page[300] ^= n;
            page
        };
        let (reads, waits) = (Cell::new(0), Cell::new(0));
        let read = || {
            let next = pages[reads.replace(reads.get() + 1)];
            next.map(page)
                .ok_or_else(|| std::io::ErrorKind::Other.into())
        };
        let wait = |attempt: u64| {
            waits.set(waits.get() + 1);
            assert_eq!(attempt, waits.get());
        };
        let settled = settles(&page(1), cipher, read, wait);
        (settled, reads.get(), usize::try_from(waits.get()).unwrap())
    }

    const WHOLE: Option<u8> = Some(0);

    /// 密钥不对时第 1 页不变，只多读一次、不等；在改写的接着读，次数有限。
    #[test]
    fn a_first_page_is_read_again_only_while_it_changes() {
        let cipher = PageCipher::derive(&[0x34; 32], &SALT);
        let settled = |pages: &[Option<u8>]| settled(&cipher, pages);
        assert_eq!(settled(&[Some(1)]), (false, 1, 0), "unchanged");
        assert_eq!(settled(&[None]), (false, 1, 0), "unreadable");
        assert_eq!(settled(&[WHOLE]), (true, 1, 0));
        assert_eq!(settled(&[Some(2), Some(2)]), (false, 2, 1));
        assert_eq!(settled(&[Some(2), Some(3), WHOLE]), (true, 3, 2));
        let most = usize::try_from(OPEN_ATTEMPTS).unwrap() - 1;
        let changing: Vec<Option<u8>> = (2..10).map(Some).collect();
        assert_eq!(
            settled(&changing),
            (false, most, most - 1),
            "always changing"
        );
    }
}
