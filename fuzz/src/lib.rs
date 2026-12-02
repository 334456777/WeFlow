//! 模糊测试的目标（`fuzz_targets/`）与生成种子的 `examples/seeds.rs` 共用的输入格式。
//!
//! 每个目标把模糊测试给的一个字节串拆成被测函数的参数；种子按同样的格式写出，变异出的输入也按它读。

/// app 消息在 `local_type` 中的存法：`(<type> << 32) | 49`。
const fn app(sub: i64) -> i64 {
    (sub << 32) | 49
}

/// `message_xml` 的输入选用的消息类型（`local_type`）：读取消息时分开处理的各种类型，
/// 以及 app 消息的各种子类型和一个表中没有的子类型。
pub const MESSAGE_TYPES: [i64; 34] = [
    1,
    3,
    34,
    37,
    42,
    43,
    47,
    48,
    49,
    50,
    10000,
    10002,
    app(3),
    app(4),
    app(5),
    app(6),
    app(8),
    app(17),
    app(19),
    app(24),
    app(33),
    app(36),
    app(51),
    app(53),
    app(57),
    app(62),
    app(63),
    app(74),
    app(76),
    app(87),
    app(2000),
    app(2001),
    app(999),
    (1 << 32) | 10000,
];

/// `message_xml` 输入的第一个字节中选择类型的位：[`MESSAGE_TYPES`] 中的位置；超出表的值表示类型写在接下来的
/// 8 个字节里（小端的 `i64`）。
const TYPE_BITS: u8 = 0x3f;
/// 第一个字节中表示消息由账号所有者发出的位。
const SENT_BIT: u8 = 0x40;
/// 第一个字节中表示会话是群聊的位。
const GROUP_BIT: u8 = 0x80;

/// `message_xml` 的一个输入：第一个字节选择类型、发送方和会话（见 [`TYPE_BITS`]），之后是消息的内容，直到第一个
/// 0 字节或输入的末尾。0 字节之后是 2 字节（小端）的长度和这么长的 `packed_info_data`（protobuf，其中可以有 0），
/// 余下的字节是 `source`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MessageInput<'a> {
    /// 消息类型。
    pub local_type: i64,
    /// 会话是否为群聊。
    pub group: bool,
    /// 是否由账号所有者发出。
    pub sent: bool,
    /// `message_content` 的字节。
    pub content: &'a [u8],
    /// `packed_info_data`。
    pub packed_info: Option<&'a [u8]>,
    /// `source`（msgsource 的 XML）。
    pub source: Option<&'a [u8]>,
}

impl<'a> MessageInput<'a> {
    /// 读出 `data` 中的输入；`data` 为空，或者类型写在后面却不到 8 个字节时为 `None`。
    pub fn parse(data: &'a [u8]) -> Option<Self> {
        let (&head, rest) = data.split_first()?;
        let index = usize::from(head & TYPE_BITS);
        let (local_type, rest) = match MESSAGE_TYPES.get(index) {
            Some(&t) => (t, rest),
            None => {
                let (raw, rest) = rest.split_first_chunk::<8>()?;
                (i64::from_le_bytes(*raw), rest)
            }
        };
        let (content, packed_info, source) = match rest.iter().position(|b| *b == 0) {
            None => (rest, None, None),
            Some(end) => {
                let tail = &rest[end + 1..];
                let (len, tail) = match tail.split_first_chunk::<2>() {
                    Some((len, tail)) => (usize::from(u16::from_le_bytes(*len)), tail),
                    None => (0, &[][..]),
                };
                let (packed_info, source) = tail.split_at(len.min(tail.len()));
                let source = Some(source).filter(|s| !s.is_empty());
                (&rest[..end], Some(packed_info), source)
            }
        };
        Some(Self {
            local_type,
            group: head & GROUP_BIT != 0,
            sent: head & SENT_BIT != 0,
            content,
            packed_info,
            source,
        })
    }

    /// 写成 [`parse`](Self::parse) 读的字节。内容中的 0 字节会截断它，`packed_info_data` 只写前 65535 个字节；
    /// 有 `source` 而没有 `packed_info_data` 时，读回的 `packed_info_data` 为空。
    pub fn encode(&self) -> Vec<u8> {
        let index = MESSAGE_TYPES.iter().position(|&t| t == self.local_type);
        let mut head = index
            .and_then(|i| u8::try_from(i).ok())
            .unwrap_or(TYPE_BITS);
        if self.group {
            head |= GROUP_BIT;
        }
        if self.sent {
            head |= SENT_BIT;
        }
        let mut out = vec![head];
        if index.is_none() {
            out.extend(self.local_type.to_le_bytes());
        }
        out.extend(self.content);
        if self.packed_info.is_some() || self.source.is_some() {
            let packed_info = self.packed_info.unwrap_or_default();
            let packed_info = &packed_info[..packed_info.len().min(usize::from(u16::MAX))];
            out.push(0);
            out.extend(
                u16::try_from(packed_info.len())
                    .unwrap_or(u16::MAX)
                    .to_le_bytes(),
            );
            out.extend(packed_info);
            out.extend(self.source.unwrap_or_default());
        }
        out
    }
}

/// `silk` 的输入的第一个字节选用的采样率（取余数）：SILK 解码器支持的输出采样率。
pub const SAMPLE_RATES: [i32; 7] = [8000, 12000, 16000, 24000, 32000, 44100, 48000];
