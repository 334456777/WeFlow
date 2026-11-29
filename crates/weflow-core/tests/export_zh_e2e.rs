//! 程序的语言是中文时的导出：页面用中文模板，表格的列名、TXT 中「我」和系统消息的写法、通话时长都是中文。
//!
//! 一次运行中语言只确定一次，其他测试程序都固定用英文，所以中文的导出单独放在这个测试程序里，
//! 在建任何 hub 之前设定语言。
mod common;

use std::collections::HashMap;

use serde_json::{json, Value};
use weflow_core::export_msg::names::DisplayPref;
use weflow_core::export_msg::{ListKind, ListPage, MomentsPage};
use weflow_core::locale::{self, Lang};
use weflow_core::services::MessageExportRequest;
use weflow_native::fixture::{ContactSpec, MsgSpec, SessionSpec, T0};

fn request(format: &str) -> MessageExportRequest {
    MessageExportRequest {
        session_id: "wxid_bob".into(),
        format: format.into(),
        start: None,
        end: None,
        sender: None,
        display_pref: DisplayPref::Remark,
        excel_compact: true,
    }
}

/// 页面的语言（`<html lang>`）和页面数据（`wf-data` 元素里的 JSON）；页面里没有它们时为 `None`。
fn page_of(html: &str) -> Option<(String, Value)> {
    let (_, rest) = html.split_once("<html lang=\"")?;
    let lang = rest.split_once('"')?.0.to_string();
    let open = "<script id=\"wf-data\" type=\"application/json\">";
    let data = &html[html.find(open)? + open.len()..];
    Some((
        lang,
        serde_json::from_str(&data[..data.find("</script>")?]).ok()?,
    ))
}

/// 一个测试里做完：语言在第一次用到时确定，测试并行运行时谁先用到说不准。
#[test]
fn exports_are_written_in_chinese() {
    locale::set(Lang::Zh);
    assert_eq!(locale::current(), Lang::Zh);
    let call =
        "<voipmsg type=\"VoIPBubbleMsg\"><VoIPBubbleMsg><msg><![CDATA[通话时长 01:23]]></msg>\
                <room_type>1</room_type></VoIPBubbleMsg></voipmsg>";
    let (root, hub, _f) = common::custom_hub("zh", |f| {
        f.session_db(&[SessionSpec {
            username: "wxid_bob",
            last_timestamp: T0 + 180,
            last_msg_type: 1,
            ..Default::default()
        }]);
        f.contact_db(
            &[ContactSpec {
                remark: "Bobby",
                ..ContactSpec::new("wxid_bob", 1, "Bob")
            }],
            &[],
        );
        let messages = vec![
            MsgSpec::text(1, "wxid_me", T0, "周六去爬山吗"),
            MsgSpec::text(2, "wxid_bob", T0 + 60, call).of_type(50),
            MsgSpec::text(3, "", T0 + 120, "你已添加了 Bob，现在可以开始聊天了。").of_type(10000),
            MsgSpec::text(4, "wxid_bob", T0 + 180, "好"),
        ];
        f.message_shard(0, &[("wxid_bob", messages)]);
    });

    // HTML：中文模板，账号自己（没有联系人的一行）叫「我」，只有时长的通话前面写「通话时长」
    let out = root.join("bob.html");
    hub.export_messages(&request("html"), &out).unwrap();
    let (lang, data) = page_of(&std::fs::read_to_string(&out).unwrap()).unwrap();
    assert_eq!(
        (lang.as_str(), &data["lang"], &data["kind"]),
        ("zh-CN", &json!("zh"), &json!("private"))
    );
    let users: Vec<&str> = data["users"]
        .as_array()
        .unwrap()
        .iter()
        .map(|u| u[0].as_str().unwrap())
        .collect();
    assert_eq!(users, ["我", "Bobby"]);
    assert_eq!(data["msgs"][1]["x"], "通话时长 01:23");

    // TXT：自己发的写「我」，系统消息包在 `[系统: …]` 里
    let out = root.join("bob.txt");
    hub.export_messages(&request("txt"), &out).unwrap();
    let txt = std::fs::read_to_string(&out).unwrap();
    assert!(txt.contains("'我'\n周六去爬山吗"), "{txt}");
    assert!(
        txt.contains("[系统: 你已添加了 Bob，现在可以开始聊天了。]"),
        "{txt}"
    );

    // Excel（精简模式）：中文的列名
    let out = root.join("bob.xlsx");
    hub.export_messages(&request("excel"), &out).unwrap();
    let mut book = zip::ZipArchive::new(std::fs::File::open(&out).unwrap()).unwrap();
    let mut strings = String::new();
    std::io::Read::read_to_string(
        &mut book.by_name("xl/sharedStrings.xml").unwrap(),
        &mut strings,
    )
    .unwrap();
    for header in ["序号", "时间", "发送者身份", "消息类型", "内容", "我"] {
        assert!(
            strings.contains(&format!("<t>{header}</t>")),
            "{header}: {strings}"
        );
    }

    // 会话列表、联系人列表和朋友圈的页面：中文模板和中文的标题
    let columns = ["username".to_string()];
    let rows = [vec![json!("wxid_bob")]];
    let avatars = HashMap::new();
    for (kind, title) in [
        (ListKind::Sessions, "会话列表"),
        (ListKind::Contacts, "联系人"),
    ] {
        let page = ListPage {
            kind,
            columns: &columns,
            rows: &rows,
            avatars: &avatars,
            exported_at: T0,
        };
        let mut html = Vec::new();
        page.write(&mut html).unwrap();
        let html = String::from_utf8(html).unwrap();
        assert!(html.contains(&format!("<title>{title}</title>")), "{title}");
        let (lang, data) = page_of(&html).unwrap();
        assert_eq!(
            (lang.as_str(), &data["lang"], &data["kind"]),
            ("zh-CN", &json!("zh"), &json!(kind.name()))
        );
    }
    let mut moments = Vec::new();
    MomentsPage::new(None, T0).write(&mut moments).unwrap();
    let moments = String::from_utf8(moments).unwrap();
    assert!(moments.contains("<title>朋友圈</title>"));
    let (lang, data) = page_of(&moments).unwrap();
    assert_eq!((lang.as_str(), &data["title"]), ("zh-CN", &json!("朋友圈")));
}
