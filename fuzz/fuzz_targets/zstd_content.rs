//! 模糊测试压缩存放的内容的解压：消息的内容列读成文字（`weflow-native` 的 `msg_row`），以及查询结果中的 BLOB
//! 还原成字节（`db`）。
//!
//! 输入是一个单元格的字节。以 zstd 帧开头的输入，两种读法共用的解压（`inflate`，复用每个线程的解压上下文）
//! 必须与 zstd 的 `decode_all` 结果相同；还原 BLOB 时解压得了就是解压出的内容，否则原样保留。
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
    let inflated = fuzzing::inflate(data);
    assert_eq!(
        inflated,
        zstd::stream::decode_all(data).ok(),
        "the reused decompression context and decode_all read the frames differently"
    );
    assert_eq!(
        blob,
        inflated.unwrap_or_else(|| data.to_vec()),
        "a blob is its inflated frames, or kept as it is when they do not inflate"
    );
});
