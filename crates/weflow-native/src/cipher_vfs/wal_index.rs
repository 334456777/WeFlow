//! wal-index（`-shm`，SQLite 的明文格式）中与 checkpoint 有关的内容。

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
        if b.len() < 136 || b[12] == 0 || b[0..48] != b[48..96] {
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
