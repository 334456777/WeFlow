//! 导出出错时怎样（#1534）：读不出的数据库、写不进去的文件让导出失败，不留下看似完整的文件；
//! 内容读不出来的消息和动态照样写出并计数；缺失的媒体、放不下的文字在结果里有数。
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "测试辅助函数用 panic 让测试失败"
)]

mod common;

use std::path::Path;

use common::damage;
use serde_json::{json, Value};
use weflow_core::api::{ApiMediaOptions, AvatarSource};
use weflow_core::error::AppResult;
use weflow_core::export_msg::names::DisplayPref;
use weflow_core::services::{MessageExportRequest, ServiceHub, SnsExportOptions};
use weflow_native::fixture::{
    ContactSpec, EmoticonSpec, Fixture, MsgSpec, RoomSpec, SessionSpec, SnsPostSpec, TestDir,
    VoiceSpec, T0,
};

const ROOM: &str = "room1@chatroom";

/// `export messages` 的格式。
const FORMATS: [&str; 9] = [
    "json",
    "arkme-json",
    "chatlab",
    "chatlab-jsonl",
    "excel",
    "txt",
    "weclone",
    "html",
    "sql",
];

fn request(session: &str, format: &str) -> MessageExportRequest {
    MessageExportRequest {
        session_id: session.into(),
        format: format.into(),
        start: None,
        end: None,
        sender: None,
        display_pref: DisplayPref::Remark,
        excel_compact: false,
    }
}

fn session(username: &str) -> SessionSpec<'_> {
    SessionSpec {
        username,
        last_timestamp: T0,
        last_msg_type: 1,
        ..Default::default()
    }
}

/// 与 `wxid_bob` 的私聊为 `msgs` 的账号。
fn chat_with_bob(f: &Fixture, msgs: Vec<MsgSpec>) {
    f.session_db(&[session("wxid_bob")]);
    f.contact_db(&[ContactSpec::new("wxid_bob", 1, "Bob")], &[]);
    f.message_shard(0, &[("wxid_bob", msgs)]);
}

fn value<T: serde::Serialize>(result: AppResult<T>) -> Value {
    json!(result.unwrap())
}

/// `result` 是读数据库失败的错误。
fn assert_native<T: std::fmt::Debug>(result: AppResult<T>, what: &str) {
    let err = result.expect_err(what);
    assert_eq!(err.code, "native_error", "{what}: {}", err.message);
}

/// `result` 是写 `path` 失败的错误。
fn assert_not_written<T: std::fmt::Debug>(result: AppResult<T>, path: &Path) {
    let err = result.expect_err("the export could not be written");
    assert_eq!(err.code, "runtime_error", "{}", err.message);
    assert!(
        err.message.contains(&path.display().to_string()),
        "{}",
        err.message
    );
}

// ── 消息 ──

/// 内容读不出来的消息：应当是 XML 却不是的图片和 app 消息，以及解压不出来的内容；前后各有一条读得出的文字，
/// 另有一条类型不认识、内容读得出的消息（不算读不出来）。
fn unreadable_messages() -> Vec<MsgSpec> {
    let corrupt = [0x28, 0xb5, 0x2f, 0xfd, 0x00, 0x01, 0x02, 0x03];
    vec![
        MsgSpec::text(1, "wxid_bob", T0, "first"),
        MsgSpec::text(2, "wxid_bob", T0 + 1, "words").of_type(3),
        MsgSpec::text(3, "wxid_me", T0 + 2, "words").of_type((5 << 32) | 49),
        MsgSpec::text(4, "wxid_bob", T0 + 3, "").with_raw_content(&corrupt),
        MsgSpec::text(5, "wxid_bob", T0 + 4, "a new kind").of_type(12345),
        MsgSpec::text(6, "wxid_bob", T0 + 5, "last"),
    ]
}

#[tokio::test]
async fn messages_that_cannot_be_read_are_written_and_counted() {
    let (root, hub, _f) =
        common::custom_hub("unreadable", |f| chat_with_bob(f, unreadable_messages()));
    for format in FORMATS {
        let out = root.join(format!("one/{format}"));
        let got = value(hub.export_messages(&request("wxid_bob", format), &out));
        assert_eq!(
            (&got["count"], &got["unparsed"]),
            (&json!(6), &json!(3)),
            "{format}: {got}"
        );
    }
    let sql = std::fs::read_to_string(root.join("one/sql")).unwrap();
    assert_eq!(sql.matches("INSERT INTO").count(), 6);
    assert!(sql.contains("first") && sql.contains("last"));

    // 几种格式一次导出、带媒体导出时同样计数
    let outs: Vec<(String, _)> = ["json", "txt"]
        .map(|f| (f.to_string(), root.join(format!("several/chat.{f}"))))
        .into();
    let files = hub
        .export_messages_formats(
            &request("wxid_bob", "json"),
            &outs,
            &ApiMediaOptions::default(),
        )
        .await
        .unwrap();
    for file in files {
        assert_eq!(json!(file)["unparsed"], 3);
    }
    let media = ApiMediaOptions {
        enabled: true,
        images: true,
        ..Default::default()
    };
    let got = value(
        hub.export_messages_with_media(
            &request("wxid_bob", "txt"),
            &root.join("m/chat.txt"),
            &media,
        )
        .await,
    );
    assert_eq!(
        (&got["unparsed"], &got["media"]["missing"]),
        (&json!(3), &json!(1)),
        "{got}"
    );
}

#[test]
fn an_export_in_which_everything_is_read_counts_no_losses() {
    let (root, hub) = common::mock_hub("no-losses");
    let got = value(hub.export_messages(&request("wxid_bob", "txt"), &root.join("a.txt")));
    assert_eq!(
        (&got["count"], &got["unparsed"]),
        (&json!(5), &json!(0)),
        "{got}"
    );
    // 选出的发送者之外的消息不计
    let got = value(hub.export_messages(
        &MessageExportRequest {
            sender: Some("wxid_me".into()),
            ..request("wxid_bob", "txt")
        },
        &root.join("b.txt"),
    ));
    assert_eq!(
        (&got["count"], &got["unparsed"]),
        (&json!(2), &json!(0)),
        "{got}"
    );
}

/// 名字取自联系人：联系人读不出来时导出失败，不把名字都写成 wxid。
#[tokio::test]
async fn an_export_whose_names_cannot_be_read_fails() {
    let build = |f: &Fixture| {
        f.session_db(&[session("wxid_bob"), session(ROOM)]);
        f.contact_db(
            &[
                ContactSpec::new("wxid_me", 1, "Me Nick"),
                ContactSpec::new("wxid_bob", 1, "Bob"),
                ContactSpec::new(ROOM, 2, "Room"),
            ],
            &[RoomSpec {
                username: ROOM,
                owner: "wxid_bob",
                members: &[("wxid_me", ""), ("wxid_bob", "Bob in room")],
            }],
        );
        let msgs = || vec![MsgSpec::text(1, "wxid_bob", T0, "hello")];
        f.message_shard(0, &[("wxid_bob", msgs()), (ROOM, msgs())]);
        damage(f, "contact/contact.db");
    };
    let (root, hub, _f) = common::custom_hub("names", build);
    for session in ["wxid_bob", ROOM] {
        for format in FORMATS {
            let out = root.join(format!("{session}.{format}"));
            let what = format!("{session} {format}");
            assert_native(hub.export_messages(&request(session, format), &out), &what);
            assert!(!out.exists(), "{what}");
        }
        let out = root.join("several.txt");
        let outs = [
            ("txt".to_string(), out.clone()),
            ("sql".to_string(), root.join("several.sql")),
        ];
        let several = hub
            .export_messages_formats(&request(session, "txt"), &outs, &ApiMediaOptions::default())
            .await;
        assert_native(several, session);
        assert!(!out.exists(), "{session}");
    }
}

/// 没有联系人数据库的账号照样导出：名字写成 wxid。
#[test]
fn an_account_without_contacts_is_still_exported() {
    let (root, hub, f) = common::custom_hub("no-contacts", |f| {
        chat_with_bob(f, vec![MsgSpec::text(1, "wxid_bob", T0, "hello")]);
    });
    std::fs::remove_file(f.db_storage().join("contact/contact.db")).unwrap();
    let out = root.join("a.txt");
    let got = value(hub.export_messages(&request("wxid_bob", "txt"), &out));
    assert_eq!(got["count"], 1);
    assert!(std::fs::read_to_string(&out).unwrap().contains("wxid_bob"));
}

/// 表情的描述读不出来时，有表情的导出失败；没有表情的、没有表情数据库的照样导出。
#[test]
fn an_export_whose_sticker_captions_cannot_be_read_fails() {
    let md5 = "aabbccddeeff00112233445566778899";
    let sticker = format!("<msg><emoji md5=\"{md5}\"/></msg>");
    let build = |f: &Fixture| {
        f.session_db(&[session("wxid_bob"), session("wxid_eve")]);
        f.contact_db(
            &[
                ContactSpec::new("wxid_bob", 1, "Bob"),
                ContactSpec::new("wxid_eve", 1, "Eve"),
            ],
            &[],
        );
        f.message_shard(
            0,
            &[
                (
                    "wxid_bob",
                    vec![MsgSpec::text(1, "wxid_bob", T0, &sticker).of_type(47)],
                ),
                (
                    "wxid_eve",
                    vec![MsgSpec::text(1, "wxid_eve", T0, "no sticker")],
                ),
            ],
        );
        f.emoticon_db(
            &[EmoticonSpec {
                md5,
                caption: "smile",
                cdn_url: "",
                extern_url: "",
            }],
            &[],
        );
    };
    let (root, hub, f) = common::custom_hub("captions", build);
    let out = root.join("bob.txt");
    hub.export_messages(&request("wxid_bob", "txt"), &out)
        .unwrap();
    assert!(std::fs::read_to_string(&out).unwrap().contains("smile"));

    damage(&f, "emoticon/emoticon.db");
    let out = root.join("damaged.txt");
    assert_native(
        hub.export_messages(&request("wxid_bob", "txt"), &out),
        "captions",
    );
    assert!(!out.exists());
    hub.export_messages(&request("wxid_eve", "txt"), &root.join("eve.txt"))
        .unwrap();

    std::fs::remove_file(f.db_storage().join("emoticon/emoticon.db")).unwrap();
    hub.export_messages(&request("wxid_bob", "txt"), &out)
        .unwrap();
}

/// 消息的一页读不出来时导出失败，不留下只写了前面几页的文件和临时文件；原有的文件保持不变（#1605）。
#[test]
fn an_export_that_cannot_read_a_page_leaves_the_file_as_it_was() {
    let (root, hub, f) = common::custom_hub("page", |f| {
        let text = |i| match i {
            // 最后一条的内容占文件末尾的几百页，都是它的溢出页
            9000 => "x".repeat(1 << 20),
            _ => "x".repeat(500),
        };
        chat_with_bob(
            f,
            (1..=9000)
                .map(|i| MsgSpec::text(i, "wxid_bob", T0 + i, &text(i)))
                .collect(),
        );
    });
    // 只弄坏最后一条的内容：取键、读前面的几页消息都照常，写出一部分之后才失败
    let path = f.db_storage().join("message/message_0.db");
    let mut bytes = std::fs::read(&path).unwrap();
    let page = weflow_native::sqlcipher::PAGE_SIZE;
    let pages = bytes.len() / page;
    for n in pages - 150..pages - 100 {
        bytes[n * page + 100] ^= 0xff;
    }
    std::fs::write(&path, bytes).unwrap();
    for format in FORMATS {
        let dir = root.join(format);
        std::fs::create_dir(&dir).unwrap();
        let out = dir.join("chat.out");
        let failed = || {
            assert_native(
                hub.export_messages(&request("wxid_bob", format), &out),
                format,
            );
        };
        failed();
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "{format}");
        std::fs::write(&out, b"an earlier export").unwrap();
        failed();
        assert_eq!(
            std::fs::read(&out).unwrap(),
            b"an earlier export",
            "{format}"
        );
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "{format}");
    }
}

/// 列不出消息库时报告这一点，而不是说会话没有消息。
#[test]
fn an_export_that_cannot_list_the_message_databases_says_so() {
    let (root, hub, f) = common::custom_hub("unlisted", |f| {
        chat_with_bob(f, vec![MsgSpec::text(1, "wxid_bob", T0, "hello")]);
    });
    let folder = f.db_storage().join("message");
    std::fs::remove_dir_all(&folder).unwrap();
    std::fs::write(&folder, b"not a folder").unwrap();
    let got = hub.export_messages(&request("wxid_bob", "txt"), &root.join("a.txt"));
    assert_native(got, "unlisted");
}

/// 时间不对的消息也写出：不限时间的导出写出会话的每一条消息。
#[test]
fn messages_without_a_usable_time_are_exported() {
    let (root, hub, _f) = common::custom_hub("no-time", |f| {
        chat_with_bob(
            f,
            vec![
                MsgSpec::text(1, "wxid_bob", T0, "timed"),
                MsgSpec::text(2, "wxid_bob", -5, "untimed").with_sort_seq(0),
            ],
        );
    });
    // 第二次导出时这张表的键从行读取
    for n in 0..2 {
        let out = root.join(format!("{n}.txt"));
        let got = value(hub.export_messages(&request("wxid_bob", "txt"), &out));
        assert_eq!(got["count"], 2, "{n}: {got}");
        assert!(std::fs::read_to_string(&out).unwrap().contains("untimed"));
    }
}

/// Excel 的单元格放不下的文字截断，截断了几条写在结果里。
#[test]
fn texts_cut_to_fit_a_cell_are_counted() {
    let (root, hub, _f) = common::custom_hub("cut", |f| {
        chat_with_bob(
            f,
            vec![
                MsgSpec::text(1, "wxid_bob", T0, &"字".repeat(32_001)),
                MsgSpec::text(2, "wxid_bob", T0 + 1, &"字".repeat(32_000)),
            ],
        );
    });
    let got = value(hub.export_messages(&request("wxid_bob", "excel"), &root.join("a.xlsx")));
    assert_eq!(
        (&got["count"], &got["truncated"]),
        (&json!(2), &json!(1)),
        "{got}"
    );
    // 别的格式不截断
    let got = value(hub.export_messages(&request("wxid_bob", "txt"), &root.join("a.txt")));
    assert_eq!(got["truncated"], Value::Null, "{got}");
}

/// WeClone 不写引用回复：有几条没写在结果里。
#[test]
fn replies_that_weclone_leaves_out_are_counted() {
    let reply = "<msg><appmsg><title>yes</title><type>57</type><refermsg><type>1</type>\
                 <displayname>Me</displayname><content>hello</content><svrid>1</svrid></refermsg></appmsg></msg>";
    let (root, hub, _f) = common::custom_hub("weclone", |f| {
        chat_with_bob(
            f,
            vec![
                MsgSpec::text(1, "wxid_bob", T0, "hello"),
                MsgSpec::text(2, "wxid_bob", T0 + 1, reply).of_type((57 << 32) | 49),
            ],
        );
    });
    let out = root.join("a.csv");
    let got = value(hub.export_messages(&request("wxid_bob", "weclone"), &out));
    assert_eq!(
        (&got["count"], &got["leftOut"]),
        (&json!(2), &json!(1)),
        "{got}"
    );
    assert_eq!(
        std::fs::read_to_string(&out).unwrap().lines().count(),
        2,
        "header and one row"
    );
}

// ── 媒体 ──

const MD5: &str = "aabbccddeeff00112233445566778899";

/// 与 `wxid_bob` 的私聊里有一条语音（SILK 数据在 `media_0.db` 中）和一个文件（在磁盘上）的账号。
fn media_account(tag: &str) -> (TestDir, ServiceHub, Fixture) {
    let file =
        "<msg><appmsg><title>report.pdf</title><type>6</type><appattach><totallen>4</totallen>\
                <fileext>pdf</fileext></appattach></appmsg></msg>";
    let (root, hub, f) = common::custom_hub(tag, |f| {
        chat_with_bob(
            f,
            vec![
                MsgSpec::text(1, "wxid_bob", T0, "hello"),
                MsgSpec::text(
                    4,
                    "wxid_me",
                    T0 + 200,
                    "<msg><voicemsg voicelength=\"1000\"/></msg>",
                )
                .of_type(34),
                MsgSpec::text(5, "wxid_bob", T0 + 300, file).of_type((6 << 32) | 49),
            ],
        );
        f.media_db(
            0,
            &[VoiceSpec {
                chat: "wxid_bob",
                create_time: T0 + 200,
                local_id: 4,
                svr_id: 1004,
                data: weflow_silk::testenc::encode_tone(24000),
                index: "0",
            }],
        );
    });
    let month = weflow_core::image::year_month_from_create_time(Some(T0 + 300));
    let files = f.account_dir.join("msg/file").join(month);
    std::fs::create_dir_all(&files).unwrap();
    std::fs::write(files.join("report.pdf"), b"%PDF").unwrap();
    (root, hub, f)
}

fn voices_and_files() -> ApiMediaOptions {
    ApiMediaOptions {
        enabled: true,
        voices: true,
        files: true,
        ..Default::default()
    }
}

#[tokio::test]
async fn media_that_cannot_be_written_fails_the_export() {
    let (root, hub, _f) = media_account("media-write");
    let req = request("wxid_bob", "txt");
    let got = value(
        hub.export_messages_with_media(&req, &root.join("ok/chat.txt"), &voices_and_files())
            .await,
    );
    assert_eq!(
        (&got["media"]["exported"], &got["media"]["missing"]),
        (&json!(2), &json!(0)),
        "{got}"
    );

    // 媒体文件夹的位置上是一个文件：语音（多个线程）和文件（逐个）都写不进去
    for (name, voices) in [("voices", true), ("files", false)] {
        let dir = root.join(name);
        std::fs::create_dir_all(dir.join("media/chat")).unwrap();
        std::fs::write(dir.join("media/chat").join(name), b"").unwrap();
        let media = ApiMediaOptions {
            enabled: true,
            voices,
            files: !voices,
            ..Default::default()
        };
        let out = dir.join("chat.txt");
        let got = hub.export_messages_with_media(&req, &out, &media).await;
        assert_not_written(got, &dir.join("media").join("chat").join(name));
        assert!(!out.exists(), "{name}");

        let dir = root.join(format!("media-{name}"));
        std::fs::create_dir_all(dir.join("wxid_bob")).unwrap();
        std::fs::write(dir.join("wxid_bob").join(name), b"").unwrap();
        let kind = name.trim_end_matches('s');
        let got = hub
            .export_media(Some("wxid_bob"), &dir, kind, None, None)
            .await;
        assert_not_written(got, &dir.join("wxid_bob").join(name));
    }
}

/// 语音在数据库里：数据库读不出来时导出失败，不当作语音不在本机。
#[tokio::test]
async fn voices_that_cannot_be_read_fail_the_export() {
    let (root, hub, f) = media_account("voice-read");
    damage(&f, "message/media_0.db");
    let req = request("wxid_bob", "txt");
    let out = root.join("chat.txt");
    let got = hub
        .export_messages_with_media(&req, &out, &voices_and_files())
        .await;
    assert_native(got, "export messages");
    let got = hub
        .export_media(Some("wxid_bob"), &root.join("media"), "voice", None, None)
        .await;
    assert_native(got, "export media");
}

/// 语音和文件不在本机时计入缺失，导出照样完成；没有媒体数据库时也一样。
#[tokio::test]
async fn media_that_is_not_on_this_computer_is_counted() {
    let (root, hub, f) = media_account("media-missing");
    std::fs::remove_file(f.db_storage().join("message/media_0.db")).unwrap();
    std::fs::remove_dir_all(f.account_dir.join("msg/file")).unwrap();
    let got = value(
        hub.export_messages_with_media(
            &request("wxid_bob", "txt"),
            &root.join("chat.txt"),
            &voices_and_files(),
        )
        .await,
    );
    assert_eq!(
        (&got["media"]["exported"], &got["media"]["missing"]),
        (&json!(0), &json!(2)),
        "{got}"
    );
    let got = value(
        hub.export_media(None, &root.join("media"), "all", None, None)
            .await,
    );
    assert_eq!(
        (&got["found"], &got["missing"]),
        (&json!(2), &json!(2)),
        "{got}"
    );
}

/// 读不出会话的消息时，`export media` 失败，而不是说没有媒体。
#[tokio::test]
async fn export_media_fails_when_the_messages_cannot_be_read() {
    let (root, hub, f) = media_account("media-messages");
    damage(&f, "message/message_0.db");
    let got = hub
        .export_media(Some("wxid_bob"), &root.join("media"), "all", None, None)
        .await;
    assert_native(got, "export media");
}

/// 要导出全部会话的媒体时，会话列表用到的联系人读不出来就失败：企业微信和公众号的会话由联系人得出。
#[tokio::test]
async fn export_media_of_every_session_fails_when_the_contacts_cannot_be_read() {
    let (root, hub, f) = media_account("media-sessions");
    damage(&f, "contact/contact.db");
    let got = hub
        .export_media(None, &root.join("media"), "all", None, None)
        .await;
    assert_native(got, "export media");
}

#[tokio::test]
async fn avatars_are_counted_and_fail_the_export_when_they_cannot_be_kept() {
    let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";
    let (root, hub, f) = common::custom_hub("avatar-count", |f| {
        chat_with_bob(
            f,
            vec![
                MsgSpec::text(1, "wxid_bob", T0, "hello"),
                MsgSpec::text(2, "wxid_me", T0 + 1, "hi"),
            ],
        );
        f.head_image_db(&[("wxid_bob", png)]);
    });
    let media = ApiMediaOptions {
        enabled: true,
        avatars: Some(AvatarSource::Local),
        ..Default::default()
    };
    let req = request("wxid_bob", "html");
    let got = value(
        hub.export_messages_with_media(&req, &root.join("ok/chat.html"), &media)
            .await,
    );
    assert_eq!(
        got["media"]["avatars"],
        json!({ "requested": 2, "exported": 1, "missing": 1 }),
        "{got}"
    );
    // 不带头像时没有这一项
    let got = value(
        hub.export_messages_with_media(&req, &root.join("plain/chat.html"), &voices_and_files())
            .await,
    );
    assert_eq!(got["media"]["avatars"], Value::Null, "{got}");

    // 头像的文件夹建不出来
    let dir = root.join("blocked");
    std::fs::create_dir_all(dir.join("media/chat")).unwrap();
    std::fs::write(dir.join("media/chat/avatars"), b"").unwrap();
    let got = hub
        .export_messages_with_media(&req, &dir.join("chat.html"), &media)
        .await;
    assert_not_written(got, &dir.join("media").join("chat").join("avatars"));
    // 头像写不进去：它的位置上是一个文件夹
    let name = std::fs::read_dir(root.join("ok/media/chat/avatars"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .file_name();
    let dir = root.join("taken");
    let taken = dir.join("media").join("chat").join("avatars").join(name);
    std::fs::create_dir_all(&taken).unwrap();
    let got = hub
        .export_messages_with_media(&req, &dir.join("chat.html"), &media)
        .await;
    assert_not_written(got, &taken);

    damage(&f, "head_image/head_image.db");
    let got = hub
        .export_messages_with_media(&req, &root.join("chat.html"), &media)
        .await;
    assert_native(got, "avatars");
}

// ── 朋友圈 ──

fn post(tid: i64, user: &str) -> SnsPostSpec<'_> {
    SnsPostSpec {
        tid,
        user,
        create_time: T0 + tid,
        desc: "hello",
        kind: 1,
        media: 0,
        likes: &[("wxid_eve", "Eve")],
        extra: "",
    }
}

fn moments(root: &Path, format: &str, export_media: bool) -> SnsExportOptions {
    SnsExportOptions {
        output_dir: root.join(format!("moments-{format}-{export_media}")),
        format: format.into(),
        export_media,
        ..Default::default()
    }
}

#[tokio::test]
async fn moments_that_cannot_be_read_are_written_and_counted() {
    let (root, hub, _f) = common::custom_hub("moments-unreadable", |f| {
        f.session_db(&[session("wxid_bob")]);
        f.contact_db(&[ContactSpec::new("wxid_bob", 1, "Bob")], &[]);
        let whole = post(1, "wxid_bob").xml();
        f.sns_db_rows(&[
            (1, "wxid_bob", whole.clone()),
            (2, "wxid_bob", "not a post".into()),
            (3, "wxid_bob", whole[..whole.len() / 2].to_string()),
        ]);
    });
    for format in ["json", "html", "arkmejson"] {
        let got = value(
            hub.sns_export_timeline(&moments(&root, format, false))
                .await,
        );
        assert_eq!(
            (&got["postCount"], &got["unparsed"]),
            (&json!(3), &json!(2)),
            "{format}: {got}"
        );
    }
}

#[tokio::test]
async fn moments_media_that_cannot_be_fetched_is_counted() {
    let (base, _seen) = common::http::serve(vec![]);
    let (root, hub, _f) = common::custom_hub("moments-media", |f| {
        f.session_db(&[session("wxid_bob")]);
        f.contact_db(
            &[ContactSpec {
                avatar: "http://127.0.0.1:9/avatar",
                ..ContactSpec::new("wxid_bob", 1, "Bob")
            }],
            &[],
        );
        let xml = SnsPostSpec {
            media: 2,
            ..post(1, "wxid_bob")
        }
        .xml();
        let at = |n: usize| format!("{base}/gone/{n}");
        let urls: Vec<String> = xml
            .split("http")
            .enumerate()
            .map(|(n, part)| match part.split_once('<') {
                Some((_, rest)) if n > 0 => format!("{}<{rest}", at(n)),
                _ => part.to_string(),
            })
            .collect();
        f.sns_db_rows(&[(1, "wxid_bob", urls.concat())]);
    });
    let got = value(hub.sns_export_timeline(&moments(&root, "json", true)).await);
    assert_eq!(
        (&got["mediaCount"], &got["mediaMissing"]),
        (&json!(0), &json!(2)),
        "{got}"
    );
    // 不带媒体时没有这一项；页面的头像另外计数
    let got = value(
        hub.sns_export_timeline(&moments(&root, "json", false))
            .await,
    );
    assert_eq!(
        (&got["mediaMissing"], &got["avatars"]),
        (&Value::Null, &Value::Null),
        "{got}"
    );
    let got = value(
        hub.sns_export_timeline(&moments(&root, "html", false))
            .await,
    );
    assert_eq!(
        got["avatars"],
        json!({ "requested": 1, "exported": 0, "missing": 1 }),
        "{got}"
    );
}

/// 作者和点赞的人的名字读不出来时，朋友圈的导出失败。
#[tokio::test]
async fn a_moments_export_whose_names_cannot_be_read_fails() {
    let (root, hub, _f) = common::custom_hub("moments-names", |f| {
        f.session_db(&[session("wxid_bob")]);
        f.contact_db(&[ContactSpec::new("wxid_bob", 1, "Bob")], &[]);
        f.sns_db(&[post(1, "wxid_bob")]);
        damage(f, "contact/contact.db");
    });
    for format in ["json", "html", "arkmejson"] {
        let options = moments(&root, format, false);
        assert_native(hub.sns_export_timeline(&options).await, format);
        let written = std::fs::read_dir(&options.output_dir)
            .into_iter()
            .flatten()
            .count();
        assert_eq!(written, 0, "{format}");
    }
}

// ── 群、列表和足迹 ──

fn room_account(tag: &str, damaged: bool) -> (TestDir, ServiceHub, Fixture) {
    common::custom_hub(tag, |f| {
        f.session_db(&[session(ROOM), session("wxid_bob")]);
        f.contact_db(
            &[
                ContactSpec::new("wxid_me", 1, "Me Nick"),
                ContactSpec::new("wxid_bob", 1, "Bob"),
                ContactSpec {
                    remark: "Our room",
                    ..ContactSpec::new(ROOM, 2, "Room")
                },
            ],
            &[RoomSpec {
                username: ROOM,
                owner: "wxid_bob",
                members: &[("wxid_me", ""), ("wxid_bob", "Bob in room")],
            }],
        );
        let in_room = |id: i64, text: &str| {
            MsgSpec::text(id, "wxid_bob", T0 + id, &format!("wxid_bob:\n{text}"))
        };
        f.message_shard(
            0,
            &[
                (
                    ROOM,
                    vec![
                        in_room(1, "hello"),
                        in_room(2, "words").of_type(3),
                        in_room(3, &"字".repeat(32_001)),
                    ],
                ),
                (
                    "wxid_bob",
                    vec![
                        MsgSpec::text(1, "wxid_bob", T0, "hi"),
                        MsgSpec::text(2, "wxid_me", T0 + 1, "hi"),
                    ],
                ),
            ],
        );
        if damaged {
            damage(f, "contact/contact.db");
        }
    })
}

#[test]
fn a_members_messages_count_what_was_not_read_or_did_not_fit() {
    let (root, hub, _f) = room_account("member-losses", false);
    let export = |name: &str| {
        value(hub.group_export_member_messages(ROOM, "wxid_bob", &root.join(name), 0, 0))
    };
    let got = export("bob.csv");
    assert_eq!(
        (&got["count"], &got["unparsed"]),
        (&json!(3), &json!(1)),
        "{got}"
    );
    assert_eq!(got["truncated"], Value::Null, "{got}");
    let got = export("bob.xlsx");
    assert_eq!(
        (&got["count"], &got["truncated"]),
        (&json!(3), &json!(1)),
        "{got}"
    );
    let got = value(hub.group_export_members(ROOM, &root.join("members.xlsx")));
    assert_eq!(
        (&got["count"], &got["truncated"]),
        (&json!(2), &json!(0)),
        "{got}"
    );
}

#[test]
fn group_lists_and_footprints_fail_when_the_contacts_cannot_be_read() {
    let (root, hub, _f) = room_account("contact-read", true);
    let out = root.join("bob.csv");
    let got = hub.group_export_member_messages(ROOM, "wxid_bob", &out, 0, 0);
    assert_native(got, "member messages");
    assert!(!out.exists());
    let out = root.join("members.csv");
    assert_native(hub.group_export_members(ROOM, &out), "members");
    assert!(!out.exists());
    assert_native(hub.sessions_with_names(), "sessions");
    assert_native(hub.contacts(), "contacts");
    assert_native(hub.chat_contacts_parsed(), "parsed contacts");
    let data = hub.footprint(0, 0).unwrap();
    assert_native(hub.footprint_timeline(&data), "footprint");
}

/// 没有联系人数据库时，会话列表、足迹和成员的消息照样导出，名字写成 ID。
#[test]
fn lists_of_an_account_without_contacts_are_still_exported() {
    let (root, hub, f) = room_account("no-contact-lists", false);
    std::fs::remove_file(f.db_storage().join("contact/contact.db")).unwrap();
    let list = hub.sessions_with_names().unwrap();
    assert_eq!(list.as_array().unwrap().len(), 2);
    let data = hub.footprint(0, 0).unwrap();
    hub.footprint_timeline(&data).unwrap();
    let got =
        value(hub.group_export_member_messages(ROOM, "wxid_bob", &root.join("bob.csv"), 0, 0));
    assert_eq!(got["count"], 3);
}

// ── 报告 ──

/// 会话列表、联系人或消息读不出来时，报告失败，不给出少算的数。
#[test]
fn reports_fail_when_what_they_count_cannot_be_read() {
    let build = |f: &Fixture| {
        let all: Vec<(&str, i64)> = vec![("wxid_bob", 1), ("wxid_me", 2)];
        f.session_db(&[session("wxid_bob")]);
        f.contact_db(&[ContactSpec::new("wxid_bob", 1, "Bob")], &[]);
        let emoji = format!("<msg><emoji md5=\"{MD5}\"/></msg>");
        let mut msgs: Vec<MsgSpec> = Vec::new();
        for day in 0..40 {
            for (sender, n) in &all {
                let id = day * 10 + n;
                msgs.push(MsgSpec::text(id, sender, T0 + id, "hello"));
            }
        }
        msgs.push(MsgSpec::text(1000, "wxid_bob", T0 + 5000, &emoji).of_type(47));
        f.message_shard(0, &[("wxid_bob", msgs)]);
    };
    let (_root, hub, _f) = common::custom_hub("report-ok", build);
    hub.report_annual(0).unwrap();
    hub.report_dual("wxid_bob", 0, &[]).unwrap();
    hub.report_available_years().unwrap();

    for rel in [
        "session/session.db",
        "message/message_0.db",
        "contact/contact.db",
    ] {
        let (_root, hub, f) = common::custom_hub("report-damaged", build);
        damage(&f, rel);
        assert_native(hub.report_annual(0), &format!("annual, {rel}"));
        if rel != "session/session.db" {
            assert_native(hub.report_dual("wxid_bob", 0, &[]), &format!("dual, {rel}"));
        }
        if rel != "contact/contact.db" {
            assert_native(hub.report_available_years(), &format!("years, {rel}"));
        }
    }
}
