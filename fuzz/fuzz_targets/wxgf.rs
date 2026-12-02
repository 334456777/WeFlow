//! 模糊测试 WXGF 图片和其中 HEVC 码流的解码（`weflow-core` 的 `image`、`hevc`）。
//!
//! 以 `wxgf` 开头的输入按读图片时的做法整个转换（`unwrap_wxgf`：内嵌的 JPEG 或 PNG，或者切分出的各个 HEVC
//! 码流）；其他输入当作 Annex B 格式的 HEVC 码流，直接把第一幅图像转成 JPEG。
#![no_main]

use libfuzzer_sys::fuzz_target;
use weflow_core::{hevc, image};

fuzz_target!(|data: &[u8]| {
    if image::is_wxgf(data) {
        let _ = image::wxgf_embedded_image(data);
        let _ = image::unwrap_wxgf(data.to_vec());
    } else {
        let _ = hevc::coded_luma_samples(data);
        let _ = hevc::decode_to_jpeg(data);
    }
});
