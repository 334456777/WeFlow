//! 模糊测试压缩存放的内容的解压：消息的内容列读成文字（`weflow-native` 的 `msg_row`），以及查询结果中的 BLOB
//! 还原成字节（`db`）。
//!
//! 输入是一个单元格的字节。以 zstd 帧开头的输入，读消息时复用解压上下文的解压（`inflate`）成功时，
//! 它的结果必须与还原 BLOB 时用的 zstd 的 `decode_all` 相同：同一个单元格不论经哪条路读出，内容都一样。
#![no_main]

use libfuzzer_sys::fuzz_target;
use weflow_native::fuzzing;

/// zstd 帧开头的 4 个字节：两种读法都只解压以它开头的单元格。
const ZSTD_MAGIC: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];

fuzz_target!(|data: &[u8]| {
    let _ = fuzzing::content_text(data);
    let blob = fuzzing::inflate_blob(data);
    if !data.starts_with(&ZSTD_MAGIC) {
        assert_eq!(
            blob, data,
            "a cell that is not a zstd frame is kept as it is"
        );
        return;
    }
    if let Some(inflated) = fuzzing::inflate(data) {
        assert_eq!(
            inflated, blob,
            "the reused decompression context and decode_all read the frames differently"
        );
    }
});
