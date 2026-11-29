//! 读取表中每一行的几个整数列，只解密读到的字节。
//!
//! 需要每条消息某一列的查询（如一个会话有消息的日期）会让 SQLite 读取表的每个叶子页并解密整整 4 KiB，
//! 而查询要读的内容全在各单元开头的几十个字节里。这里直接遍历表的 B 树：内部页与 SQLite 读取时一样完整解密并校验；
//! 叶子页与 SQLite 的读取一样校验整页的 HMAC，所以在磁盘上损坏或被写入撕裂的页同样会让读取失败，
//! 但只解密页头、单元指针和每个单元记录开头所在的 16 字节块（CBC 解密一个块只需要它自身和前一个块），
//! 叶子页分给多个线程处理。
//!
//! 某一行要读的单元不是整数或空值、超出了记录存放在页内的部分，或者遇到 rowid 表不会有的页类型时，
//! 扫描以「不寻常」结束：调用方改用 SQL 读这张表。

use std::ops::ControlFlow;

use anyhow::{bail, Result};

use crate::cipher_vfs::CipherFile;
use crate::sqlcipher::{PageCipher, PAGE_SIZE, RESERVE};

/// 一页中存放 B 树内容的字节数（其余是 IV 和 HMAC）。
const USABLE: usize = PAGE_SIZE - RESERVE;
const BLOCK: usize = 16;
const LEAF_TABLE: u8 = 13;
const INTERIOR_TABLE: u8 = 5;

#[cfg(test)]
thread_local! {
    /// 测试设置它后，每张表都通过 SQL 读取，与扫描不读的表一样。
    pub(crate) static SQL_ONLY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// 表 `table` 的根页，以及 `columns` 在记录中的位置，供 [`int_columns`] 使用；扫描不读的表为 `None`：没有 rowid
/// 的表，或者缺少其中某一列的表。
pub(crate) fn target(
    conn: &rusqlite::Connection,
    table: &str,
    columns: &[&str],
) -> Result<Option<(u32, Vec<usize>)>> {
    #[cfg(test)]
    if SQL_ONLY.with(std::cell::Cell::get) {
        return Ok(None);
    }
    let one =
        |sql: &str, params: &[&dyn rusqlite::ToSql]| -> Result<Option<(i64, Option<String>)>> {
            let mut stmt = conn.prepare(sql)?;
            let mut rows = stmt.query(params)?;
            Ok(match rows.next()? {
                Some(r) => Some((r.get(0)?, r.get(1)?)),
                None => None,
            })
        };
    let Some((root, sql)) = one(
        "select rootpage, sql from sqlite_master where type = 'table' and name = ?1",
        &[&table],
    )?
    else {
        return Ok(None);
    };
    let without_rowid = sql.is_some_and(|sql| {
        sql.to_ascii_lowercase()
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .filter(|w| !w.is_empty())
            .collect::<Vec<_>>()
            .windows(2)
            .any(|w| w == ["without", "rowid"])
    });
    let Ok(root) = u32::try_from(root) else {
        return Ok(None);
    };
    if without_rowid {
        return Ok(None);
    }
    let mut places = Vec::with_capacity(columns.len());
    for column in columns {
        let place = one(
            "select cid, null from pragma_table_info(?1) where name = ?2",
            &[&table, column],
        )?;
        match place.and_then(|(cid, _)| usize::try_from(cid).ok()) {
            Some(cid) => places.push(cid),
            None => return Ok(None),
        }
    }
    Ok(Some((root, places)))
}

/// 扫描的一部分是读完了它的页中的每一行，还是停在了它不读的内容上（见模块文档）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scan {
    Done,
    Unusual,
}

/// 扫描时每个线程至少处理的叶子页数。
const PAGES_PER_PART: usize = 512;
/// 扫描最多使用的线程数：每页的 HMAC 是它的主要工作量。
const MAX_PARTS: usize = 8;
/// 一次校验 HMAC 的叶子页数，是 CPU 并行计算的哈希数（[`crate::sha512x4`]）的倍数。
const CHECKED_TOGETHER: usize = 4 * crate::sha512x4::LANES;

/// 读取 B 树从 `file` 的第 `root` 页开始的 rowid 表中每一行的 `columns` 单元（记录中的序号，顺序不限），
/// 空值为 `None`：叶子页分成几部分，各由一个线程读取，每部分用 `start` 建一个累加器，再用 `each`
/// 把这部分页中的每一行交给它，单元按 `columns` 的顺序排列。累加器返回的顺序不定；
/// 扫描遇到不读的内容时为 `None`。
pub(crate) fn int_columns<A: Send>(
    file: &CipherFile,
    root: u32,
    columns: &[usize],
    start: impl Fn() -> A + Sync,
    each: impl Fn(&mut A, &[Option<i64>]) + Sync,
) -> Result<Option<Vec<A>>> {
    rows(file, root, columns, None, start, |acc, row| {
        each(acc, row.ints);
    })
}

/// [`rows`] 交出的文本单元。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Text<'a> {
    /// 没有要求读文本单元，或者单元为空值。
    Null,
    /// 不超过要求的长度、存放在页内且是合法 UTF-8 的文本。
    Short(&'a str),
    /// 其他情况：更长的文本、延续到溢出页或不是 UTF-8 的文本，或者其他类型的单元。
    Other,
}

/// [`rows`] 交出的一行。
pub(crate) struct Row<'a> {
    pub(crate) rowid: i64,
    /// 要求读的整数单元，按要求的顺序排列；空值为 `None`。
    pub(crate) ints: &'a [Option<i64>],
    pub(crate) text: Text<'a>,
}

/// 同 [`int_columns`]，另外交出每一行的 rowid；`text` 给出一列和一个字节长度时，还把这一列的单元作为 [`Text`]
/// 交出：只解密不超过这个长度的文本。
pub(crate) fn rows<A: Send>(
    file: &CipherFile,
    root: u32,
    columns: &[usize],
    text: Option<(usize, usize)>,
    start: impl Fn() -> A + Sync,
    each: impl Fn(&mut A, Row<'_>) + Sync,
) -> Result<Option<Vec<A>>> {
    let Some(last) = columns.iter().copied().chain(text.map(|t| t.0)).max() else {
        bail!("no column asked for");
    };
    let Some(leaves) = leaf_pages(file, root)? else {
        return Ok(None);
    };
    let cpus = std::thread::available_parallelism().map_or(1, usize::from);
    let parts = (leaves.len() / PAGES_PER_PART).clamp(1, MAX_PARTS.min(cpus));
    let per_part = leaves.len().div_ceil(parts).max(1);
    let wanted = Wanted {
        columns,
        text,
        last,
    };
    let read = |pages: &[u32]| -> Result<Option<A>> {
        let mut acc = start();
        let mut page = Lazy::new(file.page_cipher());
        let mut values = vec![None; columns.len()];
        let mut serials: Vec<u64> = Vec::with_capacity(last + 1);
        // 一次校验几页的 HMAC（`with_checked_pages`）
        for group in pages.chunks(CHECKED_TOGETHER) {
            let scan = file.with_checked_pages(group, |_, raw| {
                // 从未写入的页不是叶子页
                let Some(raw) = raw else {
                    return ControlFlow::Break(Ok(Scan::Unusual));
                };
                page.start(raw);
                let scan = match page.bytes(0, 1) {
                    Ok(kind) if kind[0] != LEAF_TABLE => Ok(Scan::Unusual),
                    Ok(_) => leaf_rows(&mut page, &wanted, &mut serials, &mut values, &mut |row| {
                        each(&mut acc, row);
                    }),
                    Err(e) => Err(e),
                };
                match scan {
                    Ok(Scan::Done) => ControlFlow::Continue(()),
                    other => ControlFlow::Break(other),
                }
            })?;
            if let ControlFlow::Break(scan) = scan {
                scan?;
                return Ok(None);
            }
        }
        Ok(Some(acc))
    };
    let parts: Vec<Result<Option<A>>> = if parts == 1 {
        vec![read(&leaves)]
    } else {
        std::thread::scope(|s| {
            let running: Vec<_> = leaves
                .chunks(per_part)
                .map(|pages| s.spawn(move || read(pages)))
                .collect();
            running
                .into_iter()
                .map(|h| {
                    h.join()
                        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
                })
                .collect()
        })
    };
    let mut out = Vec::with_capacity(parts.len());
    for part in parts {
        match part? {
            Some(acc) => out.push(acc),
            None => return Ok(None),
        }
    }
    Ok(Some(out))
}

/// 从内部页（完整解密并校验）按顺序得到以 `root` 为根的表 B 树的叶子页；树中有 rowid 表不会有的页时为 `None`。
/// B 树的所有叶子页深度相同，所以内部页的第一个子页是叶子页时，它的所有子页都是叶子页。
fn leaf_pages(file: &CipherFile, root: u32) -> Result<Option<Vec<u32>>> {
    let mut plain = vec![0u8; PAGE_SIZE];
    let mut level = vec![root];
    // B 树是一棵树：页数超过文件的总页数说明有环
    let mut budget = file.page_count() as usize;
    loop {
        if level.iter().any(|&p| p <= 1) || level.len() > budget {
            return Ok(None);
        }
        budget -= level.len();
        let Some(first) = file.with_checked_page(level[0], |raw| raw.to_vec())? else {
            return Ok(None);
        };
        let mut head = Lazy::new(file.page_cipher());
        head.start(&first);
        match head.bytes(0, 1)?[0] {
            LEAF_TABLE => return Ok(Some(level)),
            INTERIOR_TABLE => {}
            _ => return Ok(None),
        }
        let mut next = Vec::new();
        for &pgno in &level {
            file.page(pgno, &mut plain)?;
            if plain[0] != INTERIOR_TABLE {
                return Ok(None);
            }
            let cells = usize::from(u16::from_be_bytes([plain[3], plain[4]]));
            let Some(pointers) = plain.get(12..12 + 2 * cells) else {
                return Ok(None);
            };
            for p in pointers.as_chunks::<2>().0 {
                let at = usize::from(u16::from_be_bytes(*p));
                let Some(child) = plain.get(at..at + 4) else {
                    return Ok(None);
                };
                next.push(u32::from_be_bytes([child[0], child[1], child[2], child[3]]));
            }
            next.push(u32::from_be_bytes([
                plain[8], plain[9], plain[10], plain[11],
            ]));
        }
        level = next;
    }
}

/// 扫描从每一行读取的内容。
struct Wanted<'a> {
    columns: &'a [usize],
    /// 文本列，以及解密的文本的最大长度。
    text: Option<(usize, usize)>,
    /// `columns` 和文本列中最靠后的一列。
    last: usize,
}

/// 读取一个叶子页中的各行。
fn leaf_rows(
    page: &mut Lazy<'_>,
    wanted: &Wanted<'_>,
    serials: &mut Vec<u64>,
    values: &mut [Option<i64>],
    each: &mut impl FnMut(Row<'_>),
) -> Result<Scan> {
    let last = wanted.last;
    let header = page.bytes(0, 8)?;
    let cells = usize::from(u16::from_be_bytes([header[3], header[4]]));
    let pointers: Vec<usize> = page
        .bytes(8, 8 + 2 * cells)?
        .as_chunks::<2>()
        .0
        .iter()
        .map(|p| usize::from(u16::from_be_bytes(*p)))
        .collect();
    for at in pointers {
        let (payload, n) = page.varint(at)?;
        let (rowid, m) = page.varint(at + n)?;
        // rowid 以 i64 的补码位形式保存
        let rowid = i64::from_ne_bytes(rowid.to_ne_bytes());
        let record = at + n + m;
        let local = local_payload(payload);
        let (header_len, k) = page.varint(record)?;
        let Ok(header_len) = usize::try_from(header_len) else {
            return Ok(Scan::Unusual);
        };
        if header_len > local || header_len < k {
            return Ok(Scan::Unusual);
        }
        // 直到要读的最后一个单元为止各单元的序列类型
        serials.clear();
        let mut pos = record + k;
        while serials.len() <= last && pos < record + header_len {
            let (serial, n) = page.varint(pos)?;
            serials.push(serial);
            pos += n;
        }
        if serials.len() <= last {
            // 加上这一列之前写入的行取它的默认值，而记录中没有这个值
            return Ok(Scan::Unusual);
        }
        let mut offsets = Vec::with_capacity(serials.len());
        let mut offset = record + header_len;
        for &serial in serials.iter() {
            offsets.push(offset);
            let Some(size) = serial_size(serial) else {
                return Ok(Scan::Unusual);
            };
            offset += size;
        }
        for (slot, &c) in values.iter_mut().zip(wanted.columns) {
            let (serial, at) = (serials[c], offsets[c]);
            *slot = match serial {
                0 => None,
                8 => Some(0),
                9 => Some(1),
                1..=6 => {
                    let size = serial_size(serial).unwrap_or(0);
                    if at + size - record > local {
                        return Ok(Scan::Unusual);
                    }
                    let bytes = page.bytes(at, at + size)?;
                    // `size` 字节的大端补码，做符号扩展
                    let mut v = i64::from(bytes[0].cast_signed());
                    for &b in &bytes[1..] {
                        v = (v << 8) | i64::from(b);
                    }
                    Some(v)
                }
                _ => return Ok(Scan::Unusual),
            };
        }
        let text = match wanted.text {
            None => Text::Null,
            Some((c, longest)) => match serials[c] {
                0 => Text::Null,
                serial if serial >= 13 && serial % 2 == 1 => {
                    let (size, at) = (serial_size(serial).unwrap_or(usize::MAX), offsets[c]);
                    if size > longest || at + size - record > local {
                        Text::Other
                    } else {
                        match std::str::from_utf8(page.bytes(at, at + size)?) {
                            Ok(text) => Text::Short(text),
                            Err(_) => Text::Other,
                        }
                    }
                }
                _ => Text::Other,
            },
        };
        each(Row {
            rowid,
            ints: values,
            text,
        });
    }
    Ok(Scan::Done)
}

/// 按 SQLite 的算法，表的叶子单元的负载中存放在页内的字节数（其余存放在溢出页）。
fn local_payload(payload: u64) -> usize {
    const MAX: u64 = USABLE as u64 - 35;
    const MIN: u64 = (USABLE as u64 - 12) * 32 / 255 - 23;
    let local = if payload <= MAX {
        payload
    } else {
        let k = MIN + (payload - MIN) % (USABLE as u64 - 4);
        if k <= MAX {
            k
        } else {
            MIN
        }
    };
    // 不超过 `MAX`，小于一页
    usize::try_from(local).unwrap_or(0)
}

/// 序列类型为 `serial` 的单元在记录中占的字节数；保留的类型为 `None`。
fn serial_size(serial: u64) -> Option<usize> {
    Some(match serial {
        0 | 8 | 9 => 0,
        1 => 1,
        2 => 2,
        3 => 3,
        4 => 4,
        5 => 6,
        6 | 7 => 8,
        10 | 11 => return None,
        n => usize::try_from((n - 12) / 2).ok()?,
    })
}

/// 第一次读到某个块时才解密它的叶子页。
struct Lazy<'c> {
    cipher: &'c PageCipher,
    raw: Vec<u8>,
    plain: Vec<u8>,
    /// `plain` 中哪些 16 字节块已经解密。
    done: [u64; 4],
}

impl<'c> Lazy<'c> {
    fn new(cipher: &'c PageCipher) -> Self {
        Self {
            cipher,
            raw: vec![0; PAGE_SIZE],
            plain: vec![0; PAGE_SIZE],
            done: [0; 4],
        }
    }

    fn start(&mut self, raw: &[u8]) {
        self.raw.copy_from_slice(raw);
        self.done = [0; 4];
    }

    fn has(&self, block: usize) -> bool {
        self.done[block / 64] & (1 << (block % 64)) != 0
    }

    /// 页中解密后的 `from..to` 字节。
    fn bytes(&mut self, from: usize, to: usize) -> Result<&[u8]> {
        if from > to || to > USABLE {
            bail!("a cell runs past the page: bytes {from}..{to}");
        }
        let (mut block, end) = (from / BLOCK, to.div_ceil(BLOCK));
        while block < end {
            if self.has(block) {
                block += 1;
                continue;
            }
            let run = block;
            while block < end && !self.has(block) {
                self.done[block / 64] |= 1 << (block % 64);
                block += 1;
            }
            self.cipher
                .decrypt_blocks(&self.raw, run..block, &mut self.plain)?;
        }
        Ok(&self.plain[from..to])
    }

    /// `at` 处的 varint 和它的长度。
    fn varint(&mut self, at: usize) -> Result<(u64, usize)> {
        let bytes = self.bytes(at, (at + 9).min(USABLE))?;
        let mut v = 0u64;
        for (i, &b) in bytes.iter().enumerate() {
            if i == 8 {
                return Ok(((v << 8) | u64::from(b), 9));
            }
            v = (v << 7) | u64::from(b & 0x7f);
            if b & 0x80 == 0 {
                return Ok((v, i + 1));
            }
        }
        bail!("a varint runs past the page")
    }
}

#[cfg(test)]
#[expect(
    clippy::cast_possible_truncation,
    reason = "测试数据的字节、长度和页号都放得下"
)]
mod tests {
    use super::*;
    use std::sync::{Arc, LazyLock};

    use proptest::prelude::*;
    use rusqlite::types::Value;
    use rusqlite::{params, Connection};

    use crate::cipher_vfs::open_connection;
    use crate::fixture::TestDir;
    use crate::sqlcipher::testutil::{encrypt_db, plain_connection, plain_image, KEY, SALT};

    /// 测试数据库共用的密钥：派生较慢，只派生一次。
    static CIPHER: LazyLock<Arc<PageCipher>> =
        LazyLock::new(|| Arc::new(PageCipher::derive(&KEY, &SALT)));

    /// 把明文映像 `plain` 加密写进 `dir`，打开它的快照和一个连接。
    fn snapshot(dir: &TestDir, plain: &[u8]) -> (Arc<CipherFile>, Connection) {
        let path = dir.join("a.db");
        std::fs::write(&path, encrypt_db(plain, &CIPHER)).unwrap();
        let file = Arc::new(CipherFile::open(&path, &KEY, Some(CIPHER.clone())).unwrap());
        let conn = open_connection(file.clone()).unwrap();
        (file, conn)
    }

    /// 只有带 rowid、含有要读的每一列的表才由扫描读取：给出它的根页和各列在记录中的位置。表不存在、缺少某一列，
    /// 或者是 WITHOUT ROWID 的表时为 `None`，调用方改用 SQL。一列也不读的扫描是调用方的错误。
    #[test]
    fn only_rowid_tables_with_every_column_are_scanned() {
        let conn = plain_connection();
        conn.execute_batch(
            "create table a(x, y, z);
             create table b(k integer primary key, y) without rowid;
             insert into a values (1, 2, 3);",
        )
        .unwrap();
        let root: u32 = conn
            .query_row(
                "select rootpage from sqlite_master where name = 'a'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            target(&conn, "a", &["z", "x"]).unwrap(),
            Some((root, vec![2, 0]))
        );
        assert_eq!(target(&conn, "a", &["x", "w"]).unwrap(), None);
        assert_eq!(target(&conn, "missing", &["x"]).unwrap(), None);
        assert_eq!(target(&conn, "b", &["y"]).unwrap(), None);

        let dir = TestDir::new("weflow-scan-target");
        let (file, _conn) = snapshot(&dir, &plain_image(&conn));
        let err = rows(&file, root, &[], None, || 0u8, |_, _| {}).unwrap_err();
        assert!(err.to_string().contains("no column"), "{err}");
    }

    /// 文本列中的一个值。
    #[derive(Clone, Debug)]
    enum Cell {
        Null,
        Int(i64),
        /// 按 TEXT 存储的字节，不一定是合法的 UTF-8。
        Text(Vec<u8>),
        Blob(Vec<u8>),
    }

    /// 扫描交出的文本单元（[`Text`]），换成自己持有的值。
    #[derive(Clone, Debug, PartialEq, Eq)]
    enum Seen {
        Null,
        Short(String),
        Other,
    }

    /// 扫描解密的文本的最大字节数。
    const LONGEST: usize = 400;

    /// 整数单元：空值、0 和 1（在记录中都不占字节）、各种字节数的补码的边界，以及任意的值。
    fn int_cell() -> impl Strategy<Value = Option<i64>> {
        let edges = vec![
            127,
            128,
            -128,
            -129,
            32_767,
            32_768,
            -32_769,
            8_388_607,
            8_388_608,
            -8_388_609,
            2_147_483_647,
            2_147_483_648,
            -2_147_483_649,
            140_737_488_355_327,
            140_737_488_355_328,
            -140_737_488_355_329,
            i64::MAX,
            i64::MIN,
        ];
        prop_oneof![
            Just(None),
            Just(Some(0)),
            Just(Some(1)),
            (-300i64..300).prop_map(Some),
            prop::sample::select(edges).prop_map(Some),
            any::<i64>().prop_map(Some),
        ]
    }

    /// 文本列的单元：空值、整数、长短不一的文字（含中文）、不是 UTF-8 的字节和 blob。
    fn text_cell() -> impl Strategy<Value = Cell> {
        prop_oneof![
            Just(Cell::Null),
            any::<i64>().prop_map(Cell::Int),
            "[a-z0-9 中文消息]{0,150}".prop_map(|s| Cell::Text(s.into_bytes())),
            prop::collection::vec(any::<u8>(), 0..450).prop_map(Cell::Text),
            prop::collection::vec(any::<u8>(), 0..40).prop_map(Cell::Blob),
        ]
    }

    /// 表 `t` 的各行，按 rowid（任意的 i64，各不相同）排列：三个整数列、一列文本，
    /// 以及有时很大、要用溢出页的 blob 的字节数。
    type Rows = std::collections::BTreeMap<i64, ([Option<i64>; 3], Cell, Option<usize>)>;

    fn table_rows() -> impl Strategy<Value = Rows> {
        prop::collection::btree_map(
            any::<i64>(),
            (
                prop::array::uniform3(int_cell()),
                text_cell(),
                prop::option::weighted(0.15, 0usize..12_000),
            ),
            0..150,
        )
    }

    /// 写入 `rows` 的明文映像：表 `t(a, b, c, txt, big)` 的列都没有类型亲和性（affinity），存入的值保持原样。
    fn plain_of(rows: &Rows) -> Vec<u8> {
        let conn = plain_connection();
        conn.execute_batch("create table t(a, b, c, txt, big)")
            .unwrap();
        let mut insert = conn
            .prepare(
                "insert into t(rowid, a, b, c, txt, big) values (?1, ?2, ?3, ?4,
                     case when ?6 then cast(?5 as text) else ?5 end,
                     case when ?7 is null then null else zeroblob(?7) end)",
            )
            .unwrap();
        for (rowid, (ints, txt, big)) in rows {
            let (value, as_text) = match txt {
                Cell::Null => (Value::Null, false),
                Cell::Int(i) => (Value::Integer(*i), false),
                Cell::Text(bytes) => (Value::Blob(bytes.clone()), true),
                Cell::Blob(bytes) => (Value::Blob(bytes.clone()), false),
            };
            insert
                .execute(params![
                    rowid,
                    ints[0],
                    ints[1],
                    ints[2],
                    value,
                    as_text,
                    big.map(|n| i64::try_from(n).unwrap())
                ])
                .unwrap();
        }
        drop(insert);
        plain_image(&conn)
    }

    /// 读出的一行：rowid、`a, b, c` 三个整数和文本。
    type ReadRow = (i64, [Option<i64>; 3], Seen);

    /// 写入 `rows` 之后应当读出的各行：rowid、三个整数，以及不超过 [`LONGEST`] 字节、合法 UTF-8 的文本。
    fn written(rows: &Rows) -> Vec<ReadRow> {
        rows.iter()
            .map(|(&rowid, (ints, txt, _))| {
                let seen = match txt {
                    Cell::Null => Seen::Null,
                    Cell::Text(bytes) if bytes.len() <= LONGEST => std::str::from_utf8(bytes)
                        .map_or(Seen::Other, |text| Seen::Short(text.to_string())),
                    _ => Seen::Other,
                };
                (rowid, *ints, seen)
            })
            .collect()
    }

    /// 扫描读出的各行，按 rowid 排列；要读的整数列故意按 `c, a, b` 的顺序给出，读出后换回 `a, b, c`。
    fn scanned(file: &CipherFile, conn: &Connection) -> Option<Vec<ReadRow>> {
        let (root, places) = target(conn, "t", &["c", "a", "b", "txt"])
            .unwrap()
            .expect("a rowid table with these columns");
        let parts = rows(
            file,
            root,
            &places[..3],
            Some((places[3], LONGEST)),
            Vec::new,
            |acc, row| {
                let seen = match row.text {
                    Text::Null => Seen::Null,
                    Text::Short(text) => Seen::Short(text.to_string()),
                    Text::Other => Seen::Other,
                };
                acc.push((row.rowid, [row.ints[1], row.ints[2], row.ints[0]], seen));
            },
        )
        .unwrap()?;
        let mut all: Vec<_> = parts.into_iter().flatten().collect();
        all.sort_by_key(|row| row.0);
        Some(all)
    }

    /// SQLite 记录用的 varint（这里的值都小于 2^56）。
    fn varint(mut v: u64) -> Vec<u8> {
        let mut out = vec![(v & 0x7f) as u8];
        v >>= 7;
        while v > 0 {
            out.push((v & 0x7f) as u8 | 0x80);
            v >>= 7;
        }
        out.reverse();
        out
    }

    proptest! {
        #![proptest_config(crate::property_cases(32))]

        /// 任何行都读出写入的 rowid、整数和文本：rowid 和整数覆盖各种字节数的补码（rowid 为负数或很大时是 9 字节的
        /// varint），文本有中文、不是 UTF-8 的字节、空值和其他类型的值，有的行还带着要用溢出页的 blob；
        /// 行多时表有内部页。
        #[test]
        fn any_rows_are_read_as_they_were_written(table in table_rows()) {
            let dir = TestDir::new("weflow-scan-any");
            let (file, conn) = snapshot(&dir, &plain_of(&table));
            prop_assert_eq!(scanned(&file, &conn), Some(written(&table)));
        }

        /// 任何长度的记录，[`local_payload`] 算出的页内字节数都与 SQLite 写下的相同：页内是记录的开头，
        /// 单元正好占到页的可用空间的末尾；放不下的部分依次在溢出页里，每个溢出页先是下一个溢出页的页号。
        #[test]
        fn any_record_is_split_where_sqlite_splits_it(
            n in prop_oneof![0usize..3 * USABLE, 3960usize..4000, 7960usize..8020],
        ) {
            let conn = plain_connection();
            conn.execute_batch("create table t(v blob)").unwrap();
            let blob: Vec<u8> = (0..n).map(|i| (i * 7 + 3) as u8).collect();
            conn.execute("insert into t(rowid, v) values (1, ?1)", [&blob]).unwrap();
            let image = plain_image(&conn);
            let page = |pgno: u32| &image[(pgno as usize - 1) * PAGE_SIZE..pgno as usize * PAGE_SIZE];
            // 记录：头（头的长度和这一列的序列类型），然后是 blob
            let serial = varint(12 + 2 * n as u64);
            let mut record = vec![(1 + serial.len()) as u8];
            record.extend(&serial);
            record.extend(&blob);
            let leaf = page(2);
            prop_assert_eq!(leaf[0], LEAF_TABLE);
            let cell = usize::from(u16::from_be_bytes([leaf[8], leaf[9]]));
            // 单元：负载的字节数、rowid，然后是负载中存放在页内的部分
            let mut head = varint(record.len() as u64);
            head.push(1);
            prop_assert_eq!(&leaf[cell..cell + head.len()], &head[..]);
            let body = cell + head.len();
            let local = local_payload(record.len() as u64);
            prop_assert_eq!(&leaf[body..body + local], &record[..local]);
            if local == record.len() {
                prop_assert_eq!(body + local, USABLE);
            } else {
                prop_assert_eq!(body + local + 4, USABLE);
                let mut next = u32::from_be_bytes(leaf[body + local..USABLE].try_into().unwrap());
                let mut done = local;
                while next != 0 {
                    let overflow = page(next);
                    let take = (record.len() - done).min(USABLE - 4);
                    prop_assert_eq!(&overflow[4..4 + take], &record[done..done + take]);
                    done += take;
                    next = u32::from_be_bytes(overflow[..4].try_into().unwrap());
                }
                prop_assert_eq!(done, record.len());
            }
        }
    }

    /// 叶子页多到要分给几个线程读的表（真实的大会话就是这样）：各线程交出的行合起来正是 SQL 读出的行，
    /// 不重复也不遗漏。
    #[test]
    fn a_table_read_by_several_threads_gives_every_row_once() {
        let plain = plain_connection();
        plain
            .execute_batch(
                "create table t(id integer primary key, kind integer, time integer, v text);
                 with recursive n(i) as (select 1 union all select i + 1 from n where i < 14000)
                 insert into t select i, i % 7, 1700000000 + i * 37, printf('%.330c', 'v') from n;",
            )
            .unwrap();
        let dir = TestDir::new("weflow-scan-threads");
        let (file, conn) = snapshot(&dir, &plain_image(&plain));
        let (root, places) = target(&conn, "t", &["time", "kind"]).unwrap().unwrap();
        let leaves = leaf_pages(&file, root).unwrap().unwrap().len();
        assert!(leaves >= 2 * PAGES_PER_PART, "{leaves} leaf pages");
        let parts = rows(&file, root, &places, None, Vec::new, |acc, row| {
            acc.push((row.rowid, row.ints[0], row.ints[1]));
        })
        .unwrap()
        .unwrap();
        if std::thread::available_parallelism().map_or(1, usize::from) > 1 {
            assert!(parts.len() > 1, "read by {} threads", parts.len());
        }
        let mut got: Vec<_> = parts.into_iter().flatten().collect();
        got.sort_unstable();
        let mut stmt = conn
            .prepare("select id, time, kind from t order by id")
            .unwrap();
        let want: Vec<(i64, Option<i64>, Option<i64>)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(got, want);
    }

    /// B 树损坏（写坏了的页，HMAC 仍然有效）时扫描就此结束，不会无限循环，也不会读到页外：子页指回根页、
    /// 指向第 1 页或文件之外时以「不寻常」结束（调用方改用 SQL），单元指针越出页面时报错。
    #[test]
    fn a_damaged_tree_ends_the_scan() {
        let conn = plain_connection();
        conn.execute_batch(
            "create table t(id integer primary key, time integer, v text);
             with recursive n(i) as (select 1 union all select i + 1 from n where i < 3000)
             insert into t select i, 1700000000 + i, printf('%.200c', 'd') from n;",
        )
        .unwrap();
        let plain = plain_image(&conn);
        let pages = (plain.len() / PAGE_SIZE) as u32;
        let at = |pgno: u32| (pgno as usize - 1) * PAGE_SIZE;
        // 表 `t` 的根页是第 2 页，有两层
        let root = at(2);
        assert_eq!(plain[root], INTERIOR_TABLE);
        let scan = |plain: &[u8]| -> Result<Option<usize>> {
            let dir = TestDir::new("weflow-scan-damaged");
            let (file, _conn) = snapshot(&dir, plain);
            let parts = rows(&file, 2, &[1], None, || 0usize, |n, _| *n += 1)?;
            Ok(parts.map(|parts| parts.iter().sum()))
        };
        assert_eq!(scan(&plain).unwrap(), Some(3000));

        // 根页最右边的子页（页头的第 8 到 11 字节）改指向根页自己、第 1 页和文件之外
        for (tag, child) in [("root", 2u32), ("page 1", 1), ("past the end", pages + 5)] {
            let mut damaged = plain.clone();
            damaged[root + 8..root + 12].copy_from_slice(&child.to_be_bytes());
            assert_eq!(scan(&damaged).unwrap(), None, "{tag}");
        }
        // 每个子页都指回根页：每一层要读的页成倍增加，超过文件的页数时停下
        let mut cyclic = plain.clone();
        let cells = usize::from(u16::from_be_bytes([plain[root + 3], plain[root + 4]]));
        cyclic[root + 8..root + 12].copy_from_slice(&2u32.to_be_bytes());
        for i in 0..cells {
            let p = root + 12 + 2 * i;
            let cell = root + usize::from(u16::from_be_bytes([plain[p], plain[p + 1]]));
            cyclic[cell..cell + 4].copy_from_slice(&2u32.to_be_bytes());
        }
        assert_eq!(scan(&cyclic).unwrap(), None, "a cycle");
        // 第一个叶子页的第一个单元指针指到页的可用空间之后
        let first = root + usize::from(u16::from_be_bytes([plain[root + 12], plain[root + 13]]));
        let leaf = at(u32::from_be_bytes(
            plain[first..first + 4].try_into().unwrap(),
        ));
        assert_eq!(plain[leaf], LEAF_TABLE);
        let mut damaged = plain;
        damaged[leaf + 8..leaf + 10].copy_from_slice(&4090u16.to_be_bytes());
        let err = scan(&damaged).unwrap_err();
        assert!(err.to_string().contains("runs past the page"), "{err}");
    }
}
