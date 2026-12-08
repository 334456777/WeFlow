//! 以 zstd 帧压缩存放的单元格的解压：读消息的内容列（[`msg_row`](crate::msg_row)）和还原查询结果中的 BLOB
//! （[`db`](crate::db) 的 `inflate_blob`）都经 [`inflate`]，每个线程复用一个解压上下文（#1707）。

/// zstd 帧开头的字节（小端的 `0xFD2FB528`）。
pub(crate) const ZSTD_MAGIC: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];

/// zstd 帧声明的大小不超过这个值时，[`inflate`] 才按声明的大小预先分配空间。
const INFLATE_RESERVE_MAX: u64 = 16 << 20;

thread_local! {
    /// 留给下一个单元格复用的解压上下文，不像 `zstd::stream::decode_all` 那样每次新建、释放一个上下文和读缓冲区。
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inflating_with_the_kept_context_gives_what_decode_all_gives() {
        let text = "<msg><appmsg>引用</appmsg></msg>".repeat(50);
        let declared = zstd::bulk::compress(text.as_bytes(), 3).unwrap();
        let undeclared = {
            let mut e = zstd::stream::Encoder::new(Vec::new(), 3).unwrap();
            e.include_contentsize(false).unwrap();
            std::io::Write::write_all(&mut e, text.as_bytes()).unwrap();
            e.finish().unwrap()
        };
        let two_frames = [declared.clone(), declared.clone()].concat();
        let corrupt = [&declared[..declared.len() / 2], b"junk"].concat();
        let truncated = undeclared[..undeclared.len() / 2].to_vec();
        let trailing = [&declared[..], b"junk"].concat();
        // 完整的帧用保留的上下文解压，其余的退回流式解压
        let mut dctx = zstd::zstd_safe::DCtx::create();
        for whole in [&declared, &undeclared, &two_frames] {
            assert!(inflate_with(&mut dctx, whole).is_some());
        }
        for broken in [&corrupt, &truncated, &trailing] {
            assert!(inflate_with(&mut dctx, broken).is_none());
        }
        for bytes in [
            &declared,
            &undeclared,
            &two_frames,
            &corrupt,
            &truncated,
            &trailing,
        ] {
            assert_eq!(inflate(bytes), zstd::stream::decode_all(&bytes[..]).ok());
        }
        assert_eq!(inflate(&two_frames).unwrap(), text.repeat(2).as_bytes());
    }
}
