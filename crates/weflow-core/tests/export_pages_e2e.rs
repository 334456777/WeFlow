//! 由几个工作线程逐页读取的导出：每条消息恰好出现一次，顺序与单个读取者给出的相同。
#![expect(clippy::unwrap_used, reason = "测试辅助函数用 panic 让测试失败")]
mod common;

use serde_json::Value;
use weflow_core::api::ApiMediaOptions;
use weflow_core::export_msg::names::DisplayPref;
use weflow_core::services::MessageExportRequest;
use weflow_native::fixture::{ContactSpec, MsgSpec, SessionSpec, T0};

const PEER: &str = "wxid_bob";

/// 每条合成消息的（发送时间，本地 ID，分片，发送者）：两个分片的本地 ID 相同、时间重叠，每秒两条，
/// 超过两个游标页（每页 2000 条）。
fn messages() -> Vec<(i64, i64, u32, &'static str)> {
    let mut all = Vec::new();
    for local in 1..=3000 {
        let sender = if local % 3 == 0 { "wxid_me" } else { PEER };
        all.push((T0 + local / 2, local, 0, sender));
    }
    for local in 1..=2500 {
        let sender = if local % 4 == 0 { "wxid_me" } else { PEER };
        all.push((T0 + 1400 + local / 2, local, 1, sender));
    }
    all
}

fn text(local: i64, shard: u32) -> String {
    format!("s{shard}-{local}")
}

fn request(
    format: &str,
    start: Option<i64>,
    end: Option<i64>,
    sender: Option<&str>,
) -> MessageExportRequest {
    MessageExportRequest {
        session_id: PEER.into(),
        format: format.into(),
        start,
        end,
        sender: sender.map(str::to_string),
        display_pref: DisplayPref::Remark,
        excel_compact: false,
    }
}

fn contents(path: &std::path::Path) -> Vec<String> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    v["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["content"].as_str().unwrap().to_string())
        .collect()
}

/// 单个读取者导出的内容：游标的顺序（先按时间，再按本地 ID，再按分片），范围为 `[start, end]`
/// （两端的那一秒都包括在内）。
fn expected(start: Option<i64>, end: Option<i64>, sender: Option<&str>) -> Vec<String> {
    let mut all = messages();
    all.sort();
    all.into_iter()
        .filter(|(t, ..)| start.is_none_or(|s| *t >= s) && end.is_none_or(|e| *t <= e))
        .filter(|(.., who)| sender.is_none_or(|s| s == *who))
        .map(|(_, local, shard, _)| text(local, shard))
        .collect()
}

#[tokio::test]
async fn multi_page_exports_keep_every_message_in_reader_order() {
    let (root, hub, _f) = common::custom_hub("export-pages", |f| {
        f.session_db(&[SessionSpec {
            username: PEER,
            summary: "",
            last_timestamp: T0 + 3000,
            unread: 0,
            last_msg_type: 1,
            ..Default::default()
        }]);
        f.contact_db(
            &[
                ContactSpec::new("wxid_me", 1, "Me"),
                ContactSpec::new(PEER, 1, "Bob"),
            ],
            &[],
        );
        for shard in [0, 1] {
            let msgs: Vec<MsgSpec> = messages()
                .into_iter()
                .filter(|m| m.2 == shard)
                .map(|(t, local, _, who)| MsgSpec::text(local, who, t, &text(local, shard)))
                .collect();
            f.message_shard(shard, &[(PEER, msgs)]);
        }
    });

    let all = expected(None, None, None);
    assert_eq!(all.len(), 5500);
    let out = root.join("all.json");
    hub.export_messages(&request("chatlab", None, None, None), &out)
        .unwrap();
    assert_eq!(contents(&out), all);

    // 带媒体的导出先读完全部消息，顺序同样是导出游标的顺序
    let media = ApiMediaOptions {
        enabled: true,
        ..Default::default()
    };
    let out = root.join("collected.json");
    hub.export_messages_with_media(&request("chatlab", None, None, None), &out, &media)
        .await
        .unwrap();
    assert_eq!(contents(&out), all);

    // 起止都在页中间的时间范围，以及只导出一个发送者
    let (start, end) = (Some(T0 + 700), Some(T0 + 2100));
    let out = root.join("range.json");
    hub.export_messages(&request("chatlab", start, end, None), &out)
        .unwrap();
    let ranged = expected(start, end, None);
    // 结束的那一秒发送的消息包括在内（分片 1 的本地 ID 1400 和 1401）
    assert_eq!(
        ranged[ranged.len() - 2..],
        [text(1400, 1), text(1401, 1)],
        "the last second of the range"
    );
    assert_eq!(contents(&out), ranged);
    let out = root.join("sender.json");
    hub.export_messages(&request("chatlab", start, end, Some("wxid_me")), &out)
        .unwrap();
    let mine = expected(start, end, Some("wxid_me"));
    assert!(!mine.is_empty());
    assert_eq!(contents(&out), mine);
}
