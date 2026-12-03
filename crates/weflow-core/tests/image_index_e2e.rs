//! 微信的媒体索引（`hardlink.db`）读不出来时的图片（#1584）：只有索引知道的图片这一次显示为不在本机，
//! 下一次重新读索引；带图片的导出失败，按文件名找得到的照样导出。
#![expect(clippy::unwrap_used, reason = "测试辅助函数用 panic 让测试失败")]

mod common;

use std::path::{Path, PathBuf};

use md5::{Digest, Md5};
use serde_json::{json, Value};
use weflow_core::api::ApiMediaOptions;
use weflow_core::error::AppResult;
use weflow_core::export_msg::names::DisplayPref;
use weflow_core::services::{ImagePayload, ImageVariant, MessageExportRequest, ServiceHub};
use weflow_native::fixture::{Fixture, HardlinkSpec, MsgSpec, SessionSpec, TestDir, DAY, T0};

const INDEX: &str = "hardlink/hardlink.db";
/// 索引指向的文件所在的月份文件夹，没有消息是这个月发的。
const ELSEWHERE: &str = "2020-01";
const XOR: u8 = 0x5a;

fn md5_hex(text: &str) -> String {
    Md5::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// 由 `seed` 生成的替身 JPEG：SOI 和 APP0 标记、若干字节、EOI。
fn jpeg(seed: u8) -> Vec<u8> {
    let body = (0..500u16).map(|i| i.to_le_bytes()[0].wrapping_mul(7).wrapping_add(seed) | 1);
    [0xFF, 0xD8, 0xFF, 0xE0]
        .into_iter()
        .chain(body)
        .chain([0xFF, 0xD9])
        .collect()
}

/// 与 `wxid_bob` 的私聊，每条消息是一张图片。
struct World {
    hub: ServiceHub,
    fixture: Fixture,
    root: TestDir,
}

impl World {
    /// 消息依次显示 `md5s` 的图片，相隔一秒。
    fn new(tag: &str, md5s: &[&str]) -> Self {
        let messages = (0..).zip(md5s).map(|(i, md5)| (T0 + i, *md5)).collect();
        Self::with_messages(tag, messages)
    }

    /// 消息为 `messages`（发送时间，图片的 md5）。
    fn with_messages(tag: &str, messages: Vec<(i64, &str)>) -> Self {
        let (root, hub, fixture) = common::custom_hub_with(
            tag,
            |f| {
                f.session_db(&[SessionSpec {
                    username: "wxid_bob",
                    last_timestamp: T0,
                    last_msg_type: 3,
                    ..Default::default()
                }]);
                let messages = (1..)
                    .zip(messages)
                    .map(|(id, (at, md5))| {
                        let xml = format!("<msg><img md5=\"{md5}\"/></msg>");
                        MsgSpec::text(id, "wxid_bob", at, &xml).of_type(3)
                    })
                    .collect();
                f.message_shard(0, &[("wxid_bob", messages)]);
            },
            |p| p.image_xor_key = Some(XOR.into()),
        );
        Self { hub, fixture, root }
    }

    /// 会话在月份 `month` 的 `Img` 文件夹。
    fn folder(&self, month: &str) -> PathBuf {
        let dir = self
            .fixture
            .account_dir
            .join("msg/attach")
            .join(md5_hex("wxid_bob"))
            .join(month)
            .join("Img");
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// 消息发送的月份的文件夹，图片先在这里按文件名查找。
    fn sent(&self) -> PathBuf {
        self.folder(&weflow_core::image::year_month_from_create_time(Some(T0)))
    }

    /// 写出索引，每个 md5 的文件是 [`ELSEWHERE`] 中的 `<md5><版本>.dat`，内容为 `image`。
    fn index(&self, files: &[(&str, &str, &[u8])]) {
        let talker = md5_hex("wxid_bob");
        let names: Vec<String> = files
            .iter()
            .map(|(md5, rendition, image)| {
                let name = format!("{md5}{rendition}.dat");
                put(&self.folder(ELSEWHERE).join(&name), image);
                name
            })
            .collect();
        let rows: Vec<HardlinkSpec<'_>> = files
            .iter()
            .zip(&names)
            .map(|((md5, _, _), name)| HardlinkSpec::image(md5, name, &talker, ELSEWHERE))
            .collect();
        self.fixture.hardlink_db(&rows);
    }

    /// 弄坏索引，返回恢复它的函数；文件的大小和修改时间始终不变。
    fn damage_index(&self) -> impl Fn() {
        let path = self.fixture.db_storage().join(INDEX);
        let whole = std::fs::read(&path).unwrap();
        let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
        let keep_time = move |path: &Path| {
            let file = std::fs::File::options().write(true).open(path).unwrap();
            file.set_modified(modified).unwrap();
        };
        common::damage(&self.fixture, INDEX);
        keep_time(&path);
        move || {
            std::fs::write(&path, &whole).unwrap();
            keep_time(&path);
        }
    }

    async fn export_media(&self, name: &str) -> AppResult<Value> {
        let out = self.root.join(name);
        let done = self
            .hub
            .export_media(Some("wxid_bob"), &out, "image", None, None)
            .await?;
        Ok(json!(done))
    }

    async fn export_messages(&self, name: &str) -> AppResult<Value> {
        let request = MessageExportRequest {
            session_id: "wxid_bob".into(),
            format: "json".into(),
            start: None,
            end: None,
            sender: None,
            display_pref: DisplayPref::Remark,
            excel_compact: false,
        };
        let media = ApiMediaOptions {
            enabled: true,
            images: true,
            ..Default::default()
        };
        let out = self.root.join(name).join("chat.json");
        std::fs::create_dir_all(out.parent().unwrap()).unwrap();
        let done = self
            .hub
            .export_messages_with_media(&request, &out, &media)
            .await;
        assert_eq!(done.is_ok(), out.exists(), "a failed export leaves no file");
        Ok(json!(done?))
    }

    /// 两种带图片的导出都导出 `exported` 张，缺 `missing` 张。
    async fn assert_exported(&self, name: &str, exported: usize, missing: usize) {
        let media = self.export_media(&format!("{name}-media")).await.unwrap();
        assert_eq!(
            (&media["exported"], &media["missing"]),
            (&json!(exported), &json!(missing)),
            "{name}: {media}"
        );
        let chat = self.export_messages(name).await.unwrap();
        assert_eq!(
            (&chat["media"]["exported"], &chat["media"]["missing"]),
            (&json!(exported), &json!(missing)),
            "{name}: {chat}"
        );
    }

    /// 两种带图片的导出都因为读不出数据库而失败。
    async fn assert_unread(&self, name: &str) {
        let media = self.export_media(&format!("{name}-media")).await;
        let chat = self.export_messages(name).await;
        for done in [media, chat] {
            let err = done.unwrap_err();
            assert_eq!(err.code, "native_error", "{name}: {}", err.message);
            assert!(
                err.message.contains("hardlink.db"),
                "{name}: {}",
                err.message
            );
        }
    }
}

/// 把 `image` 加密成 `.dat`（整个文件异或的旧格式）写到 `path`。
fn put(path: &Path, image: &[u8]) {
    let dat: Vec<u8> = image.iter().map(|b| b ^ XOR).collect();
    std::fs::write(path, dat).unwrap();
}

fn payload(md5: &str) -> ImagePayload {
    ImagePayload {
        session_id: Some("wxid_bob".into()),
        image_md5: Some(md5.into()),
        create_time: Some(T0),
        prefer_file_path: true,
        ..Default::default()
    }
}

/// 找到的图片的内容；显示为不在本机时为 `None`。
fn shown(hub: &ServiceHub, md5: &str) -> Option<Vec<u8>> {
    let found = hub.image_decrypt(&payload(md5));
    if found.local_path.is_none() {
        assert_eq!(found.failure_kind, Some("not_found"), "{:?}", found.error);
    }
    Some(std::fs::read(found.local_path?).unwrap())
}

/// 索引读不出来时按文件夹里有的显示，不报错；读不出来这件事和由此选出的较差版本都不记住，
/// 索引恢复后（文件的大小和修改时间不变）用索引给出的。
#[test]
fn an_index_that_could_not_be_read_is_read_again() {
    let [linked, thumb, normal] = ["linked", "thumb", "normal"].map(md5_hex);
    let world = World::new("index-again", &[&linked, &thumb, &normal]);
    let (small, middle, large) = (jpeg(1), jpeg(2), jpeg(3));
    put(&world.sent().join(format!("{thumb}_t.dat")), &small);
    put(&world.sent().join(format!("{normal}.dat")), &middle);
    world.index(&[
        (&linked, "", &middle),
        (&thumb, "", &middle),
        (&normal, "_h", &large),
    ]);
    let restore = world.damage_index();

    let hub = &world.hub;
    for _ in 0..2 {
        assert_eq!(shown(hub, &linked), None);
        assert_eq!(shown(hub, &thumb).as_deref(), Some(&*small));
        assert_eq!(shown(hub, &normal).as_deref(), Some(&*middle));
        assert_eq!(
            hub.image_resolve_cache(&payload(&linked)).failure_kind,
            Some("not_found")
        );
        assert!(hub.image_resolve_cache(&payload(&thumb)).is_ok());
        for variant in [ImageVariant::Best, ImageVariant::Normal, ImageVariant::Hd] {
            let err = hub
                .image_variant_for_message("wxid_bob", "1", None, variant)
                .unwrap_err();
            assert_eq!(
                err.details,
                Some(json!({ "failureKind": "not_found" })),
                "{variant:?}: {}",
                err.message
            );
        }
        let info = hub.image_info_for_message("wxid_bob", "1", None).unwrap();
        assert!(!info.thumb && !info.normal && !info.hd);
    }

    restore();
    assert_eq!(shown(hub, &linked).as_deref(), Some(&*middle));
    assert_eq!(shown(hub, &thumb).as_deref(), Some(&*middle));
    assert_eq!(shown(hub, &normal).as_deref(), Some(&*large));
    let info = hub.image_info_for_message("wxid_bob", "3", None).unwrap();
    assert!(info.normal && info.hd);
    let hd = hub
        .image_variant_for_message("wxid_bob", "3", None, ImageVariant::Hd)
        .unwrap();
    assert_eq!(hd, large);
}

/// 有图片只有索引知道时，索引读不出来就不知道它在不在本机，导出失败；按文件名找得到的照样导出。
#[tokio::test]
async fn an_export_whose_image_index_cannot_be_read_fails() {
    let [hd, normal, thumb, linked] = ["hd", "normal", "thumb", "linked"].map(md5_hex);
    let world = World::new("index-export", &[&hd, &normal, &thumb, &linked]);
    for (name, seed) in [
        (format!("{hd}_h.dat"), 1),
        (format!("{normal}.dat"), 2),
        (format!("{thumb}_t.dat"), 3),
    ] {
        put(&world.sent().join(name), &jpeg(seed));
    }
    world.index(&[(&linked, "", &jpeg(4))]);
    let restore = world.damage_index();

    world.assert_unread("damaged").await;
    let in_folder = world.sent().join(format!("{linked}.dat"));
    put(&in_folder, &jpeg(5));
    world.assert_exported("in-folder", 4, 0).await;

    std::fs::remove_file(&in_folder).unwrap();
    world.assert_unread("damaged-again").await;
    restore();
    world.assert_exported("restored", 4, 0).await;
}

/// 文件夹里的文件解不开、索引又读不出来：索引也许另有能用的文件，所以同样失败。
#[tokio::test]
async fn an_unusable_file_does_not_settle_what_an_unread_index_holds() {
    let md5 = md5_hex("unusable");
    let world = World::new("index-unusable", &[&md5]);
    std::fs::write(world.sent().join(format!("{md5}.dat")), b"not an image").unwrap();
    world.index(&[(&md5, "_h", &jpeg(1))]);
    let restore = world.damage_index();
    world.assert_unread("damaged").await;
    restore();
    world.assert_exported("restored", 1, 0).await;
}

/// 两条消息显示同一张图片，只有一条所在月份的文件夹里有文件：索引读不出来时，不论线程先处理哪一条，两条都导出。
#[tokio::test]
async fn a_shared_image_is_exported_without_the_index() {
    let md5 = md5_hex("shared");
    for (round, rendition) in (0..5).flat_map(|round| ["_h", "", "_t"].map(|r| (round, r))) {
        let messages = vec![(T0 - 40 * DAY, md5.as_str()), (T0, &md5)];
        let world = World::with_messages(&format!("index-shared{rendition}-{round}"), messages);
        put(
            &world.sent().join(format!("{md5}{rendition}.dat")),
            &jpeg(1),
        );
        world.index(&[(&md5_hex("another"), "", &jpeg(2))]);
        let _restore = world.damage_index();
        world.assert_exported("damaged", 2, 0).await;
    }
}

/// 账号没有媒体索引、索引里没有图片的表，与读不出来不同：找不到的图片不在本机，计入缺失。
#[tokio::test]
async fn an_account_without_an_image_index_counts_the_missing() {
    let md5 = md5_hex("missing");
    let world = World::new("index-absent", &[&md5]);
    world.assert_exported("no-database", 0, 1).await;
    std::fs::create_dir_all(world.fixture.db_storage().join("hardlink")).unwrap();
    std::fs::copy(
        world.fixture.db_storage().join("session/session.db"),
        world.fixture.db_storage().join(INDEX),
    )
    .unwrap();
    world.assert_exported("no-table", 0, 1).await;
}

/// 没有数据库密钥时读不了索引：只按文件名查找，找不到的显示为不在本机。
#[test]
fn without_a_database_key_images_are_found_by_name() {
    let [named, linked] = ["named", "linked"].map(md5_hex);
    let world = World::new("index-no-key", &[&named, &linked]);
    put(&world.sent().join(format!("{named}.dat")), &jpeg(1));
    world.index(&[(&linked, "", &jpeg(2))]);
    let hub = common::hub_for_account(
        &world.root,
        &world.fixture.account_dir,
        "",
        "wxid_me_ab12",
        |p| {
            p.decrypt_key = None;
            p.image_xor_key = Some(XOR.into());
        },
    );
    assert_eq!(shown(&hub, &named), Some(jpeg(1)));
    assert_eq!(shown(&hub, &linked), None);
    assert_eq!(shown(&world.hub, &linked), Some(jpeg(2)));
}
