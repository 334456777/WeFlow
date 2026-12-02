//! 模糊测试联系人中 protobuf 字段的解析：联系人的 `extra_buffer`（签名、地区、标签，`weflow-core` 的
//! `contact_extra`）和群的 `chat_room.ext_buffer`（群昵称，`weflow-native` 的 `contact`）。
//!
//! 输入的字节同时当作这两列：`extra_buffer` 与查询结果中一样写成十六进制。
#![no_main]

use std::collections::HashMap;
use std::sync::LazyLock;

use libfuzzer_sys::fuzz_target;
use serde_json::json;
use weflow_core::contact_extra::ContactRow;
use weflow_native::db::hex;
use weflow_native::fuzzing;

/// `contact_label` 中的标签：ID 到名称。
static LABELS: LazyLock<HashMap<i64, String>> = LazyLock::new(|| {
    [(1, "同事"), (2, "家人"), (3, "朋友")]
        .into_iter()
        .map(|(id, name)| (id, name.to_string()))
        .collect()
});

fuzz_target!(|data: &[u8]| {
    let row = json!({ "username": "wxid_peer", "extra_buffer": hex(data) });
    let contact = ContactRow::new(&row);
    let _ = contact.labels(&LABELS);
    let _ = contact.signature();
    let _ = contact.region();
    let _ = fuzzing::group_nicknames(data);
});
