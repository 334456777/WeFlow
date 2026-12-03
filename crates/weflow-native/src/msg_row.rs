//! 会话的 `Msg_<md5>` 表中的行（#257、#490），读成 [`MsgRow`]。
//!
//! [`msg`](crate::msg) 的分页、游标和合并代码读到的行：各列已按类型取出，内容只解压、解码一次，发送者已换成用户名，
//! 所在的数据库用分片号表示（#491、#492）。

use std::sync::atomic::{AtomicU64, Ordering};

use rusqlite::types::ValueRef;
use rusqlite::Row;

use crate::anomaly::Anomaly;
use crate::msg::{MsgPos, MsgTable};

/// 查询读取消息行的哪些列；其余的列读出来为空。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Columns {
    /// 全部的列。
    All,
    /// 除 `source` 以外的列，导出用不到 `source`。
    NoSource,
    /// 不含 `source` 和 `packed_info_data`，批量扫描不读这两列。
    Lite,
}

/// 整数列（`local_id`、`create_time`、`sort_seq` 等）里存了其他类型的单元格的个数，这些单元格读作缺失。
/// 微信不会写出这样的单元格；计数大于零说明数据库与读取的代码预期的不一样。
static ODD_CELLS: AtomicU64 = AtomicU64::new(0);

/// 程序启动以来，整数列中存了其他类型的单元格的个数（见 [`MsgRow`]）。
pub fn odd_cell_count() -> u64 {
    ODD_CELLS.load(Ordering::Relaxed)
}

/// 读一行时除了各列之外还要用到的信息。
pub(crate) struct RowContext<'a> {
    pub(crate) table: &'a MsgTable,
    /// 判断一个发送者是不是账号所有者。
    pub(crate) is_me: &'a dyn Fn(&str) -> bool,
    /// 收到行中与预期不同的单元格（见 [`Anomaly`]）。
    pub(crate) observe: &'a dyn Fn(Anomaly),
}

/// 聊天窗口中的排序键 `(sort_seq, create_time, local_id)`。
pub(crate) type SortKey = (i64, i64, i64);

/// 消息的排序键：没有 `sort_seq`（0）的消息按发送时间排（[`time_seq`]）。
pub(crate) fn sort_key(sort_seq: i64, create_time: i64, local_id: i64) -> SortKey {
    let seq = if sort_seq == 0 {
        time_seq(create_time)
    } else {
        sort_seq
    };
    (seq, create_time, local_id)
}

/// 没有 `sort_seq` 的消息排序键的第一部分：毫秒的发送时间。损坏的时间换算会溢出，饱和到它所在的一端。
pub(crate) fn time_seq(create_time: i64) -> i64 {
    create_time.saturating_mul(1000)
}

/// SQL 中消息表 `m` 的行没有 `sort_seq` 的条件：它们在 `sort_seq` 索引里不在自己的位置，另外读取。
pub(crate) const UNSEQUENCED_SQL: &str = "(m.sort_seq is null or m.sort_seq = 0)";

/// [`TIME_SQL`] 的文字：`concat!` 只接受字面量。
macro_rules! time_sql {
    () => {
        "iif(typeof(m.create_time) = 'integer', m.create_time, 0)"
    };
}

/// SQL 中消息表 `m` 的排序键里的 `create_time`：缺失或不是整数时为 0，与 [`MsgRow::key`] 相同（#1633）。
pub(crate) const TIME_SQL: &str = time_sql!();

/// SQL 中消息表 `m` 的 [`time_seq`]。SQLite 的整数乘法溢出时得到 REAL，所以同样收到 `i64` 的两端之间。
pub(crate) const TIME_SEQ_SQL: &str = concat!(
    "max(min(",
    time_sql!(),
    " * 1000, 9223372036854775807), -9223372036854775808)"
);

/// 列 `column` 中是整数的 SQL 条件：其他类型读取时是缺失（[`int_cell`]），而在 SQLite 里文字和 BLOB
/// 比任何数都大，实数与整数比大小，只比大小会留下它们（#1645）。写在比大小的条件之后，比大小不用调用函数。
pub(crate) fn int_sql(column: &str) -> String {
    format!("typeof({column}) = 'integer'")
}

/// 列 `column` 中有发送时间的 SQL 条件：它是正的整数。
pub(crate) fn sent_sql(column: &str) -> String {
    format!("{column} > 0 and {}", int_sql(column))
}

/// 列 `column` 中的发送时间在 `begin` 到 `end` 之间（秒，含两端；不是正数的一端不限）的 SQL 条件，以 ` and` 开头；
/// 两端都不限时为空。给了任何一端，都不保留时间缺失、为负或不是整数的消息：不知道它们在不在范围内
/// （#1534、#1633、#1645）。
pub(crate) fn range_sql(column: &str, begin: i64, end: i64) -> String {
    let from = begin.max(0);
    let to = match (from, end) {
        (0, ..=0) => return String::new(),
        (_, ..=0) => String::new(),
        _ => format!(" and {column} <= {end}"),
    };
    format!(" and {column} >= {from}{to} and {}", int_sql(column))
}

/// 最新在前时的先后：按排序键降序，相同的键按第二项（分片号、列出的序号等）升序。
pub(crate) fn newest_first<S: Ord>(a: &(SortKey, S), b: &(SortKey, S)) -> std::cmp::Ordering {
    b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1))
}

/// 一条消息行（见模块的说明）。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MsgRow {
    /// 本地 ID：行在所在表中的 ID，只在所在的分片内唯一，不同分片之间可能相同。
    pub local_id: i64,
    /// 服务器 ID：微信服务器给消息的 ID；行里没有时为 `None`。
    pub server_id: Option<i64>,
    /// 消息类型，app 消息的子类型在高 32 位（`(sub << 32) | 49`）。
    pub local_type: i64,
    /// 消息在聊天窗口中的排序位置；微信在有些行里不填（null 或 0）。
    pub sort_seq: Option<i64>,
    /// 发送时间，Unix 时间戳（秒）。
    pub create_time: Option<i64>,
    /// 微信的 `status` 列。
    pub status: Option<i64>,
    /// 发送者的用户名；`Name2Id` 里没有对应的行时为 `None`。
    pub sender: Option<String>,
    /// 是否由账号所有者发送。
    pub is_send: bool,
    /// `compress_content` 不为空时取它，否则取 `message_content`；是 zstd 数据时先解压，再解码成文字。
    pub content: String,
    /// `msgsource` 的 XML；按 [`Columns::NoSource`] 或 [`Columns::Lite`] 读的行不含它。
    pub source: Option<String>,
    /// 原样保存的 `packed_info_data`；按 [`Columns::Lite`] 读的行不含它。
    pub packed_info: Option<Vec<u8>>,
    /// 行所在消息库的分片号（见 [`shard_name`](crate::msg::shard_name)）。
    pub shard: u32,
    /// 行中有单元格没有读出来：内容以 zstd 帧开头却解压失败，或者整数列中存了其他类型的值
    /// （[`Anomaly::CompressedContent`]、[`Anomaly::OddCell`]）。
    pub unreadable: bool,
}

// 每读一条消息就有一个：固定它的大小，只在有意时改变（#505）
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<MsgRow>() == 184);

const MSG_COLUMNS: &str =
    "m.local_id, m.server_id, m.local_type, m.sort_seq, m.create_time, m.status, \
     m.compress_content, m.message_content, m.source, m.packed_info_data, n.user_name";
const MSG_COLUMNS_NO_SOURCE: &str =
    "m.local_id, m.server_id, m.local_type, m.sort_seq, m.create_time, m.status, \
     m.compress_content, m.message_content, null, m.packed_info_data, n.user_name";
const MSG_COLUMNS_LITE: &str =
    "m.local_id, m.server_id, m.local_type, m.sort_seq, m.create_time, m.status, \
     m.compress_content, m.message_content, null, null, n.user_name";

fn int_cell(v: ValueRef<'_>, ctx: &RowContext<'_>) -> Option<i64> {
    match v {
        ValueRef::Integer(i) => Some(i),
        ValueRef::Null => None,
        ValueRef::Real(_) | ValueRef::Text(_) | ValueRef::Blob(_) => {
            ODD_CELLS.fetch_add(1, Ordering::Relaxed);
            (ctx.observe)(Anomaly::OddCell);
            None
        }
    }
}

/// zstd 帧开头的字节（小端的 `0xFD2FB528`）。
const ZSTD_MAGIC: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];

/// zstd 帧声明的大小不超过这个值时，[`inflate`] 才按声明的大小预先分配空间。
const INFLATE_RESERVE_MAX: u64 = 16 << 20;

thread_local! {
    /// 留给下一条消息复用的解压上下文，不像 `zstd::stream::decode_all` 那样每条消息新建、释放一个上下文和读缓冲区。
    static DCTX: std::cell::RefCell<Option<zstd::zstd_safe::DCtx<'static>>> =
        const { std::cell::RefCell::new(None) };
}

/// 解压 `bytes`（以 [`ZSTD_MAGIC`] 开头）；不是有效的 zstd 数据时为 `None`。
pub(crate) fn inflate(bytes: &[u8]) -> Option<Vec<u8>> {
    // 输入不恰好在某一帧的结尾结束时交给 `decode_all`，由它处理错误和截断
    DCTX.with(|slot| {
        inflate_with(
            slot.borrow_mut()
                .get_or_insert_with(zstd::zstd_safe::DCtx::create),
            bytes,
        )
    })
    .or_else(|| zstd::stream::decode_all(bytes).ok())
}

/// 用 `dctx` 解压 `bytes` 的每一帧；输入不恰好在某一帧的结尾结束时为 `None`。
fn inflate_with(dctx: &mut zstd::zstd_safe::DCtx<'static>, bytes: &[u8]) -> Option<Vec<u8>> {
    use zstd::zstd_safe::{InBuffer, OutBuffer, ResetDirective};
    dctx.reset(ResetDirective::SessionOnly).ok()?;
    let reserve = zstd::zstd_safe::get_frame_content_size(bytes)
        .ok()
        .flatten()
        .filter(|&n| n <= INFLATE_RESERVE_MAX)
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(bytes.len().saturating_mul(4));
    let mut out = Vec::with_capacity(reserve.max(64));
    let mut input = InBuffer::around(bytes);
    loop {
        if out.len() == out.capacity() {
            out.reserve(out.capacity());
        }
        let (read, written) = (input.pos(), out.len());
        let hint = {
            let mut output = OutBuffer::around_pos(&mut out, written);
            dctx.decompress_stream(&mut output, &mut input).ok()?
        };
        if input.pos() == bytes.len() && hint == 0 {
            return Some(out);
        }
        if input.pos() == read && out.len() == written && out.len() < out.capacity() {
            return None; // 输出还有空间却没有进展：输入在帧的中间结束
        }
    }
}

/// 把字节读成文字：是 zstd 帧时先解压，再按 UTF-8 解码。不是有效的 UTF-8 时，
/// 无效的序列少于字符数的五分之一就删掉这些序列，否则每个字节读作一个字符（Latin-1）。
/// 是 zstd 帧却解压不出来时调用 `not_inflated`，按原样的字节读。
pub(crate) fn bytes_to_text(bytes: &[u8], not_inflated: impl FnOnce()) -> String {
    let inflated = if bytes.starts_with(&ZSTD_MAGIC) {
        let inflated = inflate(bytes);
        if inflated.is_none() {
            not_inflated();
        }
        inflated
    } else {
        None
    };
    let inflated = match inflated.map(String::from_utf8) {
        // 解压出的缓冲区直接作为文字，不再复制
        Some(Ok(text)) => return text,
        Some(Err(e)) => Some(e.into_bytes()),
        None => None,
    };
    let bytes = inflated.as_deref().unwrap_or(bytes);
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_owned();
    }
    let lossy = String::from_utf8_lossy(bytes);
    let replaced = lossy.chars().filter(|c| *c == '\u{FFFD}').count();
    #[expect(clippy::cast_precision_loss, reason = "一条消息的字符数，远小于 2^53")]
    let mostly_text = (replaced as f64) < lossy.chars().count() as f64 * 0.2;
    if mostly_text {
        lossy.replace('\u{FFFD}', "")
    } else {
        bytes.iter().map(|b| char::from(*b)).collect()
    }
}

fn text_cell(v: ValueRef<'_>, ctx: &RowContext<'_>) -> Option<String> {
    match v {
        ValueRef::Null => None,
        ValueRef::Text(t) | ValueRef::Blob(t) => Some(bytes_to_text(t, || {
            (ctx.observe)(Anomaly::CompressedContent);
        })),
        ValueRef::Integer(i) => Some(i.to_string()),
        ValueRef::Real(f) => Some(f.to_string()),
    }
}

impl MsgRow {
    /// 行在会话顺序中的位置，用作翻页的起点。
    pub fn pos(&self) -> MsgPos {
        let (sort_seq, create_time, local_id) = self.key();
        MsgPos {
            sort_seq,
            create_time,
            local_id,
            shard: self.shard,
        }
    }

    /// 读取 `which` 指定的列时的 select 列表：消息表为 `m`，按发送者连接的 `Name2Id` 为 `n`，不读的列写成 `null`。
    pub(crate) fn columns(which: Columns) -> &'static str {
        match which {
            Columns::All => MSG_COLUMNS,
            Columns::NoSource => MSG_COLUMNS_NO_SOURCE,
            Columns::Lite => MSG_COLUMNS_LITE,
        }
    }

    /// 读出 `row` 这一行，它的列是 [`columns`](Self::columns) 给出的列表。
    pub(crate) fn read(row: &Row<'_>, ctx: &RowContext<'_>) -> rusqlite::Result<Self> {
        let unreadable = std::cell::Cell::new(false);
        let observe = |anomaly| {
            unreadable.set(true);
            (ctx.observe)(anomaly);
        };
        let ctx = &RowContext {
            observe: &observe,
            ..*ctx
        };
        let sender = text_cell(row.get_ref(10)?, ctx);
        let content = match text_cell(row.get_ref(6)?, ctx) {
            Some(c) if !c.is_empty() => c,
            _ => text_cell(row.get_ref(7)?, ctx).unwrap_or_default(),
        };
        let packed_info = match row.get_ref(9)? {
            ValueRef::Blob(b) | ValueRef::Text(b) => Some(b.to_vec()),
            _ => None,
        };
        let mut read = Self {
            local_id: int_cell(row.get_ref(0)?, ctx).unwrap_or(0),
            server_id: int_cell(row.get_ref(1)?, ctx),
            local_type: int_cell(row.get_ref(2)?, ctx).unwrap_or(0),
            sort_seq: int_cell(row.get_ref(3)?, ctx),
            create_time: int_cell(row.get_ref(4)?, ctx),
            status: int_cell(row.get_ref(5)?, ctx),
            is_send: (ctx.is_me)(sender.as_deref().unwrap_or("")),
            sender,
            content,
            source: text_cell(row.get_ref(8)?, ctx),
            packed_info,
            shard: ctx.table.shard,
            unreadable: false,
        };
        // 读完全部的列才知道
        read.unreadable = unreadable.get();
        Ok(read)
    }

    /// 行的排序键（见 [`sort_key`]），缺失的整数算作 0。
    pub(crate) fn key(&self) -> SortKey {
        sort_key(
            self.sort_seq.unwrap_or(0),
            self.create_time.unwrap_or(0),
            self.local_id,
        )
    }

    /// 两行在聊天窗口中从旧到新的先后：先比较位置的排序键（见 [`MsgPos`]），排序键相同的按分片号升序，
    /// 与按 [`Order::OldestFirst`](crate::msg::Order::OldestFirst) 读取的游标相同。
    pub fn oldest_first(&self, other: &Self) -> std::cmp::Ordering {
        (self.key(), self.shard).cmp(&(other.key(), other.shard))
    }

    /// 两行在聊天窗口中从新到旧的先后：按排序键降序，排序键相同的按分片号升序，
    /// 与按 [`Order::NewestFirst`](crate::msg::Order::NewestFirst) 读取的游标相同。
    pub(crate) fn newest_first(&self, other: &Self) -> std::cmp::Ordering {
        newest_first(&(self.key(), self.shard), &(other.key(), other.shard))
    }

    /// 按原值取的 `(local_id, sort_seq)`，缺失时为 0：微信的搜索索引用它标识一条消息。
    pub(crate) fn index_key(&self) -> (i64, i64) {
        (self.local_id, self.sort_seq.unwrap_or(0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes_to_text(bytes: &[u8]) -> String {
        super::bytes_to_text(bytes, || ())
    }

    #[test]
    fn bytes_become_text_whether_compressed_or_not() {
        assert_eq!(bytes_to_text("你好".as_bytes()), "你好");
        let packed = zstd::stream::encode_all("<msg>x</msg>".as_bytes(), 3).unwrap();
        assert!(packed.starts_with(&ZSTD_MAGIC));
        assert_eq!(bytes_to_text(&packed), "<msg>x</msg>");
        // 文字里个别的无效字节被删掉；大部分不是 UTF-8 的字节每个读作一个字符
        assert_eq!(bytes_to_text(b"abcdefghij\xff"), "abcdefghij");
        assert_eq!(bytes_to_text(&[0xff, 0xfe, 0x41]), "\u{ff}\u{fe}A");
    }

    #[test]
    fn inflating_with_a_kept_context_gives_what_streaming_gives() {
        // 参照：每一帧都经 `decode_all` 流式解压，每条消息新建一个上下文
        let streamed = |bytes: &[u8]| -> String {
            let inflated = zstd::stream::decode_all(bytes).ok();
            let bytes = inflated.as_deref().unwrap_or(bytes);
            match std::str::from_utf8(bytes) {
                Ok(s) => s.to_owned(),
                Err(_) => bytes_to_text(bytes),
            }
        };
        let text = "<msg><appmsg>引用</appmsg></msg>".repeat(50);
        let declared = zstd::bulk::compress(text.as_bytes(), 3).unwrap();
        assert!(zstd::zstd_safe::get_frame_content_size(&declared)
            .unwrap()
            .is_some());
        let undeclared = {
            let mut e = zstd::stream::Encoder::new(Vec::new(), 3).unwrap();
            e.include_contentsize(false).unwrap();
            std::io::Write::write_all(&mut e, text.as_bytes()).unwrap();
            e.finish().unwrap()
        };
        assert_eq!(
            zstd::zstd_safe::get_frame_content_size(&undeclared).unwrap(),
            None
        );
        let two_frames = [declared.clone(), declared.clone()].concat();
        let not_utf8 = zstd::bulk::compress(b"abcdefghij\xff", 3).unwrap();
        let mostly_not_utf8 = zstd::bulk::compress(&[0xff, 0xfe, 0x41], 3).unwrap();
        let corrupt = [&declared[..declared.len() / 2], b"junk"].concat();
        let truncated = undeclared[..undeclared.len() / 2].to_vec();
        let trailing = [&declared[..], b"junk"].concat();
        for bytes in [
            &declared,
            &undeclared,
            &two_frames,
            &not_utf8,
            &mostly_not_utf8,
            &corrupt,
            &truncated,
            &trailing,
        ] {
            assert_eq!(bytes_to_text(bytes), streamed(bytes));
        }
        // 完整的帧用保留的上下文解压，其余的退回流式解压
        let mut dctx = zstd::zstd_safe::DCtx::create();
        for whole in [&declared, &undeclared, &two_frames] {
            assert!(inflate_with(&mut dctx, whole).is_some());
        }
        for broken in [&corrupt, &truncated, &trailing] {
            assert!(inflate_with(&mut dctx, broken).is_none());
        }
        assert_eq!(bytes_to_text(&two_frames), text.repeat(2));
        assert_eq!(bytes_to_text(&not_utf8), "abcdefghij");
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(256))]

        /// 任意文字不论原样存、压缩存（任意级别、写不写明大小）还是分成几帧压缩，读出的都是它；
        /// 其中个别的无效字节只是被删掉。
        #[test]
        fn any_text_reads_back_however_it_is_stored(
            text in "\\PC{0,200}",
            repeat in 1..40_usize,
            level in 1..6_i32,
            declared in proptest::bool::ANY,
            cut in proptest::num::usize::ANY,
        ) {
            // 文字自己的 U+FFFD 与无效字节分不开
            let text = text.replace('\u{FFFD}', "").repeat(repeat);
            proptest::prop_assert_eq!(&bytes_to_text(text.as_bytes()), &text);
            let pack = |part: &[u8]| {
                let mut e = zstd::stream::Encoder::new(Vec::new(), level).unwrap();
                e.include_contentsize(declared).unwrap();
                if declared {
                    e.set_pledged_src_size(Some(part.len() as u64)).unwrap();
                }
                std::io::Write::write_all(&mut e, part).unwrap();
                e.finish().unwrap()
            };
            let packed = pack(text.as_bytes());
            proptest::prop_assert_eq!(&bytes_to_text(&packed), &text);
            // 分帧的地方可以在一个字符的中间
            let cut = cut % (text.len() + 1);
            let frames = [pack(&text.as_bytes()[..cut]), pack(&text.as_bytes()[cut..])].concat();
            proptest::prop_assert_eq!(&bytes_to_text(&frames), &text);
            if text.chars().count() > 5 {
                let at = text.char_indices().map(|(i, _)| i).nth(cut % 5).unwrap();
                let damaged = [&text.as_bytes()[..at], b"\xff", &text.as_bytes()[at..]].concat();
                proptest::prop_assert_eq!(&bytes_to_text(&damaged), &text);
                proptest::prop_assert_eq!(&bytes_to_text(&pack(&damaged)), &text);
            }
        }

        /// 任意字节都读得成文字，含有的可打印 ASCII 字符一个不少、顺序不变。
        #[test]
        fn any_bytes_keep_their_ascii(bytes in proptest::collection::vec(proptest::num::u8::ANY, 0..64)) {
            proptest::prop_assume!(!bytes.starts_with(&ZSTD_MAGIC));
            let ascii = |text: &str| text.chars().filter(char::is_ascii_graphic).collect::<String>();
            let want: String = bytes.iter().filter(|b| b.is_ascii_graphic()).map(|&b| char::from(b)).collect();
            proptest::prop_assert_eq!(ascii(&bytes_to_text(&bytes)), want);
        }

        /// 任意两行的先后由 `sort_seq`（没有时用毫秒的发送时间）、发送时间和本地 ID 决定，位置写成的游标里是同一个键。
        #[test]
        fn any_row_is_placed_by_its_key(
            sort_seq in proptest::option::of(-2..3_i64),
            create_time in proptest::option::of(proptest::num::i64::ANY),
            local_id in proptest::num::i64::ANY,
            shard in proptest::num::u32::ANY,
        ) {
            let row = MsgRow { local_id, sort_seq, create_time, shard, ..MsgRow::default() };
            let time = create_time.unwrap_or(0);
            let seq = match sort_seq {
                None | Some(0) => time.saturating_mul(1000),
                Some(seq) => seq,
            };
            proptest::prop_assert_eq!(row.key(), (seq, time, local_id));
            let pos = row.pos();
            proptest::prop_assert_eq!((pos.sort_seq, pos.create_time, pos.local_id, pos.shard), (seq, time, local_id, shard));
        }
    }

    /// 范围条件和有发送时间的条件只留下整数：文字和 BLOB 在 SQLite 里比任何数都大，实数与整数比大小，
    /// 读取时都是缺失（#1645）。列有没有声明整数类型都一样。
    #[test]
    fn only_integer_send_times_are_in_a_range() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        for declared in ["", "integer"] {
            let cells = "(null), (-5), (0), (5), (7), (6.5), ('x'), ('6x'), (x'36'), (1e30), (9223372036854775807)";
            conn.execute_batch(&format!(
                "drop table if exists m; create table m(t {declared}); insert into m values {cells};"
            ))
            .unwrap();
            let kept = |condition: &str| -> Vec<i64> {
                let sql = format!("select t from m where true{condition} order by t");
                let mut stmt = conn.prepare(&sql).unwrap();
                let times = stmt.query_map([], |r| r.get::<_, i64>(0)).unwrap();
                times.collect::<rusqlite::Result<_>>().unwrap()
            };
            for (begin, end, want) in [
                (0, 6, &[0, 5][..]),
                (-9, 100, &[0, 5, 7]),
                (1, 0, &[5, 7, i64::MAX]),
                (6, -9, &[7, i64::MAX]),
                (6, 7, &[7]),
            ] {
                assert_eq!(
                    kept(&range_sql("t", begin, end)),
                    want,
                    "{begin} to {end} of {declared:?}"
                );
            }
            assert_eq!(range_sql("t", 0, 0), "");
            assert_eq!(
                kept(&format!(" and {}", sent_sql("t"))),
                [5, 7, i64::MAX],
                "{declared:?}"
            );
        }
    }

    #[test]
    fn rows_without_a_sort_seq_are_placed_by_their_send_time() {
        assert_eq!(sort_key(0, 10, 3), (10_000, 10, 3));
        assert_eq!(sort_key(10_005, 10, 3), (10_005, 10, 3));
    }

    /// 没有 `sort_seq`（null 或 0）的行与有 `sort_seq` 的行按同一个键比较：
    /// 夹在 `sort_seq` 与时间不一致的两行之间也不会成环（#1558）。
    #[test]
    fn a_row_without_a_sort_seq_is_compared_by_its_send_time() {
        let row = |local_id, sort_seq, create_time| MsgRow {
            local_id,
            sort_seq,
            create_time: Some(create_time),
            ..MsgRow::default()
        };
        let sorted = |mut rows: Vec<MsgRow>| {
            rows.sort_by(MsgRow::oldest_first);
            rows.iter().map(|r| r.local_id).collect::<Vec<_>>()
        };
        for missing in [None, Some(0)] {
            let sequenced = row(1, Some(1_700_000_001_001), 1_700_000_001);
            let later = row(2, missing, 1_700_000_002);
            let earlier = row(3, missing, 1_700_000_001);
            assert_eq!(sorted(vec![later, sequenced, earlier]), [3, 1, 2]);
            // 时间依次为 10、5、1，`sort_seq` 依次为 1、没有、2：没有的按 5000 排
            let rows = [row(1, Some(1), 10), row(2, missing, 5), row(3, Some(2), 1)];
            for order in [
                [0, 1, 2],
                [0, 2, 1],
                [1, 0, 2],
                [1, 2, 0],
                [2, 0, 1],
                [2, 1, 0],
            ] {
                let rows = order.iter().map(|&i| rows[i].clone()).collect();
                assert_eq!(sorted(rows), [1, 3, 2], "{missing:?} {order:?}");
            }
        }
    }

    /// 性质测试用的一行：`sort_seq` 缺失、为 0、为负、与时间不一致，或者是毫秒的发送时间加一个计数；
    /// 取值的范围小，让相同的键常见，另有任意的整数。
    fn any_row() -> impl proptest::strategy::Strategy<Value = MsgRow> {
        use proptest::prelude::*;
        let create_time = prop_oneof![
            4 => prop::option::of(0_i64..4),
            1 => any::<i64>().prop_map(Some),
        ];
        (create_time, 0_i64..3, 0_i64..3, 0_u32..3)
            .prop_flat_map(|(create_time, count, local_id, shard)| {
                let sent = create_time.unwrap_or(0).saturating_mul(1000);
                let sort_seq = prop_oneof![
                    Just(None),
                    Just(Some(0)),
                    Just(Some(sent.saturating_add(count))),
                    (-2_i64..4_002).prop_map(Some),
                    any::<i64>().prop_map(Some),
                ];
                (Just(create_time), sort_seq, Just(local_id), Just(shard))
            })
            .prop_map(|(create_time, sort_seq, local_id, shard)| MsgRow {
                local_id,
                sort_seq,
                create_time,
                shard,
                ..MsgRow::default()
            })
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(512))]

        /// 任意三行的先后是全序：反对称、传递，键不同的行与键的顺序一致，只有键和分片号都相同的行不分先后；
        /// 缺失的 `sort_seq` 写成 0 或毫秒的发送时间，先后不变（#1558）。
        #[test]
        fn any_rows_are_in_one_total_order(
            (a, b, c) in (any_row(), any_row(), any_row()),
        ) {
            use std::cmp::Ordering;
            for (x, y, z) in [(&a, &b, &c), (&b, &c, &a), (&c, &a, &b), (&c, &b, &a), (&b, &a, &c), (&a, &c, &b)] {
                let order = x.oldest_first(y);
                proptest::prop_assert_eq!(order, y.oldest_first(x).reverse(), "{:?} {:?}", x, y);
                if order.is_le() && y.oldest_first(z).is_le() {
                    proptest::prop_assert!(x.oldest_first(z).is_le(), "{:?} {:?} {:?}", x, y, z);
                }
                if x.key() != y.key() {
                    proptest::prop_assert_eq!(order, x.key().cmp(&y.key()), "{:?} {:?}", x, y);
                }
                proptest::prop_assert_eq!(
                    order == Ordering::Equal,
                    x.key() == y.key() && x.shard == y.shard,
                    "{:?} {:?}", x, y
                );
                if x.sort_seq.unwrap_or(0) == 0 {
                    for sort_seq in [None, Some(0), Some(x.key().0)] {
                        let same = MsgRow { sort_seq, ..x.clone() };
                        proptest::prop_assert_eq!(same.oldest_first(y), order, "{:?} {:?}", same, y);
                    }
                }
            }
        }
    }
}

/// `cargo kani` 的证明（#501）。
#[cfg(kani)]
mod proofs {
    use super::*;

    /// 不论时间是多少，没有 `sort_seq`（为 0）的消息都按 `create_time` 排：早的排在前面，不会溢出；
    /// 有 `sort_seq` 的消息按 `sort_seq` 排。
    #[kani::proof]
    fn messages_without_a_sort_seq_are_in_time_order() {
        let (t1, t2, a, b): (i64, i64, i64, i64) = kani::any();
        kani::assume(t1 < t2);
        assert!(sort_key(0, t1, a) < sort_key(0, t2, b));
        let seq: i64 = kani::any_where(|&s: &i64| s != 0);
        assert!(sort_key(seq, t1, a).0 == seq);
    }
}
