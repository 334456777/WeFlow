//! 模糊测试（仓库根目录的 `fuzz/`，#1536）用的入口，只在 `cargo fuzz` 编译时（`cfg(fuzzing)`）存在。
//!
//! 这些函数原样转交各模块内部（`pub(crate)`）的解析和解密函数，普通的构建中没有这个模块，公开的接口不变。

use std::collections::BTreeMap;
use std::ops::Range;

use anyhow::Result;

use crate::sqlcipher::PageCipher;

/// 消息的 `message_content`、`compress_content` 等列的字节读成的文字（[`crate::msg_row`] 读每条消息时的做法）：
/// 以 zstd 帧开头时先解压，再按 UTF-8 解码。
pub fn content_text(bytes: &[u8]) -> String {
    crate::msg_row::bytes_to_text(bytes, || {})
}

/// [`content_text`] 和 [`inflate_blob`] 共用的 zstd 帧解压（复用每个线程的解压上下文）；
/// 不是有效的 zstd 数据时为 `None`。
pub fn inflate(bytes: &[u8]) -> Option<Vec<u8>> {
    crate::zstd_frame::inflate(bytes)
}

/// 查询结果中的 BLOB 还原成的字节（[`crate::db`] 的 `inflate_blob`）：zstd 帧经 [`inflate`] 解压，
/// 其他内容（或解压失败的帧）原样返回。
pub fn inflate_blob(bytes: &[u8]) -> Vec<u8> {
    crate::db::inflate_blob(bytes).into_owned()
}

/// 群的 `chat_room.ext_buffer` 中「用户名 → 群昵称」的对应（[`crate::contact`] 读群成员时的解析）。
pub fn group_nicknames(buf: &[u8]) -> BTreeMap<String, String> {
    crate::contact::parse_group_nicknames(buf)
}

/// WAL 中读出的内容，与 [`crate::cipher_vfs::CipherFile::open`] 用 WAL 覆盖主文件时读到的相同。
#[derive(Debug)]
pub struct WalFrames {
    /// 头有效时 WAL 的盐。
    pub salt: Option<[u8; 8]>,
    /// 已提交前缀的帧数。
    pub frames: u32,
    /// 最后一次提交后数据库的页数；没有已提交的帧时为 `None`。
    pub db_pages: Option<u32>,
    /// 每页最新的已提交帧：（页号，页数据在 WAL 中的字节偏移），按页号排列。
    pub pages: Vec<(u32, usize)>,
}

/// 解析 `wal`（页大小为 [`crate::sqlcipher::PAGE_SIZE`] 的 SQLite WAL），见 [`WalFrames`]。
pub fn wal_frames(wal: &[u8]) -> WalFrames {
    let overlay = crate::sqlcipher::wal_overlay(Some(wal));
    let mut pages: Vec<(u32, usize)> = overlay.pages.into_iter().collect();
    pages.sort_unstable();
    WalFrames {
        salt: overlay.salt,
        frames: overlay.frames,
        db_pages: overlay.db_pages,
        pages,
    }
}

/// 校验加密的第 `pgno` 页的 HMAC（`PageCipher::verify`）。
///
/// # Errors
///
/// HMAC 不匹配，或者 `page` 不到一页时返回错误。
pub fn verify(cipher: &PageCipher, pgno: u32, page: &[u8]) -> Result<()> {
    cipher.verify(pgno, page)
}

/// 一次校验几页的 HMAC（`PageCipher::verify_each`，CPU 支持时一次四页）。
///
/// # Errors
///
/// 返回第一个校验失败的页的错误。
pub fn verify_each(cipher: &PageCipher, pages: &[(u32, &[u8])]) -> Result<()> {
    cipher.verify_each(pages)
}

/// 解密 HMAC 已经校验过的第 `pgno` 页，写进 `out`（`PageCipher::decrypt_verified_page`）。
///
/// # Errors
///
/// `page` 不到一页，或者解密失败时返回错误。
pub fn decrypt_verified_page(
    cipher: &PageCipher,
    pgno: u32,
    page: &[u8],
    out: &mut [u8],
) -> Result<()> {
    cipher.decrypt_verified_page(pgno, page, out)
}

/// 只解密加密页 `page` 中 `blocks` 范围内的 16 字节块，写到 `out` 的相同位置（`PageCipher::decrypt_blocks`，
/// 遍历表的 B 树时读每个单元开头的几个块所用）。
///
/// # Errors
///
/// 块不全在页内容中，或者 `page`、`out` 不是一页时返回错误。
pub fn decrypt_blocks(
    cipher: &PageCipher,
    page: &[u8],
    blocks: Range<usize>,
    out: &mut [u8],
) -> Result<()> {
    cipher.decrypt_blocks(page, blocks, out)
}
