//! 在小规模的基准账号（#488）上检查它的生成器：
//!
//! - 同一个种子生成相同的字节，另一个种子生成不同的；
//! - 每条消息都能读回，包括还在 WAL 中的；搜索索引收录 WAL 之前的每条文字消息和 app 消息；
//! - 公众号有消息，「微信支付」有通知；
//! - 回复引用的 XML 只转义一次，聊天记录的条目在 ChatLab 导出中一个不少；
//! - 聊天窗口与 Arkme 导出给每条 app 消息的种类相同；
//! - profile 列出的每种消息都认得出来，`db check` 没有列出不认识的内容；
//! - 图片都能解密，WXGF 图片能解码；
//! - profile（#605）写进文件再读回与原来相同，生成器用不了的 profile 被拒绝。
#![expect(clippy::unwrap_used, reason = "测试代码用 panic 让测试失败")]
mod common;

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use serde_json::Value;
use weflow_core::decrypt::{decrypt_dat, parse_aes_key};
use weflow_core::export_msg::names::DisplayPref;
use weflow_core::services::MessageExportRequest;
use weflow_native::db::hex;
use weflow_native::fixture::bench::{self, BenchSpec, Profile};
use weflow_native::sqlcipher::testutil::KEY;

fn small(seed: u64) -> BenchSpec {
    BenchSpec {
        seed,
        group_messages: 3000,
        conversations: 12,
        shards: 3,
        media: true,
        profile: Profile::default(),
    }
}

/// `dir` 下每个文件的内容，以相对于 `dir` 的路径为键。
fn files(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(base, &path, out);
            } else {
                out.insert(
                    path.strip_prefix(base).unwrap().to_path_buf(),
                    std::fs::read(&path).unwrap(),
                );
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out);
    out
}

#[test]
fn a_seed_gives_the_same_bytes_and_another_seed_other_ones() {
    let root = common::temp_dir("bench-seed");
    let a = bench::build(&root.join("a"), &small(7)).unwrap();
    let b = bench::build(&root.join("b"), &small(7)).unwrap();
    assert_eq!(a, b);
    let (fa, fb) = (files(&root.join("a")), files(&root.join("b")));
    assert!(fa.len() > 100, "{} files", fa.len());
    assert!(fa == fb, "the same seed wrote different files");
    // 每个数据库有各自的 salt，所以每打开一个库就派生一次页密钥（#1127）
    let dbs: Vec<&[u8]> = fa
        .iter()
        .filter(|(path, _)| path.extension().is_some_and(|e| e == "db"))
        .map(|(_, bytes)| &bytes[..16])
        .collect();
    assert!(dbs.len() > 5, "{} databases", dbs.len());
    assert_eq!(dbs.iter().collect::<HashSet<_>>().len(), dbs.len());

    let c = bench::build(&root.join("c"), &small(8)).unwrap();
    assert_ne!(a["conversations"], c["conversations"]);
    let db = Path::new(bench::ACCOUNT_DIR).join("db_storage/message/message_1.db");
    assert_ne!(fa[&db], files(&root.join("c"))[&db]);
}

#[test]
fn a_profile_read_back_from_its_file_is_the_same_and_builds_the_same_account() {
    let root = common::temp_dir("bench-profile");
    let mut profile = Profile::default();
    // 校准出的 profile 由打印出来很长的小数组成，用 1/3 这样的值检查读回后不变
    profile.text.with_emoji = 1.0 / 3.0;
    profile.groups.speaker_s = 4.0 / 7.0 + 3.0;
    let file = root.join("profile.json");
    std::fs::write(&file, serde_json::to_vec_pretty(&profile).unwrap()).unwrap();
    let read = Profile::load(&file).unwrap();
    assert_eq!(read.hash().unwrap(), profile.hash().unwrap());
    assert_ne!(read.hash().unwrap(), Profile::default().hash().unwrap());

    let spec = |profile: Profile| BenchSpec {
        profile,
        media: false,
        ..small(3)
    };
    let a = bench::build(&root.join("a"), &spec(profile)).unwrap();
    let b = bench::build(&root.join("b"), &spec(read)).unwrap();
    assert_eq!(a, b);
    assert_eq!(a["profile"]["hash"], b["profile"]["hash"]);
    let c = bench::build(&root.join("c"), &spec(Profile::default())).unwrap();
    assert_ne!(a["profile"]["hash"], c["profile"]["hash"]);
}

#[test]
fn a_profile_the_generator_cannot_use_is_refused() {
    let root = common::temp_dir("bench-profile-bad");
    assert!(Profile::default().check().is_ok());
    let mut bad = Profile::default();
    bad.messages.sent_in_group = 1.5;
    assert!(bad.check().is_err());
    let mut bad = Profile::default();
    bad.time.hours = [0.0; 24];
    assert!(bad.check().is_err());
    let mut bad = Profile::default();
    bad.groups.big_speakers = bad.groups.big_members + 1;
    assert!(bad.check().is_err());
    let file = root.join("bad.json");
    std::fs::write(&file, serde_json::to_vec(&bad).unwrap()).unwrap();
    assert!(Profile::load(&file).is_err());
    assert!(bench::build(
        &root.join("a"),
        &BenchSpec {
            profile: bad,
            media: false,
            ..small(3)
        }
    )
    .is_err());
}

#[test]
fn every_message_is_read_back_with_the_ones_in_the_wal() {
    let root = common::temp_dir("bench-read");
    let data = root.join("data");
    let made = bench::build(&data, &small(3)).unwrap();
    assert!(made["messages_in_wal"].as_u64().unwrap() > 0);
    let hub = common::hub_for_account(
        &root,
        &bench::account_dir(&data),
        &hex(&KEY),
        bench::ACCOUNT_DIR,
        |_| {},
    );

    let conversations: Vec<&Value> = made["conversations"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["messages"].as_u64().unwrap() > 0)
        .collect();
    let names: Vec<String> = conversations
        .iter()
        .map(|c| c["username"].as_str().unwrap().to_string())
        .collect();
    let counts = hub.chat_counts(&names).unwrap();
    for c in &conversations {
        let name = c["username"].as_str().unwrap();
        assert_eq!(
            counts[name],
            c["messages"].as_i64().unwrap(),
            "{} {name}",
            c["kind"]
        );
    }

    // 最大的群分布在几个数据库中，它最新的消息在 WAL 中
    let big = conversations[0];
    let in_shards = big["per_shard"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|n| n.as_u64().unwrap() > 0)
        .count();
    assert!(in_shards > 1);
    assert!(big["in_wal"].as_u64().unwrap() > 0);
    // 逐页读完：每条消息恰好出现一次
    let session = big["username"].as_str().unwrap();
    let (mut seen, mut before) = (HashSet::new(), None::<String>);
    loop {
        // 与不带 `--parsed` 的 `chat messages` 回答的一样
        let page = serde_json::json!(hub
            .message_page_rows(session, 500, 0, before.as_deref(), None)
            .unwrap()
            .into_iter()
            .map(weflow_core::contract::MessageRow::from)
            .collect::<Vec<_>>());
        let rows = page.as_array().unwrap();
        let Some(tail) = rows.last() else { break };
        for r in rows {
            seen.insert(r["_cursor"].as_str().unwrap().to_string());
        }
        before = tail["_cursor"].as_str().map(String::from);
    }
    assert_eq!(seen.len() as u64, big["messages"].as_u64().unwrap());
}

#[test]
fn the_official_accounts_have_messages_and_wechat_pay_its_notices() {
    let root = common::temp_dir("bench-official");
    let data = root.join("data");
    let made = bench::build(
        &data,
        &BenchSpec {
            media: false,
            ..small(4)
        },
    )
    .unwrap();
    let hub = common::hub_for_account(
        &root,
        &bench::account_dir(&data),
        &hex(&KEY),
        bench::ACCOUNT_DIR,
        |_| {},
    );
    let official: Vec<&Value> = made["conversations"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["kind"] == "official")
        .collect();
    let listed = hub.biz_accounts().unwrap()["accounts"]
        .as_array()
        .unwrap()
        .len();
    assert_eq!(listed, official.len());
    for c in &official {
        let name = c["username"].as_str().unwrap();
        let read = hub.biz_messages(name, 0, 0).unwrap().messages.len();
        assert!(read > 0, "{name}");
        assert_eq!(read as u64, c["messages"].as_u64().unwrap(), "{name}");
    }
    let pay = hub.biz_pay_records(0, 0).unwrap().records;
    assert!(!pay.is_empty());
    assert!(pay.iter().any(|r| r.method.is_some() && r.status.is_some()));
    assert!(pay.iter().any(|r| r.method.is_none()));
}

/// 搜索索引收录每条文字消息和 app 消息，包括还在 WAL 里的，文字与搜索扫描时从消息推断出的相同：
/// 文字消息是它的文字（别人在群里发的去掉开头的发送者），app 消息是它的标题（#1547）。期望的文字由
/// [`bench::search_index_text`] 算出，不在这里另写一份。
#[test]
fn the_search_index_holds_every_searchable_message() {
    let root = common::temp_dir("bench-index");
    let data = root.join("data");
    let spec = BenchSpec {
        media: false,
        ..small(3)
    };
    let made = bench::build(&data, &spec).unwrap();
    let db = bench::account_dir(&data).join("db_storage");
    let hub = common::hub_for_account(
        &root,
        &bench::account_dir(&data),
        &hex(&KEY),
        bench::ACCOUNT_DIR,
        |_| {},
    );

    // （会话，local_id，sort_seq，类型，文字）
    let mut expected = Vec::new();
    for c in made["conversations"].as_array().unwrap() {
        // 公众号的消息在 `biz_message_0.db` 里，不进索引
        if c["messages"].as_u64().unwrap() == 0 || c["kind"] == "official" {
            continue;
        }
        let session = c["username"].as_str().unwrap();
        let group = session.ends_with("@chatroom");
        for row in hub
            .message_page_rows(session, 100_000, 0, None, None)
            .unwrap()
        {
            let Some(text) = bench::search_index_text(row.local_type, &row.content, group) else {
                continue;
            };
            expected.push((
                session.to_string(),
                row.local_id,
                row.sort_seq.unwrap_or(0),
                row.local_type,
                text,
            ));
        }
    }

    let account = weflow_native::db::Account::new(db, &hex(&KEY)).unwrap();
    let index = account.db_path("message/message_fts.db");
    let tables = account
        .query(
            &index,
            "select name from sqlite_master where sql like 'create virtual table message_fts_v4_%'",
            &[],
        )
        .unwrap();
    let mut held = Vec::new();
    for table in &tables {
        let sql = format!(
            "select u.username as session, f.message_local_id as local_id, f.sort_seq as sort_seq, \
             f.local_type as local_type, f.acontent as text \
             from \"{}\" f join fts_username_v1 u on u.rowid = f.session_id",
            table["name"].as_str().unwrap()
        );
        for r in account.query(&index, &sql, &[]).unwrap() {
            held.push((
                r["session"].as_str().unwrap().to_string(),
                r["local_id"].as_i64().unwrap(),
                r["sort_seq"].as_i64().unwrap(),
                r["local_type"].as_i64().unwrap(),
                r["text"].as_str().unwrap().to_string(),
            ));
        }
    }

    expected.sort();
    held.sort();
    let apps: HashSet<i64> = held
        .iter()
        .filter(|h| h.3 & 0xFFFF_FFFF == 49)
        .map(|h| h.3 >> 32)
        .collect();
    assert!(
        [5, 6, 57].iter().all(|sub| apps.contains(sub)),
        "links, files and replies are all indexed: {apps:?}"
    );
    assert_eq!(held.len(), expected.len());
    for (held, expected) in held.iter().zip(&expected) {
        assert_eq!(held, expected);
    }
}

/// `xml` 中第一个 `<{name}>` 与其后的 `</{name}>` 之间的文字。
fn element<'x>(xml: &'x str, name: &str) -> Option<&'x str> {
    let start = xml.find(&format!("<{name}>"))? + name.len() + 2;
    Some(&xml[start..start + xml[start..].find(&format!("</{name}>"))?])
}

/// 一个会话中各条消息的种类，按时间排序：（发送时间，`localType`，`appMsgKind`）。
fn kinds(messages: &Value) -> Vec<(i64, i64, Option<String>)> {
    let mut out: Vec<_> = messages
        .as_array()
        .unwrap()
        .iter()
        .map(|m| {
            (
                m["createTime"].as_i64().unwrap(),
                m["localType"].as_i64().unwrap(),
                m.get("appMsgKind")
                    .and_then(Value::as_str)
                    .map(str::to_string),
            )
        })
        .collect();
    out.sort();
    out
}

#[test]
fn replies_quote_xml_escaped_once_and_records_keep_every_item() {
    let root = common::temp_dir("bench-quotes");
    let data = root.join("data");
    let made = bench::build(
        &data,
        &BenchSpec {
            group_messages: 12_000,
            media: false,
            ..small(5)
        },
    )
    .unwrap();
    let hub = common::hub_for_account(
        &root,
        &bench::account_dir(&data),
        &hex(&KEY),
        bench::ACCOUNT_DIR,
        |_| {},
    );
    let (mut plain, mut escaped, mut items) = (0, 0, BTreeMap::<String, usize>::new());
    let (mut counts, mut exported) = (Vec::new(), Vec::new());
    for c in made["conversations"].as_array().unwrap() {
        if c["messages"].as_u64().unwrap() == 0 || c["kind"] == "official" {
            continue;
        }
        let session = c["username"].as_str().unwrap();
        let rows = hub
            .message_page_rows(session, 100_000, 0, None, None)
            .unwrap();
        for row in &rows {
            let row = serde_json::json!(weflow_core::contract::MessageRow::from(row.clone()));
            if row["localType"].as_i64().unwrap() & 0xFFFF_FFFF != 49 {
                continue;
            }
            let xml = row["content"].as_str().unwrap();
            match element(xml, "type") {
                Some("57") => {
                    let quoted = element(element(xml, "refermsg").unwrap(), "content").unwrap();
                    assert!(!quoted.contains('<'), "a quote is escaped: {quoted:.80}");
                    if quoted.contains("&lt;msg") {
                        escaped += 1;
                    } else {
                        plain += 1;
                    }
                }
                Some("19" | "24") => {
                    let record = element(xml, "recorditem").unwrap();
                    let count: usize = record
                        .split("<datalist count=\"")
                        .nth(1)
                        .and_then(|s| s.split('"').next())
                        .unwrap()
                        .parse()
                        .unwrap();
                    let ids: HashSet<&str> = record
                        .split(" dataid=\"")
                        .skip(1)
                        .map(|s| s.split('"').next().unwrap())
                        .collect();
                    assert_eq!(ids.len(), count, "every item has a dataid of its own");
                    for kind in record.split("<dataitem datatype=\"").skip(1) {
                        *items.entry(kind[..1].to_string()).or_default() += 1;
                    }
                    // 笔记（24）不是导出会列出条目的聊天记录
                    if element(xml, "type") == Some("19") {
                        counts.push(count);
                    }
                }
                _ => {}
            }
        }
        // 聊天窗口和 Arkme 导出给每条 app 消息的种类相同，回复不论引用的是什么也一样
        let parsed = kinds(&serde_json::json!(hub.parsed_rows(rows, session)));
        let out = root.join(format!("{session}.arkme.json"));
        hub.export_messages(&request(session, "arkme-json"), &out)
            .unwrap();
        let arkme: Value = serde_json::from_slice(&std::fs::read(&out).unwrap()).unwrap();
        let arkme = kinds(&arkme["messages"]);
        assert_eq!(parsed.len(), arkme.len(), "{session}");
        for (p, a) in parsed.iter().zip(&arkme) {
            assert_eq!(p, a, "{session}");
        }
        // ChatLab 导出列出聊天记录的每个条目
        let out = root.join(format!("{session}.chatlab.json"));
        hub.export_messages(&request(session, "chatlab"), &out)
            .unwrap();
        let chatlab: Value = serde_json::from_slice(&std::fs::read(&out).unwrap()).unwrap();
        exported.extend(
            chatlab["messages"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|m| m.get("chatRecords").and_then(Value::as_array).map(Vec::len)),
        );
    }
    // 两种引用的写法都有，比例与真实账号相近（约五分之三写被引用的原文）
    assert!(plain > 0 && escaped > 0, "{plain} plain, {escaped} escaped");
    let share = f64::from(escaped) / f64::from(plain + escaped);
    assert!((0.25..0.55).contains(&share), "{share}");
    // 聊天记录里除了文字还有图片和视频
    assert!(!counts.is_empty());
    assert!(
        ["1", "2", "4"]
            .iter()
            .all(|k| items.get(*k).is_some_and(|n| *n > 0)),
        "{items:?}"
    );
    counts.sort_unstable();
    exported.sort_unstable();
    assert_eq!(counts, exported);
}

/// 默认的 profile 里有的类型很少见（如视频号直播，十万条里两条），小账号里一条也没有：这里每种类型的比例都相同。
/// 生成的每种消息都要像真实账号里的那样带着判断它的种类所需的字段，否则读取时会被登记成不认识的内容（#1698）。
#[test]
fn every_type_the_profile_lists_is_recognized() {
    let root = common::temp_dir("bench-types");
    let data = root.join("data");
    let mut profile = Profile::default();
    for (_, share) in &mut profile.messages.types {
        *share = 1.0;
    }
    bench::build(
        &data,
        &BenchSpec {
            media: false,
            profile,
            ..small(11)
        },
    )
    .unwrap();
    let hub = common::hub_for_account(
        &root,
        &bench::account_dir(&data),
        &hex(&KEY),
        bench::ACCOUNT_DIR,
        |_| {},
    );
    let check = hub.db_check().unwrap();
    assert!(check.messages > 0);
    assert!(check.items.is_empty(), "{:?}", check.items);
}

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

#[test]
fn the_pictures_decrypt_and_the_wxgf_ones_decode() {
    let root = common::temp_dir("bench-images");
    let data = root.join("data");
    bench::build(&data, &small(5)).unwrap();
    let aes = parse_aes_key(bench::IMAGE_AES_KEY).unwrap();
    let mut formats: BTreeMap<String, usize> = BTreeMap::new();
    let mut largest_jpeg = 0;
    for (path, bytes) in files(&bench::account_dir(&data).join("msg/attach")) {
        assert_eq!(
            path.extension().and_then(|e| e.to_str()),
            Some("dat"),
            "{}",
            path.display()
        );
        let plain = decrypt_dat(&bytes, bench::IMAGE_XOR_KEY, Some(&aes)).unwrap();
        if plain.is_wxgf {
            let decoded = weflow_core::image::wxgf_hevc_candidates(&plain.data)
                .iter()
                .find_map(|(_, stream)| weflow_core::hevc::decode_to_jpeg(stream).ok());
            assert!(decoded.is_some(), "{} does not decode", path.display());
            largest_jpeg = largest_jpeg.max(decoded.map_or(0, |j| j.len()));
        }
        *formats.entry(plain.ext).or_default() += 1;
    }
    for ext in [".jpg", ".png", ".wxgf"] {
        assert!(formats.get(ext).is_some_and(|n| *n > 0), "{formats:?}");
    }
    assert_eq!(formats.len(), 3, "{formats:?}");
    // 与真实账号一样是完整大小的画面（#1221）
    assert!(largest_jpeg > 100_000, "{largest_jpeg} bytes");
}
