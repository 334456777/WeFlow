//! 模糊测试朋友圈动态的 XML 的解析：`SnsTimeLine` 的一行读成动态（`weflow-native` 的 `sns`），再补全媒体、
//! 评论和点赞（`weflow-core` 的 `sns`）。
//!
//! 输入是 `SnsTimeLine.content` 的字节。
#![no_main]

use libfuzzer_sys::fuzz_target;
use weflow_core::sns;

fuzz_target!(|data: &[u8]| {
    let xml = String::from_utf8_lossy(data);
    let _ = sns::parse_comments_from_xml(&xml);
    let _ = sns::parse_like_users_from_xml(&xml);
    for user in ["", "wxid_poster"] {
        let post = weflow_native::sns::parse_post(-5_446_744_073_709_551_616, user, &xml);
        let _ = sns::enrich_post(post, None);
    }
});
