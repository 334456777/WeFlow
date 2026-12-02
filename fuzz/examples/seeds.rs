//! 生成模糊测试的种子语料，写到 `fuzz/corpus/<目标>/seed-*`：同名的种子被覆盖，模糊测试加进语料的输入保留。
//!
//! 种子全部是合成的数据，不读真实账号：基准账号的生成器（`weflow_native::fixture::bench`）
//! 生成的小账号中的消息、群和朋友圈，用测试的数据库密钥加密的页和 WAL，SILK SDK 编码的音调，`weflow-core` 的测试图片
//! （`testdata/wxgf`），以及这里手写的 protobuf、PNG 和 `.dat` 文件。各目标的输入格式见 `weflow_fuzz` 和各个目标。
//!
//! 在 `fuzz/` 下运行：`cargo run --release --example seeds`。

use std::collections::BTreeMap;
use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

use aes::cipher::{BlockCipherEncrypt, KeyInit};
use rusqlite::types::ValueRef;
use weflow_fuzz::{MessageInput, MESSAGE_TYPES, SAMPLE_RATES};
use weflow_native::db::{hex, Account};
use weflow_native::fixture::bench::{self, BenchSpec, IMAGE_AES_KEY, IMAGE_XOR_KEY};
use weflow_native::fixture::TestDir;
use weflow_native::sqlcipher::testutil::{self, KEY, SALT};
use weflow_native::sqlcipher::{PageCipher, PAGE_SIZE};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// zstd 帧开头的 4 个字节。
const ZSTD_MAGIC: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];
/// 每种消息类型（分私聊和群聊）最多取的种子数。
const PER_TYPE: usize = 6;
/// 比这长的消息不作种子：模糊测试的输入越短，每秒能跑的次数越多。
const MAX_MESSAGE: usize = 16 << 10;
/// WXGF 容器在 HEVC 码流之前的 10 个字节（与基准账号的图片相同）。
const WXGF_HEADER: &[u8; 10] = b"wxgf\x24\x01\x00\x46\x00\x2e";
/// V1 `.dat` 文件固定的 AES 密钥。
const V1_AES_KEY: &[u8; 16] = b"cfcd208495d565ef";

/// 写种子的目录（`fuzz/corpus`）和每个目标写了几个种子。
struct Corpus {
    root: PathBuf,
    counts: BTreeMap<&'static str, usize>,
}

impl Corpus {
    /// 把 `data` 写成目标 `target` 的种子 `seed-<name>`。
    fn add(&mut self, target: &'static str, name: &str, data: &[u8]) -> Result<()> {
        let dir = self.root.join(target);
        fs::create_dir_all(&dir)?;
        fs::write(dir.join(format!("seed-{name}")), data)?;
        *self.counts.entry(target).or_default() += 1;
        Ok(())
    }
}

fn main() -> Result<()> {
    let mut corpus = Corpus {
        root: Path::new(env!("CARGO_MANIFEST_DIR")).join("corpus"),
        counts: BTreeMap::new(),
    };
    page_seeds(&mut corpus)?;
    account_seeds(&mut corpus)?;
    contact_seeds(&mut corpus)?;
    image_seeds(&mut corpus)?;
    silk_seeds(&mut corpus)?;
    for (target, n) in &corpus.counts {
        println!("{target}: {n} seeds");
    }
    println!("written to {}", corpus.root.display());
    Ok(())
}

// ── page_cipher ──

/// 用测试的密钥加密的明文数据库的几页，以及一个改写了其中几页的 WAL（输入的格式见 `page_cipher`）。
fn page_seeds(corpus: &mut Corpus) -> Result<()> {
    let cipher = PageCipher::derive(&KEY, &SALT);
    // 几行长文字，数据库因此有好几页
    let rows: Vec<String> = (0..6).map(|i| format!("row {i} ").repeat(200)).collect();
    let added = "a row added after the WAL began".repeat(40);
    let mut rows: Vec<&str> = rows.iter().map(String::as_str).collect();
    let base = testutil::plain_db(&rows);
    rows.push(&added);
    let newer = testutil::plain_db(&rows);
    let encrypted = testutil::encrypt_db(&base, &cipher);
    let wal = testutil::encrypt_wal(&cipher, &base, &newer, (0x1234_5678, 0x9abc_def0));
    let pages = |n: usize| &encrypted[..(n * PAGE_SIZE).min(encrypted.len())];
    let seed = |count: u8, main: &[u8], wal: &[u8]| [&[count][..], main, wal].concat();
    corpus.add("page_cipher", "one-page", &seed(1, pages(1), &[]))?;
    corpus.add("page_cipher", "two-pages", &seed(2, pages(2), &[]))?;
    corpus.add("page_cipher", "two-pages-wal", &seed(2, pages(2), &wal))?;
    corpus.add("page_cipher", "wal-only", &seed(0, &[], &wal))?;
    let torn = &wal[..wal.len() - PAGE_SIZE / 2];
    corpus.add("page_cipher", "torn-wal", &seed(1, pages(1), torn))?;
    Ok(())
}

// ── message_xml、zstd_content、contact_buffer、sns_xml ──

/// 小的基准账号中的消息、压缩存放的内容、群昵称和朋友圈动态。
fn account_seeds(corpus: &mut Corpus) -> Result<()> {
    let dir = TestDir::new("weflow-fuzz-seeds");
    let spec = BenchSpec {
        group_messages: 1500,
        conversations: 40,
        shards: 1,
        media: false,
        ..BenchSpec::default()
    };
    let summary = bench::build(dir.path(), &spec)?;
    let account = Account::new(
        bench::account_dir(dir.path()).join("db_storage"),
        &hex(&KEY),
    )?;
    let conversations: Vec<String> = summary["conversations"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| c["username"].as_str().map(str::to_string))
        .collect();
    let message_dbs: Vec<PathBuf> = account
        .chat_databases()
        .into_iter()
        .filter(|p| {
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            name.contains("message_") && !name.contains("fts")
        })
        .collect();

    let mut taken: BTreeMap<(i64, bool), usize> = BTreeMap::new();
    let mut zstd_taken: BTreeMap<i64, usize> = BTreeMap::new();
    for username in &conversations {
        let table = weflow_native::msg::table_name_for(username);
        let group = username.ends_with("@chatroom");
        for db in &message_dbs {
            let rows = account.with_db(db, |c| {
                let exists: i64 = c.query_row(
                    "select count(*) from sqlite_master where type = 'table' and name = ?1",
                    [&table],
                    |r| r.get(0),
                )?;
                if exists == 0 {
                    return Ok(Vec::new());
                }
                let mut stmt = c.prepare(&format!(
                    "select local_type, message_content, compress_content, packed_info_data, source \
                     from \"{table}\""
                ))?;
                let rows = stmt
                    .query_map([], |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            bytes(r.get_ref(1)?),
                            bytes(r.get_ref(2)?),
                            bytes(r.get_ref(3)?),
                            bytes(r.get_ref(4)?),
                        ))
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(rows)
            })?;
            for (i, (local_type, message, compressed, packed_info, source)) in
                rows.into_iter().enumerate()
            {
                let cell = compressed
                    .filter(|c| !c.is_empty())
                    .or(message)
                    .unwrap_or_default();
                if cell.starts_with(&ZSTD_MAGIC) {
                    let n = zstd_taken.entry(local_type).or_default();
                    if *n < 3 {
                        *n += 1;
                        corpus.add("zstd_content", &format!("{local_type}-{n}"), &cell)?;
                    }
                }
                let n = taken.entry((local_type, group)).or_default();
                if *n >= PER_TYPE {
                    continue;
                }
                let content = if cell.starts_with(&ZSTD_MAGIC) {
                    zstd::decode_all(cell.as_slice())?
                } else {
                    cell
                };
                if content.len() > MAX_MESSAGE || content.contains(&0) {
                    continue;
                }
                *n += 1;
                let input = MessageInput {
                    local_type,
                    group,
                    sent: i % 3 == 0,
                    content: &content,
                    packed_info: packed_info.as_deref(),
                    source: source.as_deref(),
                };
                let kind = if group { "group" } else { "private" };
                corpus.add(
                    "message_xml",
                    &format!("{local_type}-{kind}-{n}"),
                    &input.encode(),
                )?;
            }
        }
    }
    let known: usize = taken
        .keys()
        .filter(|(t, _)| MESSAGE_TYPES.contains(t))
        .count();
    println!(
        "message types in the account: {} ({known} in MESSAGE_TYPES)",
        taken.len()
    );

    let contact_db = account.db_path("contact/contact.db");
    let rooms = account.with_db(&contact_db, |c| {
        let mut stmt =
            c.prepare("select ext_buffer from chat_room where ext_buffer is not null")?;
        let rows = stmt
            .query_map([], |r| Ok(bytes(r.get_ref(0)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    })?;
    for (i, buf) in rooms.into_iter().flatten().take(8).enumerate() {
        corpus.add("contact_buffer", &format!("room-{i}"), &buf)?;
    }

    let sns_db = account.db_path("sns/sns.db");
    let posts = account.with_db(&sns_db, |c| {
        let mut stmt = c.prepare("select content from SnsTimeLine limit 16")?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    })?;
    for (i, xml) in posts.iter().enumerate() {
        corpus.add("sns_xml", &format!("post-{i}"), xml.as_bytes())?;
    }
    corpus.add("sns_xml", "comments", SNS_WITH_COMMENTS.as_bytes())?;
    Ok(())
}

/// 单元格中的字节；空值为 `None`。
fn bytes(v: ValueRef<'_>) -> Option<Vec<u8>> {
    match v {
        ValueRef::Text(b) | ValueRef::Blob(b) => Some(b.to_vec()),
        ValueRef::Integer(i) => Some(i.to_string().into_bytes()),
        ValueRef::Real(f) => Some(f.to_string().into_bytes()),
        ValueRef::Null => None,
    }
}

/// 带评论（含表情）、点赞、位置和实况照片的一条动态。
const SNS_WITH_COMMENTS: &str = "<SnsDataItem><TimelineObject><id>13000000000000000001</id>\
<username>wxid_poster</username><createTime>1700000000</createTime><contentDesc>海边 &amp; 日落</contentDesc>\
<location poiName=\"海边\" latitude=\"22.5\" longitude=\"114.1\"></location>\
<ContentObject><type>1</type><mediaList><media><id>1</id><type>2</type>\
<thumb type=\"1\" key=\"1\" enc_idx=\"1\" token=\"TT1\">http://thumb/1?a=1&amp;b=2</thumb>\
<url type=\"1\" md5=\"md51\" key=\"2\" enc_idx=\"1\" token=\"TU1\">http://url/1</url>\
<livePhoto><url key=\"3\" token=\"TL1\">http://live/1</url><thumb>http://live/t1</thumb></livePhoto>\
</media></mediaList></ContentObject>\
<like_user_list><user_comment><username>wxid_a</username><nickname>A</nickname></user_comment></like_user_list>\
<CommentUserList><CommentUser><username>wxid_b</username><nickname>B</nickname><content>好看</content>\
<createTime>1700000100</createTime><refUserName>wxid_a</refUserName></CommentUser>\
<CommentUser><username>wxid_c</username><nickname>C</nickname><content></content>\
<emojiinfo><md5>0123456789abcdef0123456789abcdef</md5><width>120</width><height>120</height>\
<extern_url>http://emoji/1</extern_url><aes_key>00112233445566778899aabbccddeeff</aes_key></emojiinfo>\
</CommentUser></CommentUserList><enc key=\"123456\"/></TimelineObject></SnsDataItem>";

/// 联系人的 `extra_buffer`：签名、地区和标签，以及读取时跳过的其他几种 protobuf 字段。
fn contact_seeds(corpus: &mut Corpus) -> Result<()> {
    let mut full = Vec::new();
    for (field, text) in [
        (4, "  每天进步一点点  "),
        (5, "CN"),
        (6, "Guangdong"),
        (7, "Shenzhen"),
        (30, "1,3"),
    ] {
        string_field(&mut full, field, text.as_bytes());
    }
    corpus.add("contact_buffer", "signature-region-labels", &full)?;

    let mut mixed = Vec::new();
    varint(&mut mixed, 1 << 3); // 字段 1，varint
    varint(&mut mixed, 300);
    varint(&mut mixed, (2 << 3) | 1); // 字段 2，8 字节
    mixed.extend([0u8; 8]);
    varint(&mut mixed, (3 << 3) | 5); // 字段 3，4 字节
    mixed.extend([0u8; 4]);
    string_field(&mut mixed, 5, b"US");
    string_field(&mut mixed, 30, b"2");
    corpus.add("contact_buffer", "other-wire-types", &mixed)?;

    // 群昵称：`0a <len> <用户名> 12 <len> <昵称>`
    let mut room = Vec::new();
    for (member, nick) in [("wxid_member1", "成员一"), ("wxid_member2", "Two")] {
        string_field(&mut room, 1, member.as_bytes());
        string_field(&mut room, 2, nick.as_bytes());
    }
    corpus.add("contact_buffer", "group-nicknames", &room)?;
    Ok(())
}

/// 把 `v` 写成 protobuf 的 varint。
fn varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push(u8::try_from(v & 0x7f).unwrap_or_default() | 0x80);
        v >>= 7;
    }
    out.push(u8::try_from(v).unwrap_or_default());
}

/// 编号为 `field` 的长度前缀字段。
fn string_field(out: &mut Vec<u8>, field: u64, data: &[u8]) {
    varint(out, (field << 3) | 2);
    varint(out, data.len() as u64);
    out.extend(data);
}

// ── image_dat、wxgf ──

/// `weflow-core` 的测试图片（HEVC 码流）、由它们转成的 JPEG 和 WXGF 容器、一张 PNG，以及用它们做的各版本
/// `.dat` 文件。
fn image_seeds(corpus: &mut Corpus) -> Result<()> {
    let testdata =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../crates/weflow-core/testdata/wxgf");
    let mut streams: Vec<(String, Vec<u8>)> = Vec::new();
    for entry in fs::read_dir(&testdata)? {
        let path = entry?.path();
        if path.extension().is_some_and(|e| e == "hevc") {
            let name = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("hevc")
                .to_string();
            streams.push((name, fs::read(&path)?));
        }
    }
    streams.sort();
    let mut jpeg = None;
    for (name, hevc) in &streams {
        corpus.add("wxgf", &format!("{name}-hevc"), hevc)?;
        let wxgf = [&WXGF_HEADER[..], hevc].concat();
        corpus.add("wxgf", &format!("{name}-wxgf"), &wxgf)?;
        if jpeg.is_none() {
            jpeg = weflow_core::hevc::decode_to_jpeg(hevc).ok();
        }
    }
    let jpeg = jpeg.ok_or("none of the test streams decodes")?;
    let png = tiny_png();
    let wxgf = [&WXGF_HEADER[..], &streams[0].1].concat();
    let embedded = [&WXGF_HEADER[..], &jpeg].concat();
    corpus.add("wxgf", "embedded-jpeg", &embedded)?;

    let v2_key: [u8; 16] = IMAGE_AES_KEY.as_bytes().try_into()?;
    let xor = IMAGE_XOR_KEY;
    for (name, plain) in [("wxgf", &wxgf), ("jpeg", &jpeg), ("png", &png)] {
        let v2 = encrypt_dat(2, &v2_key, xor, plain)?;
        corpus.add(
            "image_dat",
            &format!("v2-{name}"),
            &[&[xor][..], &v2].concat(),
        )?;
        let v1 = encrypt_dat(1, V1_AES_KEY, xor, plain)?;
        corpus.add(
            "image_dat",
            &format!("v1-{name}"),
            &[&[xor][..], &v1].concat(),
        )?;
        let xored: Vec<u8> = plain.iter().map(|b| b ^ xor).collect();
        corpus.add(
            "image_dat",
            &format!("v3-{name}"),
            &[&[xor][..], &xored].concat(),
        )?;
        corpus.add(
            "image_dat",
            &format!("plain-{name}"),
            &[&[0][..], plain].concat(),
        )?;
    }
    let v2 = encrypt_dat(2, &v2_key, xor, &png)?;
    corpus.add(
        "image_dat",
        "v2-cut-short",
        &[&[xor][..], &v2[..v2.len() - 40]].concat(),
    )?;
    Ok(())
}

/// 按 V1 或 V2（`version`）的布局加密的 `.dat` 文件：15 字节的文件头、AES-128-ECB 加密的开头（PKCS #7 填充）、
/// 不加密的中间部分和与 `xor_key` 异或的结尾。
fn encrypt_dat(version: u8, key: &[u8; 16], xor_key: u8, plain: &[u8]) -> Result<Vec<u8>> {
    let aes_len = plain.len().min(1024);
    let xor_len = (plain.len() - aes_len).min(100);
    let mut head = plain[..aes_len].to_vec();
    let pad = 16 - head.len() % 16;
    head.extend(std::iter::repeat_n(u8::try_from(pad)?, pad));
    let cipher = aes::Aes128::new(&(*key).into());
    let mut out = vec![0x07, 0x08, 0x56, 0x30 + version, 0x08, 0x07];
    out.extend(i32::try_from(aes_len)?.to_le_bytes());
    out.extend(i32::try_from(xor_len)?.to_le_bytes());
    out.push(1);
    for block in head.as_chunks::<16>().0 {
        let mut b = aes::cipher::Array::from(*block);
        cipher.encrypt_block(&mut b);
        out.extend_from_slice(&b);
    }
    out.extend_from_slice(&plain[aes_len..plain.len() - xor_len]);
    out.extend(plain[plain.len() - xor_len..].iter().map(|b| b ^ xor_key));
    Ok(out)
}

/// 只有一个灰色像素的 PNG。
fn tiny_png() -> Vec<u8> {
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    png_chunk(&mut out, b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 0, 0, 0, 0]);
    // zlib 数据：扫描线（过滤器 0，灰度 0x80）的一个不压缩块，以及它的 Adler-32
    let idat = [
        0x78, 0x01, 0x01, 0x02, 0x00, 0xFD, 0xFF, 0x00, 0x80, 0x00, 0x83, 0x00, 0x81,
    ];
    png_chunk(&mut out, b"IDAT", &idat);
    png_chunk(&mut out, b"IEND", &[]);
    out
}

/// 在 `out` 后面写一个 PNG 块：长度、类型、数据和 CRC-32。
fn png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend(u32::try_from(data.len()).unwrap_or_default().to_be_bytes());
    out.extend(kind);
    out.extend(data);
    let mut crc = !0u32;
    for &b in kind.iter().chain(data) {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                0xEDB8_8320 ^ (crc >> 1)
            } else {
                crc >> 1
            };
        }
    }
    out.extend((!crc).to_be_bytes());
}

// ── silk ──

/// SILK SDK 以几种采样率编码的音调，每个数据包一帧或几帧，只取开头的几个数据包。
fn silk_seeds(corpus: &mut Corpus) -> Result<()> {
    for rate in [8000, 12000, 16000, 24000] {
        let stream = weflow_silk::testenc::encode_tone(rate);
        add_silk(corpus, &format!("tone-{rate}"), rate, &stream, false)?;
    }
    let stream = weflow_silk::testenc::encode_tone_in_packets(24000, 3);
    add_silk(corpus, "three-frames-a-packet", 24000, &stream, true)?;
    Ok(())
}

/// 把 `stream` 的前 8 个数据包写成目标 `silk` 的种子：第一个字节选 `rate`，`tencent` 时前面带微信加的 `0x02`。
fn add_silk(
    corpus: &mut Corpus,
    name: &str,
    rate: i32,
    stream: &[u8],
    tencent: bool,
) -> Result<()> {
    let header = b"#!SILK_V3".len();
    let mut end = header;
    for _ in 0..8 {
        let Some(&[lo, hi]) = stream.get(end..end + 2) else {
            break;
        };
        let Ok(len) = usize::try_from(i16::from_le_bytes([lo, hi])) else {
            break;
        };
        end += 2 + len;
    }
    let index = SAMPLE_RATES.iter().position(|&r| r == rate).ok_or("rate")?;
    let mut seed = vec![u8::try_from(index)?];
    if tencent {
        seed.push(0x02);
    }
    seed.extend(&stream[..end.min(stream.len())]);
    seed.extend((-1i16).to_le_bytes());
    corpus.add("silk", name, &seed)
}
