//! 未识别项（#1532）：合成账号里放进不认识的消息类型、缺列的表和读不出的内容，`db check` 列出它们，
//! 读取和导出登记它们；已知的类型不出现，登记和输出的内容里没有账号的数据。
mod common;

use serde_json::json;
use weflow_core::contract::{UnrecognizedItem, UnrecognizedKind};
use weflow_core::export_msg::names::DisplayPref;
use weflow_core::services::{MessageExportRequest, ServiceHub};
use weflow_core::unrecognized::describe;
use weflow_core::unrecognized::report::{report_here, REPOSITORY};
use weflow_native::fixture::{ContactSpec, Fixture, MsgSpec, RoomSpec, SessionSpec, T0};
use weflow_native::msg::table_name_for;

const BOB: &str = "wxid_secretbob";
const ROOM: &str = "7788990011@chatroom";

/// 账号里的、不能出现在登记和输出中的文字：wxid、会话名、真实的表名、消息的文字、地址和时间。
fn secrets() -> Vec<String> {
    let mut secrets: Vec<String> = [
        "wxid_",
        "secretbob",
        "chatroom",
        "7788990011",
        "BobNick",
        "BobRemark",
        "RoomName",
        "confidential",
        "Payroll",
        "13800138000",
        "example.com",
        "1700000",
    ]
    .map(String::from)
    .to_vec();
    secrets.extend([BOB, ROOM].map(|session| table_name_for(session).replace("Msg_", "")));
    secrets
}

fn assert_no_secrets(text: &str) {
    for secret in secrets() {
        assert!(!text.contains(&secret), "{secret} is in {text}");
    }
}

fn app(inner: &str) -> String {
    format!(
        "<msg><appmsg appid=\"wxid_attr\"><title>confidential &lt;Payroll&gt;</title>\
         <url>https://example.com/confidential</url>{inner}</appmsg>\
         <fromusername>{BOB}</fromusername></msg>"
    )
}

/// 每种已知类型的消息，从 `first` 开始编号。
fn known_messages(first: i64) -> Vec<MsgSpec> {
    let reply = app(
        "<type>57</type><refermsg><type>12345</type><fromusr>wxid_secretbob</fromusr>\
         <content>confidential</content></refermsg>",
    );
    let mut known: Vec<(i64, String)> = vec![
        (1, "confidential words".into()),
        // 文字消息里粘贴的 XML 和标签不是微信的新类型
        (1, app("<type>777</type><Payroll/>")),
        (1, "<Payroll>13800138000</Payroll>".into()),
        (3, "<msg><img md5=\"x\"/></msg>".into()),
        (34, "<msg><voicemsg length=\"1000\"/></msg>".into()),
        (42, "<msg username=\"wxid_secretbob\"/>".into()),
        (43, "<msg><videomsg md5=\"x\"/></msg>".into()),
        (47, "<msg><emoji md5=\"x\"/></msg>".into()),
        (48, "<msg><location label=\"confidential\"/></msg>".into()),
        (50, "<voipmsg type=\"VoIPBubbleMsg\"/>".into()),
        (10000, "confidential notice".into()),
        (
            10002,
            "<sysmsg type=\"revokemsg\"><revokemsg/></sysmsg>".into(),
        ),
        ((57 << 32) | 49, reply),
    ];
    for ty in [
        3, 4, 5, 6, 8, 19, 24, 33, 36, 49, 51, 53, 57, 62, 76, 87, 115, 2000, 2001,
    ] {
        known.push((49, app(&format!("<type>{ty}</type>"))));
        known.push(((ty << 32) | 49, app(&format!("<type>{ty}</type>"))));
    }
    (first..)
        .zip(known)
        .map(|(id, (local_type, content))| {
            MsgSpec::text(id, BOB, T0 + id, &content).of_type(local_type)
        })
        .collect()
}

/// 没有认出来的消息，从 `first` 开始编号。
fn unknown_messages(first: i64) -> Vec<MsgSpec> {
    let corrupt = [0x28, 0xb5, 0x2f, 0xfd, 0x00, 0x01, 0x02, 0x03];
    let msg = |i: i64, local_type: i64, content: &str| {
        MsgSpec::text(first + i, BOB, T0 + first + i, content).of_type(local_type)
    };
    vec![
        msg(0, 12345, "confidential words"),
        msg(
            1,
            12345,
            "<msg><newkind id=\"wxid_attr\"><label>confidential</label></newkind></msg>",
        ),
        msg(2, 49, &app("<type>999</type><newapp/>")),
        msg(
            3,
            (999 << 32) | 49,
            &format!("{BOB}:\n{}", app("<type>999</type><otherapp/>")),
        ),
        // 标题里写的 `<type>` 不是消息的类型
        msg(
            4,
            49,
            "<msg><appmsg><title>&lt;type&gt;13800138000&lt;/type&gt;</title></appmsg></msg>",
        ),
        msg(5, 3, "confidential, and no XML"),
        msg(6, (5 << 32) | 49, "").with_raw_content(&corrupt),
    ]
}

fn build(f: &Fixture) {
    f.contact_db(
        &[
            ContactSpec::new("wxid_me", 1, "MeNick"),
            ContactSpec {
                remark: "BobRemark",
                ..ContactSpec::new(BOB, 1, "BobNick")
            },
            ContactSpec::new(ROOM, 2, "RoomName"),
        ],
        &[RoomSpec {
            username: ROOM,
            owner: BOB,
            members: &[("wxid_me", ""), (BOB, "BobNick")],
        }],
    );
    f.session_db(&[BOB, ROOM].map(|username| SessionSpec {
        username,
        summary: "confidential",
        last_timestamp: T0,
        last_msg_type: 1,
        ..Default::default()
    }));
    let mut bob = known_messages(1);
    bob.extend(unknown_messages(1000));
    f.message_shard(0, &[(BOB, bob), (ROOM, known_messages(1))]);
}

fn hub(tag: &str) -> (weflow_native::fixture::TestDir, ServiceHub) {
    let (root, hub, _fixture) = common::custom_hub(tag, build);
    (root, hub)
}

/// 未识别项写成一行：种类、值、次数。
fn line(item: &UnrecognizedItem) -> String {
    let kind = json!(item.kind);
    let value = [
        item.local_type.map(|t| t.to_string()),
        item.app_type.map(|t| t.to_string()),
        item.table.clone(),
        item.column.clone(),
    ];
    let mut words = vec![kind.as_str().unwrap_or_default().to_string()];
    words.extend(value.into_iter().flatten());
    words.push(format!("x{}", item.count));
    words.join(" ")
}

fn lines(items: &[UnrecognizedItem]) -> Vec<String> {
    items.iter().map(line).collect()
}

/// [`unknown_messages`] 各读一次登记的项。解压不出来的那一条是应当为 XML 的 app 消息，所以另计一次 `messageXml`。
const UNKNOWN: [&str; 5] = [
    "localType 12345 x2",
    "appType 999 x2",
    "messageXml 3 x1",
    "messageXml 49 x2",
    "compressedContent x1",
];

#[test]
fn a_check_of_the_account_lists_what_is_not_recognized() {
    let (_root, hub) = hub("check");
    let checked = hub.db_check().unwrap();
    let per_session = u64::try_from(known_messages(1).len()).unwrap();
    let unknown = u64::try_from(unknown_messages(1).len()).unwrap();
    assert_eq!(checked.tables, 2);
    assert_eq!(checked.messages, per_session * 2 + unknown);
    assert_eq!(lines(&checked.items), UNKNOWN);
    // 标签名合在一起，不含被引用的消息和写在文字里的
    let tags = |kind| {
        let item = checked.items.iter().find(|i| i.kind == kind).unwrap();
        item.tags.join(" ")
    };
    assert_eq!(tags(UnrecognizedKind::LocalType), "label msg newkind");
    assert_eq!(
        tags(UnrecognizedKind::AppType),
        "appmsg fromusername msg newapp otherapp title type url"
    );
    assert_eq!(lines(&hub.unrecognized().snapshot()), UNKNOWN);
    // 再扫描一次得到同样的结果，登记处里的次数相加
    assert_eq!(hub.db_check().unwrap(), checked);
    assert_eq!(hub.unrecognized().snapshot()[0].count, 4);
}

/// 缺列的表照样读完：缺的列按表数列出，其余的消息照常检查。
#[test]
fn a_table_without_a_column_is_listed_and_still_read() {
    let (_root, hub, _fixture) = common::custom_hub("check-columns", |f| {
        build(f);
        f.message_shard_lacking(
            1,
            &[(BOB, unknown_messages(1)), (ROOM, known_messages(1))],
            &["status", "packed_info_data"],
        );
    });
    let checked = hub.db_check().unwrap();
    assert_eq!(
        lines(&checked.items),
        [
            "localType 12345 x4",
            "appType 999 x4",
            "messageXml 3 x2",
            "messageXml 49 x4",
            "missingColumn Msg_* packed_info_data x2",
            "missingColumn Msg_* status x2",
            "compressedContent x2",
        ]
    );
    assert_no_secrets(&json!(checked).to_string());
}

/// 消息库有损坏的页时报告文件损坏，不说微信在写它（#1631）。
#[test]
fn a_damaged_message_database_fails_the_check_as_damaged() {
    let (_root, hub, fixture) = common::custom_hub("check-damaged", build);
    fixture.damage("message/message_0.db", |page| page > 1);
    let err = hub.db_check().unwrap_err();
    assert_eq!(err.code, "native_error");
    assert!(
        err.message
            .contains("message_0.db is damaged or incomplete: HMAC check failed for page ")
            && !err.message.contains("kept changing"),
        "{err}"
    );
}

#[test]
fn an_account_of_known_types_has_nothing_to_list() {
    let (_root, hub) = common::mock_hub("check-known");
    let checked = hub.db_check().unwrap();
    assert!(checked.messages > 0);
    assert_eq!(lines(&checked.items), [""; 0]);
    assert!(hub.unrecognized().is_empty());

    let (_root, hub, _fixture) = common::custom_hub("check-all-known", |f| {
        build(f);
        f.message_shard(0, &[(BOB, known_messages(1)), (ROOM, known_messages(1))]);
    });
    assert_eq!(lines(&hub.db_check().unwrap().items), [""; 0]);
}

/// 聊天窗口的读取和每种格式的导出各登记一次，次数累加；复制出的 hub 共用一个登记处。
#[test]
fn reads_and_exports_register_what_they_meet() {
    let (root, hub) = hub("reads");
    hub.chat_latest_messages(ROOM, 500).unwrap();
    assert!(hub.unrecognized().is_empty());
    hub.chat_latest_messages(BOB, 500).unwrap();
    assert_eq!(lines(&hub.unrecognized().snapshot()), UNKNOWN);
    let formats = ["json", "txt", "chatlab"];
    for (done, format) in formats.iter().enumerate() {
        let request = MessageExportRequest {
            session_id: BOB.into(),
            format: (*format).into(),
            start: None,
            end: None,
            sender: None,
            display_pref: DisplayPref::Remark,
            excel_compact: false,
        };
        hub.clone()
            .export_messages(&request, &root.join(format!("out.{format}")))
            .unwrap();
        let first = &hub.unrecognized().snapshot()[0];
        let reads = u64::try_from(done).unwrap() + 2;
        assert_eq!(first.count, 2 * reads, "{format}");
    }
    let items = hub.unrecognized().snapshot();
    assert_eq!(items.len(), UNKNOWN.len());
    assert_no_secrets(&json!(items).to_string());
}

/// 读取用到的列不在时登记：`select *` 读作空的，和查询因此失败的。
#[test]
fn reads_register_the_columns_they_lack() {
    let (_root, hub, _fixture) = common::custom_hub("reads-columns", |f| {
        build(f);
        f.message_shard_lacking(0, &[(BOB, known_messages(1))], &["status"]);
    });
    assert!(hub.chat_latest_messages(BOB, 10).is_err());
    assert_eq!(
        lines(&hub.unrecognized().snapshot()),
        ["missingColumn Msg_* status x1"]
    );
    hub.chat_sessions_list().unwrap();
    hub.chat_contacts_parsed().unwrap();
    assert_eq!(hub.unrecognized().snapshot().len(), 1);
}

#[test]
fn nothing_registered_names_the_account_s_data() {
    let (_root, hub) = hub("privacy");
    let checked = hub.db_check().unwrap();
    assert_no_secrets(&json!(checked).to_string());
    for item in &checked.items {
        assert_no_secrets(&describe(item));
    }
    assert_no_secrets(&format!("{:?}", hub.unrecognized()));
}

/// 报告的标题、正文和链接（#1533）里没有账号的数据，也没有账号所在的文件夹；每种未识别项都在正文里，链接只指向
/// WeFlow 的仓库。
#[test]
fn the_report_names_no_account_data() {
    let (root, hub, _fixture) = common::custom_hub("report", |f| {
        build(f);
        f.message_shard_lacking(1, &[(BOB, unknown_messages(1))], &["status"]);
    });
    let checked = hub.db_check().unwrap();
    let report = report_here(&checked.items, "8.1.0").unwrap();
    for item in &checked.items {
        let row = format!("| {} | {} |", describe(item), item.count);
        assert!(
            report.body.contains(&row),
            "{row} is not in {}",
            report.body
        );
    }
    assert_eq!(checked.items.len(), UNKNOWN.len() + 1);
    assert!(report
        .url
        .starts_with(&format!("{REPOSITORY}/issues/new?title=")));
    let link = decoded(&report.url).unwrap();
    assert!(link.ends_with(&report.body), "{link}");
    let folder = root.file_name().unwrap().to_string_lossy().into_owned();
    let text = format!("{}\n{}\n{}\n{link}", report.title, report.body, report.url);
    assert_no_secrets(&text);
    assert!(!text.contains(&folder), "{folder} is in {text}");
}

/// 百分号编码的 `url` 解码之后的文字；写得不对时为 `None`。
fn decoded(url: &str) -> Option<String> {
    let mut bytes = Vec::new();
    let mut rest = url.as_bytes();
    while let Some((&byte, after)) = rest.split_first() {
        rest = after;
        if byte == b'%' {
            let hex = std::str::from_utf8(after.get(..2)?).ok()?;
            bytes.push(u8::from_str_radix(hex, 16).ok()?);
            rest = &after[2..];
        } else {
            bytes.push(byte);
        }
    }
    String::from_utf8(bytes).ok()
}
