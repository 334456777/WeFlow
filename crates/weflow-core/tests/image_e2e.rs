//! 合成账号上的图片：解密和缓存、缩略图与原图，以及复制到导出中。
#![expect(clippy::unwrap_used, reason = "测试辅助函数用 panic 让测试失败")]
#![expect(
    clippy::cast_possible_truncation,
    reason = "测试用的值都放得下，或者本来就要回绕"
)]

mod common;

use aes::cipher::{Array, BlockModeEncrypt, KeyInit};
use md5::{Digest, Md5};
use weflow_core::services::ImagePayload;
use weflow_native::fixture::TestDir;

const MD5: &str = "0123456789abcdef0123456789abcdef";
const KEY: &str = "0123456789abcdef";

/// 长 `len` 字节的替身 JPEG：SOI 和 APP0 标记，由 `seed` 生成的字节，EOI。
fn jpeg(len: usize, seed: u8) -> Vec<u8> {
    let mut v = vec![0xFF, 0xD8, 0xFF, 0xE0];
    v.extend((0..len - 6).map(|i| ((i as u8).wrapping_mul(7)).wrapping_add(seed) | 1));
    v.extend([0xFF, 0xD9]);
    v
}

/// 由 `seed` 生成的 `width` × `height` 像素的 JPEG；与 [`jpeg`] 不同，`image::ending` 能一直解析到它的结尾。
fn picture(width: u16, height: u16, seed: u8) -> Vec<u8> {
    let pixels: Vec<u8> = (0..usize::from(width) * usize::from(height) * 3)
        .map(|i| (i as u8).wrapping_mul(31) ^ seed)
        .collect();
    let mut out = Vec::new();
    jpeg_encoder::Encoder::new(&mut out, 90)
        .encode(&pixels, width, height, jpeg_encoder::ColorType::Rgb)
        .unwrap();
    out
}

/// V2 的 `.dat`：开头 1 KiB 用 AES-ECB 加密（PKCS7 填充），中间是原文，末尾异或。
fn encrypt_v2(plain: &[u8], key: &[u8; 16], xor: u8) -> Vec<u8> {
    let aes_len = 1024.min(plain.len());
    let xor_len = 100;
    let mut padded = plain[..aes_len].to_vec();
    let pad = 16 - padded.len() % 16;
    padded.extend(std::iter::repeat_n(pad as u8, pad));
    let mut enc = ecb::Encryptor::<aes::Aes128>::new(key.into());
    let mut out = vec![0x07, 0x08, 0x56, 0x32, 0x08, 0x07];
    out.extend_from_slice(&i32::try_from(aes_len).unwrap().to_le_bytes());
    out.extend_from_slice(&i32::try_from(xor_len).unwrap().to_le_bytes());
    out.push(1);
    for chunk in padded.chunks(16) {
        let mut b = Array::try_from(chunk).unwrap();
        enc.encrypt_block(&mut b);
        out.extend_from_slice(&b);
    }
    out.extend_from_slice(&plain[aes_len..plain.len() - xor_len]);
    out.extend(plain[plain.len() - xor_len..].iter().map(|b| b ^ xor));
    out
}

/// 以能设置时间的方式打开的文件夹（Windows 只能以备份语义打开文件夹，设置时间需要写属性的权限）。
fn open_dir_to_set_times(dir: &std::path::Path) -> std::fs::File {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::File::options()
            .access_mode(0x0100)
            .custom_flags(0x0200_0000)
            .open(dir)
            .unwrap()
    }
    #[cfg(not(windows))]
    {
        std::fs::File::open(dir).unwrap()
    }
}

fn md5_hex(s: &str) -> String {
    Md5::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn setup(
    tag: &str,
) -> (
    TestDir,
    weflow_core::services::ServiceHub,
    std::path::PathBuf,
    std::path::PathBuf,
) {
    let (root, hub) = common::mock_hub_with(tag, |p| {
        p.image_xor_key = Some(0x5a);
        p.image_aes_key = Some(KEY.into());
    });
    let account = root.join("data/wxid_me_ab12");
    let month = weflow_core::image::year_month_from_create_time(Some(1_700_000_000));
    let img_dir = account
        .join("msg/attach")
        .join(md5_hex("wxid_bob"))
        .join(&month)
        .join("Img");
    std::fs::create_dir_all(&img_dir).unwrap();
    (root, hub, account, img_dir)
}

#[test]
fn decrypts_the_hd_variant_and_caches_it() {
    let (_root, hub, _account, img_dir) = setup("img-hd");
    let hd = jpeg(3000, 1);
    let thumb = jpeg(1500, 2);
    std::fs::write(
        img_dir.join(format!("{MD5}_h.dat")),
        encrypt_v2(&hd, KEY.as_bytes().try_into().unwrap(), 0x5a),
    )
    .unwrap();
    std::fs::write(
        img_dir.join(format!("{MD5}_t.dat")),
        encrypt_v2(&thumb, KEY.as_bytes().try_into().unwrap(), 0x5a),
    )
    .unwrap();

    let p = ImagePayload {
        session_id: Some("wxid_bob".into()),
        image_md5: Some(MD5.into()),
        create_time: Some(1_700_000_000),
        prefer_file_path: true,
        ..Default::default()
    };
    assert_eq!(
        hub.image_resolve_cache(&p).failure_kind,
        Some("not_found"),
        "nothing cached yet"
    );

    let r = hub.image_decrypt(&p);
    assert!(r.is_ok(), "{:?}", r.error);
    let path = r.local_path.unwrap();
    assert!(path.ends_with(&format!("{MD5}_hd.jpg")), "{path}");
    assert!(
        path.replace('\\', "/").contains("Images/wxid_bob/"),
        "{path}"
    );
    assert_eq!(
        std::fs::read(&path).unwrap(),
        hd,
        "HD rendition wins over the thumbnail"
    );
    assert_eq!(r.is_thumb, Some(false));

    // 现在从缓存取图就能成功，不再读 `.dat` 文件
    let again = hub.image_resolve_cache(&p);
    assert_eq!(again.local_path.as_deref(), Some(path.as_str()));

    // 不带 `preferFilePath` 时结果是 data URL
    let data = hub.image_resolve_cache(&ImagePayload {
        prefer_file_path: false,
        ..p.clone()
    });
    assert!(data
        .local_path
        .unwrap()
        .starts_with("data:image/jpeg;base64,"));

    // 批量：每个请求一行，重复的请求回答相同
    let batch = serde_json::to_value(hub.image_resolve_cache_batch(&[
        p.clone(),
        p,
        ImagePayload {
            image_md5: Some("f".repeat(32)),
            ..Default::default()
        },
    ]))
    .unwrap();
    assert_eq!(batch["rows"].as_array().unwrap().len(), 3);
    assert_eq!(batch["rows"][0], batch["rows"][1]);
    assert_eq!(batch["rows"][2]["failureKind"], "not_found");
    assert!(batch["rows"][2].get("localPath").is_none());

    let cleared = hub.cache_clear(&[weflow_core::contract::CachePart::Images]);
    assert!(cleared.warnings.is_empty(), "{:?}", cleared.warnings);
    assert!(!std::path::Path::new(&path).exists());
}

#[test]
fn a_username_with_a_folder_like_suffix_is_looked_for_whole_then_cut() {
    let (_root, hub, account, _img_dir) = setup("img-suffix");
    let key: [u8; 16] = KEY.as_bytes().try_into().unwrap();
    let month = weflow_core::image::year_month_from_create_time(Some(1_700_000_000));
    // `name_1998` 的图片在整个用户名的 md5 下；`name_2001` 的在 `md5("name")` 下，即桌面版查找的位置（#657）
    for (session, folder, seed) in [("name_1998", "name_1998", 4), ("name_2001", "name", 5)] {
        let dir = account
            .join("msg/attach")
            .join(md5_hex(folder))
            .join(&month)
            .join("Img");
        std::fs::create_dir_all(&dir).unwrap();
        // 各用自己的图片 md5，两者都不会在缓存里找到对方的图片
        let image_md5 = md5_hex(session);
        let image = jpeg(2000, seed);
        std::fs::write(
            dir.join(format!("{image_md5}_t.dat")),
            encrypt_v2(&image, &key, 0x5a),
        )
        .unwrap();
        let r = hub.image_decrypt(&ImagePayload {
            session_id: Some(session.into()),
            image_md5: Some(image_md5),
            create_time: Some(1_700_000_000),
            prefer_file_path: true,
            allow_cache_index: Some(false),
            ..Default::default()
        });
        assert!(r.is_ok(), "{session}: {:?}", r.error);
        assert_eq!(
            std::fs::read(r.local_path.unwrap()).unwrap(),
            image,
            "{session}"
        );
    }
}

#[test]
fn falls_back_to_the_thumbnail_and_promotes_it_when_hd_appears() {
    let (_root, hub, _account, img_dir) = setup("img-thumb");
    let thumb = jpeg(1500, 3);
    let key: [u8; 16] = KEY.as_bytes().try_into().unwrap();
    std::fs::write(
        img_dir.join(format!("{MD5}_t.dat")),
        encrypt_v2(&thumb, &key, 0x5a),
    )
    .unwrap();

    let p = ImagePayload {
        session_id: Some("wxid_bob".into()),
        image_md5: Some(MD5.into()),
        create_time: Some(1_700_000_000),
        prefer_file_path: true,
        ..Default::default()
    };
    let r = hub.image_decrypt(&p);
    assert!(r.is_ok(), "{:?}", r.error);
    let path = r.local_path.unwrap();
    assert!(path.ends_with(&format!("{MD5}_t.jpg")), "{path}");
    assert_eq!(r.is_thumb, Some(true));

    // 没有原图文件时 `force` 仍然成功，退回缩略图
    let forced = hub.image_decrypt(&ImagePayload {
        force: true,
        ..p.clone()
    });
    assert!(forced.is_ok());

    // 之后出现了原图文件：从缓存取图时就地把缩略图换成原图
    let hd = jpeg(3000, 4);
    std::fs::write(
        img_dir.join(format!("{MD5}_h.dat")),
        encrypt_v2(&hd, &key, 0x5a),
    )
    .unwrap();
    let upgraded = hub.image_resolve_cache(&p);
    assert!(upgraded.is_ok(), "{:?}", upgraded.error);
    let new_path = upgraded.local_path.unwrap();
    assert!(new_path.ends_with(&format!("{MD5}_hd.jpg")), "{new_path}");
    assert_eq!(std::fs::read(&new_path).unwrap(), hd);
    assert!(
        !std::path::Path::new(&path).exists(),
        "the thumbnail cache file is removed after the upgrade"
    );
}

/// 缓存的是缩略图、原图已由另一个进程（如同时运行的 `weflow serve`）解密进缓存时，取图换成那个原图，不再解密，
/// 缩略图的缓存文件删掉。
#[test]
fn a_cached_thumbnail_gives_way_to_the_original_another_process_cached() {
    let (root, hub, account, img_dir) = setup("img-promote-cached");
    let key: [u8; 16] = KEY.as_bytes().try_into().unwrap();
    let (thumb, hd) = (jpeg(1500, 7), jpeg(3000, 8));
    std::fs::write(
        img_dir.join(format!("{MD5}_t.dat")),
        encrypt_v2(&thumb, &key, 0x5a),
    )
    .unwrap();
    let p = ImagePayload {
        session_id: Some("wxid_bob".into()),
        image_md5: Some(MD5.into()),
        create_time: Some(1_700_000_000),
        prefer_file_path: true,
        ..Default::default()
    };
    let cached_thumb = hub.image_decrypt(&p).local_path.unwrap();
    assert!(
        cached_thumb.ends_with(&format!("{MD5}_t.jpg")),
        "{cached_thumb}"
    );

    let hd_dat = img_dir.join(format!("{MD5}_h.dat"));
    std::fs::write(&hd_dat, encrypt_v2(&hd, &key, 0x5a)).unwrap();
    let other = common::hub_for_account(
        &root,
        &account,
        &weflow_native::fixture::Fixture::open(&root.join("data"), "wxid_me_ab12").key_hex(),
        "wxid_me_ab12",
        |p| {
            p.image_xor_key = Some(0x5a);
            p.image_aes_key = Some(KEY.into());
        },
    );
    let decrypted = other.image_decrypt(&ImagePayload {
        force: true,
        ..p.clone()
    });
    let hd_path = decrypted.local_path.unwrap();
    assert!(hd_path.ends_with(&format!("{MD5}_hd.jpg")), "{hd_path}");
    // 原图的 `.dat` 再也解不开：取图只能用缓存里的那一份
    std::fs::write(&hd_dat, b"not an image any more").unwrap();

    let promoted = hub.image_resolve_cache(&p);
    assert_eq!(
        promoted.local_path.as_deref(),
        Some(hd_path.as_str()),
        "{:?}",
        promoted.error
    );
    assert_eq!(std::fs::read(&hd_path).unwrap(), hd);
    assert!(!std::path::Path::new(&cached_thumb).exists());
}

#[test]
fn the_cache_sees_files_changed_by_another_process() {
    let (_root, hub, _account, img_dir) = setup("img-cache-names");
    let key: [u8; 16] = KEY.as_bytes().try_into().unwrap();
    let other = "fedcba9876543210fedcba9876543210";
    let (mine, theirs) = (jpeg(3000, 6), jpeg(3000, 7));
    std::fs::write(
        img_dir.join(format!("{MD5}_h.dat")),
        encrypt_v2(&mine, &key, 0x5a),
    )
    .unwrap();
    std::fs::write(
        img_dir.join(format!("{other}_h.dat")),
        encrypt_v2(&jpeg(3000, 8), &key, 0x5a),
    )
    .unwrap();
    let payload = |md5: &str| ImagePayload {
        session_id: Some("wxid_bob".into()),
        image_md5: Some(md5.into()),
        create_time: Some(1_700_000_000),
        prefer_file_path: true,
        ..Default::default()
    };
    let path = std::path::PathBuf::from(hub.image_decrypt(&payload(MD5)).local_path.unwrap());
    assert_eq!(std::fs::read(&path).unwrap(), mine);
    let cache_dir = path.parent().unwrap();

    // 另一个进程缓存了第二张图片：文件夹的时间变了，于是重新读取其中的文件名
    std::fs::write(cache_dir.join(format!("{other}_hd.jpg")), &theirs).unwrap();
    open_dir_to_set_times(cache_dir)
        .set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(60))
        .unwrap();
    let found = hub.image_resolve_cache(&payload(other));
    assert!(found.is_ok(), "{:?}", found.error);
    assert_eq!(
        std::fs::read(found.local_path.unwrap()).unwrap(),
        theirs,
        "the file of the other process is used, not decrypted again"
    );

    // 它又删掉了第一张：第一张被重新解密
    std::fs::remove_file(&path).unwrap();
    let again = hub.image_decrypt(&ImagePayload {
        force: true,
        ..payload(MD5)
    });
    assert!(again.is_ok(), "{:?}", again.error);
    assert_eq!(std::fs::read(&path).unwrap(), mine);
}

#[test]
fn reports_missing_files_keys_and_bad_keys() {
    let (_root, hub, _account, img_dir) = setup("img-errors");
    let p = ImagePayload {
        session_id: Some("wxid_bob".into()),
        image_md5: Some(MD5.into()),
        create_time: Some(1_700_000_000),
        prefer_file_path: true,
        ..Default::default()
    };
    let missing = hub.image_decrypt(&p);
    assert!(!missing.is_ok());
    assert_eq!(missing.failure_kind, Some("not_found"));

    // 没有指明图片的请求是用法错误，md5 或 `.dat` 名为空字符串时也一样（#1076）
    for unnamed in [
        ImagePayload::default(),
        ImagePayload {
            session_id: Some("wxid_bob".into()),
            image_md5: Some(String::new()),
            image_dat_name: Some(String::new()),
            create_time: Some(1_700_000_000),
            ..Default::default()
        },
    ] {
        for (what, r) in [
            ("decrypt", hub.image_decrypt(&unnamed)),
            ("resolve-cache", hub.image_resolve_cache(&unnamed)),
        ] {
            assert_eq!(r.failure_kind, Some("invalid_arguments"), "{what}");
            assert_eq!(
                r.error.as_deref(),
                Some("missing image identifier"),
                "{what}"
            );
            let err = r.into_answer().unwrap_err();
            assert_eq!(
                (err.code.as_str(), err.exit_code, err.message.as_str()),
                ("invalid_arguments", 2, "missing image identifier"),
                "{what}"
            );
            assert!(err.details.is_none(), "{what}: {:?}", err.details);
        }
    }
    // 在批量请求中只是那个请求的一行报错，整批照常回答
    let batch =
        serde_json::to_value(hub.image_resolve_cache_batch(&[ImagePayload::default()])).unwrap();
    assert_eq!(batch["rows"][0]["failureKind"], "invalid_arguments");
    assert_eq!(batch["rows"][0]["error"], "missing image identifier");

    // AES 密钥不对：严格的填充检查拒绝它
    let plain = jpeg(2000, 5);
    std::fs::write(
        img_dir.join(format!("{MD5}.dat")),
        encrypt_v2(&plain, b"ffffffffffffffff", 0x5a),
    )
    .unwrap();
    let bad = hub.image_decrypt(&p);
    assert!(!bad.is_ok());
    assert!(bad.error.unwrap().contains("decrypt failed"));

    // 完全没有配置 XOR 密钥
    let (_root2, hub2) = common::mock_hub("img-nokeys");
    let r = hub2.image_decrypt(&p);
    assert!(!r.is_ok());
}

/// `file` 的前 `keep` 个字节：微信还在写入时磁盘上的内容。
fn cut(file: &[u8], keep: usize) -> &[u8] {
    &file[..keep]
}

/// 微信还在写入的原图文件（#1112）：显示的是缩略图，不缓存不完整的内容，写完的文件随后取代缩略图。
#[test]
fn an_image_wechat_is_still_writing_gives_way_to_its_thumbnail() {
    let (_root, hub, _account, img_dir) = setup("img-incomplete");
    let key: [u8; 16] = KEY.as_bytes().try_into().unwrap();
    let full = picture(96, 64, 1);
    let thumb = picture(24, 16, 2);
    let full_dat = encrypt_v2(&full, &key, 0x5a);
    let hd_dat = img_dir.join(format!("{MD5}_h.dat"));
    let p = ImagePayload {
        session_id: Some("wxid_bob".into()),
        image_md5: Some(MD5.into()),
        create_time: Some(1_700_000_000),
        prefer_file_path: true,
        ..Default::default()
    };
    let forced = ImagePayload {
        force: true,
        ..p.clone()
    };

    // 先截到比文件头声明的异或末尾还短；再截到文件头允许的长度，这时画面在结尾之前就断了，
    // 被当作末尾的字节其实属于中间部分
    for keep in [15 + 1040 + 50, full_dat.len() / 2, full_dat.len() - 50] {
        std::fs::write(&hd_dat, cut(&full_dat, keep)).unwrap();
        for payload in [&p, &forced] {
            let r = hub.image_decrypt(payload);
            assert_eq!(
                (r.failure_kind, r.error.as_deref()),
                (
                    Some("decrypt_failed"),
                    Some("the image file is incomplete, WeChat may still be downloading it: retry later")
                ),
                "kept {keep} of {} bytes, force {}",
                full_dat.len(),
                payload.force
            );
        }
        assert!(cached_images(&hub).is_empty(), "kept {keep}");
    }

    std::fs::write(
        img_dir.join(format!("{MD5}_t.dat")),
        encrypt_v2(&thumb, &key, 0x5a),
    )
    .unwrap();
    for payload in [&forced, &p] {
        // 第二次从缓存回答，缓存的回答不带 `isThumb`
        let path = hub.image_decrypt(payload).local_path.unwrap();
        assert!(
            path.ends_with(&format!("{MD5}_t.jpg")),
            "force {}: {path}",
            payload.force
        );
        assert_eq!(std::fs::read(path).unwrap(), thumb);
    }

    std::fs::write(&hd_dat, &full_dat).unwrap();
    let finished = hub.image_decrypt(&p);
    let path = finished.local_path.unwrap();
    assert!(path.ends_with(&format!("{MD5}_hd.jpg")), "{path}");
    assert_eq!(std::fs::read(&path).unwrap(), full);
}

/// 图片缓存中被截短的 JPEG（例如较早的构建缓存了微信还在写入的文件）不会被使用：图片重新解密。
#[test]
fn a_cut_short_image_in_the_cache_is_decrypted_again() {
    let (_root, hub, _account, img_dir) = setup("img-cut-cache");
    let key: [u8; 16] = KEY.as_bytes().try_into().unwrap();
    let full = picture(96, 64, 3);
    std::fs::write(
        img_dir.join(format!("{MD5}_h.dat")),
        encrypt_v2(&full, &key, 0x5a),
    )
    .unwrap();
    let p = ImagePayload {
        session_id: Some("wxid_bob".into()),
        image_md5: Some(MD5.into()),
        create_time: Some(1_700_000_000),
        prefer_file_path: true,
        ..Default::default()
    };
    let path = hub.image_decrypt(&p).local_path.unwrap();
    std::fs::write(&path, cut(&full, full.len() * 2 / 3)).unwrap();

    let again = hub.image_decrypt(&p);
    assert_eq!(again.local_path.as_deref(), Some(path.as_str()));
    assert_eq!(std::fs::read(&path).unwrap(), full);
}

/// `wxid_bob` 的聊天中有两条 2023-11-14 的图片消息，配置了图片密钥；返回 hub 和放 `.dat` 文件的 `Img` 目录。
fn export_world(
    tag: &str,
) -> (
    TestDir,
    weflow_core::services::ServiceHub,
    std::path::PathBuf,
) {
    let (root, hub, img_dir, _) = export_world_with_fixture(tag);
    (root, hub, img_dir)
}

/// 同 [`export_world`]，另外返回 `Fixture`，让另一个 hub 能像之后启动的进程那样打开同一个账号。
fn export_world_with_fixture(
    tag: &str,
) -> (
    TestDir,
    weflow_core::services::ServiceHub,
    std::path::PathBuf,
    weflow_native::fixture::Fixture,
) {
    use weflow_native::fixture::{MsgSpec, SessionSpec, T0};
    let (root, hub, fixture) = common::custom_hub_with(
        tag,
        |f| {
            f.session_db(&[SessionSpec {
                username: "wxid_bob",
                summary: "",
                last_timestamp: T0,
                unread: 0,
                last_msg_type: 3,
                ..Default::default()
            }]);
            let image = |id: i64, at: i64, md5: &str| {
                MsgSpec::text(
                    id,
                    "wxid_bob",
                    T0 + at,
                    &format!("<msg><img md5=\"{md5}\"/></msg>"),
                )
                .of_type(3)
            };
            f.message_shard(
                0,
                &[(
                    "wxid_bob",
                    vec![
                        image(1, 0, "aabbccddeeff00112233445566778899"),
                        image(2, 100, "11223344556677889900aabbccddeeff"),
                    ],
                )],
            );
        },
        |p| {
            p.image_xor_key = Some(0x5a);
            p.image_aes_key = Some(KEY.into());
        },
    );
    let month = weflow_core::image::year_month_from_create_time(Some(1_700_000_000));
    let img_dir = fixture
        .account_dir
        .join("msg/attach")
        .join(md5_hex("wxid_bob"))
        .join(&month)
        .join("Img");
    std::fs::create_dir_all(&img_dir).unwrap();
    (root, hub, img_dir, fixture)
}

#[tokio::test]
async fn export_media_copies_images_of_a_conversation() {
    let (root, hub, img_dir) = export_world("img-export");
    let md5 = "aabbccddeeff00112233445566778899";
    let plain = jpeg(3000, 7);
    std::fs::write(
        img_dir.join(format!("{md5}_h.dat")),
        encrypt_v2(&plain, KEY.as_bytes().try_into().unwrap(), 0x5a),
    )
    .unwrap();

    let out = root.join("media-out");
    let r = serde_json::to_value(
        hub.export_media(Some("wxid_bob"), &out, "image", None, None)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(r["exported"], 1, "{r}");
    assert_eq!(r["found"], 2, "two image messages, one has no file on disk");
    assert_eq!(r["missing"], 1);
    assert_eq!(r["thumbOnly"], 0, "the exported file is the HD original");
    let path = r["files"][0]["path"].as_str().unwrap();
    assert!(
        path.contains("wxid_bob") && path.ends_with(&format!("{md5}.jpg")),
        "{path}"
    );
    assert_eq!(std::fs::read(path).unwrap(), plain);

    assert!(hub
        .export_media(Some("wxid_bob"), &out, "bogus", None, None)
        .await
        .is_err());
}

/// `hub` 的图片缓存中的文件（不含正在写入的）。
fn cached_images(hub: &weflow_core::services::ServiceHub) -> Vec<std::path::PathBuf> {
    fn walk(dir: &std::path::Path, found: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                if entry.file_name() != ".partial" {
                    walk(&path, found);
                }
            } else {
                found.push(path);
            }
        }
    }
    let mut found = Vec::new();
    walk(&hub.image_cache_root(), &mut found);
    found
}

#[tokio::test]
async fn an_export_caches_only_the_images_it_converted_from_wxgf() {
    let md5 = "aabbccddeeff00112233445566778899";
    let key: [u8; 16] = KEY.as_bytes().try_into().unwrap();
    let shown = ImagePayload {
        session_id: Some("wxid_bob".into()),
        image_md5: Some(md5.into()),
        create_time: Some(1_700_000_000),
        prefer_file_path: true,
        ..Default::default()
    };

    // 重新解密和从缓存读回一样快：直接写到目标位置，不缓存
    let (root, hub, img_dir) = export_world("img-export-uncached");
    let plain = jpeg(3000, 21);
    std::fs::write(
        img_dir.join(format!("{md5}_h.dat")),
        encrypt_v2(&plain, &key, 0x5a),
    )
    .unwrap();
    let r = serde_json::to_value(
        hub.export_media(Some("wxid_bob"), &root.join("media"), "image", None, None)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(r["exported"], 1, "{r}");
    assert_eq!(
        std::fs::read(r["files"][0]["path"].as_str().unwrap()).unwrap(),
        plain
    );
    assert_eq!(cached_images(&hub), Vec::<std::path::PathBuf>::new());
    // 显示时才缓存
    let shown_now = hub.image_decrypt(&shown);
    assert_eq!(std::fs::read(shown_now.local_path.unwrap()).unwrap(), plain);
    assert_eq!(cached_images(&hub).len(), 1);

    // 由 WXGF 转换的图片也缓存，下次导出或查看时不必再转换
    let (root, hub, img_dir) = export_world("img-export-wxgf-cached");
    let mut blob = b"wxgf".to_vec();
    blob.extend([0x24u8, 0x01, 0x00, 0x46, 0x00, 0x2e]); // HEVC 流之前的文件头
    blob.extend(include_bytes!("../testdata/wxgf/full_range.hevc"));
    std::fs::write(
        img_dir.join(format!("{md5}_h.dat")),
        encrypt_v2(&blob, &key, 0x5a),
    )
    .unwrap();
    let r = serde_json::to_value(
        hub.export_media(Some("wxid_bob"), &root.join("media"), "image", None, None)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(r["exported"], 1, "{r}");
    let exported = std::fs::read(r["files"][0]["path"].as_str().unwrap()).unwrap();
    let cached = cached_images(&hub);
    assert_eq!(cached.len(), 1, "{cached:?}");
    assert_eq!(std::fs::read(&cached[0]).unwrap(), exported);
    assert_eq!(
        hub.image_resolve_cache(&shown)
            .local_path
            .map(std::path::PathBuf::from),
        Some(cached[0].clone())
    );
}

/// 两条消息显示同一张图片（md5 相同）：较早的一条所在月份的文件夹里没有文件，较新的一条所在月份有
/// `<md5><rendition>.dat`（`_h` 为原图，`_t` 为缩略图）。导出的线程处理这两条消息的先后不定。
fn shared_image_world(
    tag: &str,
    rendition: &str,
) -> (TestDir, weflow_core::services::ServiceHub, Vec<u8>) {
    use weflow_native::fixture::{MsgSpec, SessionSpec, DAY, T0};
    let md5 = "aabbccddeeff00112233445566778899";
    let (root, hub, fixture) = common::custom_hub_with(
        tag,
        |f| {
            f.session_db(&[SessionSpec {
                username: "wxid_bob",
                summary: "",
                last_timestamp: T0,
                unread: 0,
                last_msg_type: 3,
                ..Default::default()
            }]);
            let image = |id: i64, at: i64| {
                MsgSpec::text(
                    id,
                    "wxid_bob",
                    at,
                    &format!("<msg><img md5=\"{md5}\"/></msg>"),
                )
                .of_type(3)
            };
            f.message_shard(
                0,
                &[("wxid_bob", vec![image(1, T0 - 40 * DAY), image(2, T0)])],
            );
        },
        |p| {
            p.image_xor_key = Some(0x5a);
            p.image_aes_key = Some(KEY.into());
        },
    );
    let month = weflow_core::image::year_month_from_create_time(Some(1_700_000_000));
    let img_dir = fixture
        .account_dir
        .join("msg/attach")
        .join(md5_hex("wxid_bob"))
        .join(&month)
        .join("Img");
    std::fs::create_dir_all(&img_dir).unwrap();
    let plain = jpeg(3000, 11);
    std::fs::write(
        img_dir.join(format!("{md5}{rendition}.dat")),
        encrypt_v2(&plain, KEY.as_bytes().try_into().unwrap(), 0x5a),
    )
    .unwrap();
    (root, hub, plain)
}

#[tokio::test]
async fn a_shared_image_is_exported_for_every_message_whatever_the_thread_order() {
    // 两条消息谁先处理取决于线程，所以多跑几次；为一条消息找到的缩略图，也是另一条消息（它的文件夹里没有文件）的图片
    for (round, rendition) in (0..5).flat_map(|round| [(round, "_h"), (round, "_t")]) {
        let (root, hub, plain) =
            shared_image_world(&format!("img-shared{rendition}-{round}"), rendition);
        let r = serde_json::to_value(
            hub.export_media(Some("wxid_bob"), &root.join("media"), "image", None, None)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            (r["exported"].as_i64(), r["missing"].as_i64()),
            (Some(2), Some(0)),
            "round {round}, {rendition}: {r}"
        );
        let files = r["files"].as_array().unwrap();
        assert_eq!(files[0]["path"], files[1]["path"], "one file for both");
        assert_eq!(
            std::fs::read(files[0]["path"].as_str().unwrap()).unwrap(),
            plain
        );
        let thumbnail = rendition == "_t";
        assert_eq!(
            (files[0]["isThumb"].as_bool(), files[1]["isThumb"].as_bool()),
            (Some(thumbnail), Some(thumbnail))
        );

        let (root, hub, _) =
            shared_image_world(&format!("img-shared{rendition}-msgs-{round}"), rendition);
        let opts = weflow_core::api::ApiMediaOptions {
            enabled: true,
            images: true,
            ..Default::default()
        };
        let dir = root.join("exp");
        std::fs::create_dir_all(&dir).unwrap();
        let r = serde_json::to_value(
            hub.export_messages_with_media(&media_request("json"), &dir.join("chat.json"), &opts)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            (
                r["media"]["exported"].as_i64(),
                r["media"]["missing"].as_i64()
            ),
            (Some(2), Some(0)),
            "round {round}, {rendition}: {r}"
        );
    }
}

#[tokio::test]
async fn a_wxgf_image_the_built_in_decoder_cannot_read_says_why_and_is_counted_missing() {
    let md5 = "aabbccddeeff00112233445566778899";
    // 不含任何 HEVC 画面的 WXGF 数据
    let wxgf = {
        let mut blob = b"wxgf".to_vec();
        blob.extend([0x11u8; 1300]);
        blob
    };
    let put = |img_dir: &std::path::Path| {
        std::fs::write(
            img_dir.join(format!("{md5}_h.dat")),
            encrypt_v2(&wxgf, KEY.as_bytes().try_into().unwrap(), 0x5a),
        )
        .unwrap();
    };

    let (root, hub, img_dir) = export_world("img-wxgf-unsupported");
    put(&img_dir);
    let p = ImagePayload {
        session_id: Some("wxid_bob".into()),
        image_md5: Some(md5.into()),
        create_time: Some(1_700_000_000),
        prefer_file_path: true,
        ..Default::default()
    };
    let r = hub.image_decrypt(&p);
    assert!(!r.is_ok());
    assert_eq!(r.failure_kind, Some("unsupported_image"));
    let sent = weflow_core::message::time::format_timestamp(1_700_000_000);
    assert_eq!(
        r.error.unwrap(),
        format!(
            "WXGF image sent {sent} cannot be converted because the data is damaged: no picture"
        )
    );
    assert!(
        !hub.image_resolve_cache(&p).is_ok(),
        "nothing was cached from the unconverted file"
    );

    // 导出时：这张图片与磁盘上没有文件的图片一样算作缺失，不另外说明
    let r = serde_json::to_value(
        hub.export_media(Some("wxid_bob"), &root.join("media"), "image", None, None)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        (r["exported"].as_i64(), r["missing"].as_i64()),
        (Some(0), Some(2)),
        "{r}"
    );
    assert!(
        ["ffmpegMissing", "ffmpegMissingImages", "hint"]
            .iter()
            .all(|k| r.get(k).is_none()),
        "{r}"
    );

    let (root2, hub, img_dir) = export_world("img-wxgf-unsupported-msgs");
    put(&img_dir);
    let opts = weflow_core::api::ApiMediaOptions {
        enabled: true,
        images: true,
        ..Default::default()
    };
    let dir = root2.join("exp");
    std::fs::create_dir_all(&dir).unwrap();
    let r = serde_json::to_value(
        hub.export_messages_with_media(&media_request("json"), &dir.join("chat.json"), &opts)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(r["media"]["exported"], 0, "{r}");
    assert!(r["media"].get("ffmpegMissing").is_none(), "{r}");

    // 内置解码器能读的 WXGF 画面
    let (root3, hub, img_dir) = export_world("img-wxgf-builtin");
    let mut blob = b"wxgf".to_vec();
    blob.extend([0x24u8, 0x01, 0x00, 0x46, 0x00, 0x2e]); // HEVC 流之前的文件头
    blob.extend(include_bytes!("../testdata/wxgf/full_range.hevc"));
    std::fs::write(
        img_dir.join(format!("{md5}_h.dat")),
        encrypt_v2(&blob, KEY.as_bytes().try_into().unwrap(), 0x5a),
    )
    .unwrap();
    let r = hub.image_decrypt(&p);
    assert!(r.is_ok(), "{:?}", r.error);
    let jpg = std::fs::read(r.local_path.unwrap()).unwrap();
    let mut decoder = jpeg_decoder::Decoder::new(&jpg[..]);
    decoder.read_info().unwrap();
    let info = decoder.info().unwrap();
    assert_eq!((info.width, info.height), (70, 46));
    let r = serde_json::to_value(
        hub.export_media(Some("wxid_bob"), &root3.join("media"), "image", None, None)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        (r["exported"].as_i64(), r["missing"].as_i64()),
        (Some(1), Some(1)),
        "{r}"
    );
}

#[tokio::test]
async fn export_media_reports_thumbnail_only_images() {
    let (root, hub, img_dir) = export_world("img-export-thumb");
    let md5 = "aabbccddeeff00112233445566778899";
    // 磁盘上只有缩略图
    let thumb = jpeg(1500, 9);
    std::fs::write(
        img_dir.join(format!("{md5}_t.dat")),
        encrypt_v2(&thumb, KEY.as_bytes().try_into().unwrap(), 0x5a),
    )
    .unwrap();
    let r = serde_json::to_value(
        hub.export_media(
            Some("wxid_bob"),
            &root.join("media-thumb"),
            "image",
            None,
            None,
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        (r["exported"].as_i64(), r["thumbOnly"].as_i64()),
        (Some(1), Some(1)),
        "{r}"
    );
    assert_eq!(r["files"][0]["isThumb"], true);
}

/// 原图文件还在被微信写入的图片（#1112）导出为缩略图；按原图（`Hd`）请求这条消息时说明文件不完整，
/// 而不是回答缩略图。
#[tokio::test]
async fn an_export_takes_the_thumbnail_of_an_image_wechat_is_still_writing() {
    use weflow_core::services::ImageVariant;
    let (root, hub, img_dir) = export_world("img-export-incomplete");
    let md5 = "aabbccddeeff00112233445566778899";
    let key: [u8; 16] = KEY.as_bytes().try_into().unwrap();
    let full_dat = encrypt_v2(&picture(96, 64, 4), &key, 0x5a);
    let thumb = picture(24, 16, 5);
    std::fs::write(
        img_dir.join(format!("{md5}_h.dat")),
        cut(&full_dat, full_dat.len() / 2),
    )
    .unwrap();
    std::fs::write(
        img_dir.join(format!("{md5}_t.dat")),
        encrypt_v2(&thumb, &key, 0x5a),
    )
    .unwrap();

    let r = serde_json::to_value(
        hub.export_media(
            Some("wxid_bob"),
            &root.join("media-incomplete"),
            "image",
            None,
            None,
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        (r["exported"].as_i64(), r["thumbOnly"].as_i64()),
        (Some(1), Some(1)),
        "{r}"
    );
    assert_eq!(
        std::fs::read(r["files"][0]["path"].as_str().unwrap()).unwrap(),
        thumb
    );

    let at = Some(weflow_native::fixture::T0);
    let hd = hub
        .image_variant_for_message("wxid_bob", "1", at, ImageVariant::Hd)
        .unwrap_err();
    assert_eq!(
        hd.message,
        "the image file is incomplete, WeChat may still be downloading it: retry later"
    );
    assert_eq!(
        hd.details,
        Some(serde_json::json!({ "failureKind": "decrypt_failed" }))
    );
    let best = hub
        .image_variant_for_message("wxid_bob", "1", at, ImageVariant::Best)
        .unwrap();
    assert_eq!(best, thumb);
}

/// 磁盘上只有缩略图时导出并显示过（显示会缓存它）的图片，之后在微信中打开：下一次导出取微信下载的图片，
/// 不取缓存的缩略图，在同一个进程和之后的进程中都一样（#858）。
#[tokio::test]
async fn an_image_downloaded_after_its_thumbnail_was_cached_is_exported_whole() {
    let md5 = "aabbccddeeff00112233445566778899";
    let key: [u8; 16] = KEY.as_bytes().try_into().unwrap();
    let thumb = jpeg(1500, 12);
    let full = jpeg(3000, 13);
    let export = |hub: &weflow_core::services::ServiceHub, out: std::path::PathBuf| {
        let hub = hub.clone();
        async move {
            serde_json::to_value(
                hub.export_media(Some("wxid_bob"), &out, "image", None, None)
                    .await
                    .unwrap(),
            )
            .unwrap()
        }
    };
    // 在缩略图旁写入 `<md5>.dat`，并像之后的一次写入那样把文件夹的时间往后调
    let download = |img_dir: &std::path::Path| {
        std::fs::write(
            img_dir.join(format!("{md5}.dat")),
            encrypt_v2(&full, &key, 0x5a),
        )
        .unwrap();
        open_dir_to_set_times(img_dir)
            .set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(60))
            .unwrap();
    };

    for later_process in [false, true] {
        let (root, hub, img_dir, fixture) =
            export_world_with_fixture(&format!("img-thumb-then-full-{later_process}"));
        std::fs::write(
            img_dir.join(format!("{md5}_t.dat")),
            encrypt_v2(&thumb, &key, 0x5a),
        )
        .unwrap();
        let first = export(&hub, root.join("first")).await;
        assert_eq!(first["thumbOnly"], 1, "{first}");
        assert_eq!(
            std::fs::read(first["files"][0]["path"].as_str().unwrap()).unwrap(),
            thumb
        );
        let shown = hub.image_decrypt(&ImagePayload {
            session_id: Some("wxid_bob".into()),
            image_md5: Some(md5.into()),
            create_time: Some(1_700_000_000),
            prefer_file_path: true,
            ..Default::default()
        });
        assert_eq!(
            std::fs::read(shown.local_path.unwrap()).unwrap(),
            thumb,
            "the thumbnail is cached"
        );

        download(&img_dir);
        let hub = if later_process {
            common::hub_for_account(
                &root,
                &fixture.account_dir,
                &fixture.key_hex(),
                "wxid_me_ab12",
                |p| {
                    p.image_xor_key = Some(0x5a);
                    p.image_aes_key = Some(KEY.into());
                },
            )
        } else {
            hub
        };
        let second = export(&hub, root.join("second")).await;
        assert_eq!(
            (second["exported"].as_i64(), second["thumbOnly"].as_i64()),
            (Some(1), Some(0)),
            "later process {later_process}: {second}"
        );
        let path = second["files"][0]["path"].as_str().unwrap();
        assert_eq!(
            std::fs::read(path).unwrap(),
            full,
            "later process {later_process}"
        );
        assert_eq!(second["files"][0]["isThumb"], false);
    }
}

#[tokio::test]
async fn export_media_honours_the_date_range_and_reports_missing_by_kind() {
    let (root, hub, _img_dir) = export_world("img-export-range");
    let out = root.join("media-range");
    // 两条图片消息都在 2023-11-14，更晚的时间段一条也匹配不到
    let none = serde_json::to_value(
        hub.export_media(Some("wxid_bob"), &out, "image", Some(1_800_000_000), None)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(none["found"], 0);
    let all = serde_json::to_value(
        hub.export_media(
            Some("wxid_bob"),
            &out,
            "image",
            Some(1_600_000_000),
            Some(1_800_000_000),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(all["found"], 2);
    assert_eq!(all["missing"], 2, "no .dat files exist");
    assert_eq!(all["missingByKind"]["image"], 2);
}

/// bob 的聊天：一条文字、一张在磁盘上的图片、一张从未下载的图片、一条语音和一个表情。
fn embed_world(tag: &str) -> (TestDir, weflow_core::services::ServiceHub) {
    use weflow_native::fixture::{MsgSpec, SessionSpec, VoiceSpec, T0};
    let md5 = "aabbccddeeff00112233445566778899";
    let (root, hub, fixture) = common::custom_hub_with(
        tag,
        |f| {
            f.session_db(&[SessionSpec {
                username: "wxid_bob",
                summary: "",
                last_timestamp: T0,
                unread: 0,
                last_msg_type: 3,
                ..Default::default()
            }]);
            let image = |id: i64, at: i64, md5: &str| {
                MsgSpec::text(
                    id,
                    "wxid_bob",
                    T0 + at,
                    &format!("<msg><img md5=\"{md5}\"/></msg>"),
                )
                .of_type(3)
            };
            f.message_shard(
                0,
                &[(
                    "wxid_bob",
                    vec![
                        MsgSpec::text(1, "wxid_bob", T0, "hello"),
                        image(2, 10, md5),
                        image(3, 20, "11223344556677889900aabbccddeeff"),
                        MsgSpec::text(4, "wxid_me", T0 + 200, "<voicemsg length=\"1000\" voicelength=\"1000\"/>").of_type(34),
                        MsgSpec::text(5, "wxid_bob", T0 + 300, "<msg><emoji md5=\"00112233445566778899aabbccddeeff\" cdnurl=\"http://127.0.0.1:9/x\"/></msg>").of_type(47),
                    ],
                )],
            );
            let silk = weflow_silk::testenc::encode_tone(24000);
            f.media_db(
                0,
                &[VoiceSpec {
                    chat: "wxid_bob",
                    create_time: T0 + 200,
                    local_id: 4,
                    svr_id: 1004,
                    data: silk,
                    index: "0",
                }],
            );
        },
        |p| {
            p.image_xor_key = Some(0x5a);
            p.image_aes_key = Some(KEY.into());
        },
    );
    let month = weflow_core::image::year_month_from_create_time(Some(1_700_000_000));
    let img_dir = fixture
        .account_dir
        .join("msg/attach")
        .join(md5_hex("wxid_bob"))
        .join(&month)
        .join("Img");
    std::fs::create_dir_all(&img_dir).unwrap();
    std::fs::write(
        img_dir.join(format!("{md5}_h.dat")),
        encrypt_v2(&jpeg(3000, 7), KEY.as_bytes().try_into().unwrap(), 0x5a),
    )
    .unwrap();
    (root, hub)
}

fn media_request(format: &str) -> weflow_core::services::MessageExportRequest {
    weflow_core::services::MessageExportRequest {
        session_id: "wxid_bob".into(),
        format: format.into(),
        start: None,
        end: None,
        sender: None,
        display_pref: weflow_core::export_msg::names::DisplayPref::Remark,
        excel_compact: false,
    }
}

#[tokio::test]
async fn message_exports_point_at_copied_media_in_every_format_that_has_room_for_it() {
    let (root, hub) = embed_world("embed");
    let opts = weflow_core::api::ApiMediaOptions {
        enabled: true,
        images: true,
        voices: true,
        videos: false,
        emojis: false,
        files: false,
        avatars: None,
    };
    let dir = root.join("exp");
    std::fs::create_dir_all(&dir).unwrap();
    let image_rel = "media/chat/images/aabbccddeeff00112233445566778899.jpg";
    // 以语音消息的发送时间和本地 ID 命名
    let voice_rel = "media/chat/voices/voice_1700000200_4.wav";

    let r = serde_json::to_value(
        hub.export_messages_with_media(&media_request("json"), &dir.join("chat.json"), &opts)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        (
            r["media"]["requested"].as_i64(),
            r["media"]["exported"].as_i64(),
            r["media"]["missing"].as_i64()
        ),
        (Some(3), Some(2), Some(1)),
        "{r}"
    );
    assert!(
        dir.join(image_rel).exists()
            && std::fs::read(dir.join(voice_rel))
                .unwrap()
                .starts_with(b"RIFF")
    );
    assert!(
        !dir.join("media/chat/emojis").exists(),
        "stickers were not asked for"
    );
    let json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("chat.json")).unwrap()).unwrap();
    let content = |t: i64, n: usize| {
        json["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["localType"] == t)
            .nth(n)
            .unwrap()["content"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert_eq!(content(3, 0), image_rel);
    assert_eq!(
        content(3, 1),
        "[图片]",
        "an image that is not on disk keeps its placeholder"
    );
    assert_eq!(content(34, 0), voice_rel);
    assert_eq!(content(1, 0), "hello");
    assert!(
        !content(47, 0).contains("media/"),
        "stickers keep their caption text"
    );

    // chatlab 只能放图片
    hub.export_messages_with_media(
        &media_request("chatlab"),
        &dir.join("chat.chatlab.json"),
        &opts,
    )
    .await
    .unwrap();
    let lab: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("chat.chatlab.json")).unwrap())
            .unwrap();
    let contents: Vec<&str> = lab["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["content"].as_str().unwrap_or(""))
        .collect();
    // 媒体文件夹以输出文件命名（`chat.chatlab.json` 对应 `media/chat.chatlab/`）
    assert!(
        contents.contains(&"media/chat.chatlab/images/aabbccddeeff00112233445566778899.jpg")
            && !contents.iter().any(|c| c.ends_with(".wav")),
        "{contents:?}"
    );

    // txt 的行、weclone 的 `src` 列和 html 的页面数据
    hub.export_messages_with_media(&media_request("txt"), &dir.join("chat.txt"), &opts)
        .await
        .unwrap();
    let txt = std::fs::read_to_string(dir.join("chat.txt")).unwrap();
    assert!(txt.contains(image_rel) && txt.contains(voice_rel));
    hub.export_messages_with_media(&media_request("weclone"), &dir.join("chat.csv"), &opts)
        .await
        .unwrap();
    assert!(std::fs::read_to_string(dir.join("chat.csv"))
        .unwrap()
        .contains(image_rel));
    hub.export_messages_with_media(&media_request("html"), &dir.join("chat.html"), &opts)
        .await
        .unwrap();
    let html = std::fs::read_to_string(dir.join("chat.html")).unwrap();
    assert!(
        html.contains(&format!("\"k\":2,\"s\":\"{image_rel}\""))
            && html.contains(&format!("\"k\":3,\"s\":\"{voice_rel}\"")),
        "the page's data points the picture and the voice message at their files"
    );

    // 不带媒体时什么都不复制，占位文字保留
    let plain_dir = root.join("plain");
    std::fs::create_dir_all(&plain_dir).unwrap();
    hub.export_messages_with_media(
        &media_request("json"),
        &plain_dir.join("chat.json"),
        &weflow_core::api::ApiMediaOptions::default(),
    )
    .await
    .unwrap();
    assert!(!plain_dir.join("media").exists());
}

#[tokio::test]
async fn several_formats_without_media_are_what_each_writes_alone() {
    // #628：读一次、同时写出几种格式，每个文件与该格式单独流式导出时写出的相同
    let (root, hub) = embed_world("formats-alone");
    let (together, alone) = (root.join("together"), root.join("alone"));
    std::fs::create_dir_all(&together).unwrap();
    std::fs::create_dir_all(&alone).unwrap();
    let formats = [
        "txt",
        "json",
        "arkme-json",
        "chatlab",
        "chatlab-jsonl",
        "weclone",
        "sql",
        "html",
    ];
    let outs: Vec<(String, std::path::PathBuf)> = formats
        .iter()
        .map(|f| (f.to_string(), together.join(format!("chat.{f}"))))
        .collect();
    let results = hub
        .export_messages_formats(
            &media_request("txt"),
            &outs,
            &weflow_core::api::ApiMediaOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(results.len(), formats.len());
    for (format, out) in &outs {
        let single = alone.join(out.file_name().unwrap());
        hub.export_messages(&media_request(format), &single)
            .unwrap();
        // 除了写导出时间的那一行（可能落在另一秒），其余都相同
        let written = std::fs::read_to_string(out).unwrap();
        let by_itself = std::fs::read_to_string(&single).unwrap();
        assert_eq!(
            written.lines().count(),
            by_itself.lines().count(),
            "{format}"
        );
        let differing = written
            .lines()
            .zip(by_itself.lines())
            .filter(|(a, b)| a != b)
            .count();
        assert!(differing <= 1, "{format}: {differing} lines differ");
    }
}

#[tokio::test]
async fn several_formats_share_one_media_folder_and_pack_into_one_zip() {
    // #342：消息只读一次，媒体只复制一次，每种格式都指向同一批文件
    let (root, hub) = embed_world("formats-zip");
    let opts = weflow_core::api::ApiMediaOptions {
        enabled: true,
        images: true,
        voices: true,
        ..Default::default()
    };
    let dir = root.join("parts");
    std::fs::create_dir_all(&dir).unwrap();
    let outs: Vec<(String, std::path::PathBuf)> = [
        ("json", "chat.json"),
        ("html", "chat.html"),
        ("txt", "chat.txt"),
    ]
    .iter()
    .map(|(f, name)| (f.to_string(), dir.join(name)))
    .collect();
    let results = serde_json::to_value(
        hub.export_messages_formats(&media_request("json"), &outs, &opts)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(results.as_array().unwrap().len(), 3);
    let image_rel = "media/chat/images/aabbccddeeff00112233445566778899.jpg";
    assert!(dir.join(image_rel).exists());
    for (_, path) in &outs {
        assert!(path.exists(), "{}", path.display());
    }
    for name in ["chat.json", "chat.html"] {
        let text = std::fs::read_to_string(dir.join(name)).unwrap();
        assert!(text.contains(image_rel), "{name} points at the one copy");
    }
    assert_eq!(results[1]["media"], results[0]["media"]);

    let zip = root.join("chat.zip");
    weflow_core::export::zip_folder(&dir, &zip).unwrap();
    let mut archive = zip::ZipArchive::new(std::fs::File::open(&zip).unwrap()).unwrap();
    let mut names: Vec<String> = archive.file_names().map(str::to_string).collect();
    names.sort();
    assert!(
        [
            "chat.html",
            "chat.json",
            "chat.txt",
            image_rel,
            "media/chat/voices/voice_1700000200_4.wav"
        ]
        .iter()
        .all(|n| names.iter().any(|m| m == n)),
        "{names:?}"
    );
    let mut image = Vec::new();
    std::io::Read::read_to_end(&mut archive.by_name(image_rel).unwrap(), &mut image).unwrap();
    assert_eq!(image, std::fs::read(dir.join(image_rel)).unwrap());
}

/// 本地 ID 只在一个消息库内唯一：一个会话在两个库中本地 ID 相同的两条语音复制成两个文件，每次导出的文件名都相同。
#[tokio::test]
async fn voices_of_one_local_id_in_two_message_databases_get_their_own_files() {
    use weflow_native::fixture::{MsgSpec, SessionSpec, VoiceSpec, T0};
    let voice = |server_id: i64, at: i64| MsgSpec {
        server_id,
        ..MsgSpec::text(
            7,
            "wxid_bob",
            at,
            "<voicemsg length=\"1000\" voicelength=\"1000\"/>",
        )
        .of_type(34)
    };
    let (root, hub, _fixture) = common::custom_hub("voice-shards", |f| {
        f.session_db(&[SessionSpec {
            username: "wxid_bob",
            summary: "",
            last_timestamp: T0 + 100,
            unread: 0,
            last_msg_type: 34,
            ..Default::default()
        }]);
        f.message_shard(0, &[("wxid_bob", vec![voice(5000, T0)])]);
        f.message_shard(1, &[("wxid_bob", vec![voice(5001, T0 + 100)])]);
        // 两段不同的录音：同一个音以两种采样率编码
        let row = |svr_id: i64, create_time: i64, rate: i32| VoiceSpec {
            chat: "wxid_bob",
            create_time,
            local_id: 7,
            svr_id,
            data: weflow_silk::testenc::encode_tone(rate),
            index: "0",
        };
        f.media_db(0, &[row(5000, T0, 8000), row(5001, T0 + 100, 24000)]);
    });
    let opts = weflow_core::api::ApiMediaOptions {
        enabled: true,
        voices: true,
        ..Default::default()
    };
    let names = [
        format!("media/chat/voices/voice_{T0}_7.wav"),
        format!("media/chat/voices/voice_{}_7.wav", T0 + 100),
    ];
    let dir = root.join("exp");
    std::fs::create_dir_all(&dir).unwrap();
    for _ in 0..2 {
        hub.export_messages_with_media(&media_request("json"), &dir.join("chat.json"), &opts)
            .await
            .unwrap();
        let json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("chat.json")).unwrap()).unwrap();
        let voices: Vec<&str> = json["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["localType"] == 34)
            .map(|m| m["content"].as_str().unwrap())
            .collect();
        assert_eq!(voices, names, "each message points at its own file");
    }
    let [first, second] = names.map(|n| std::fs::read(dir.join(n)).unwrap());
    assert!(first.starts_with(b"RIFF") && second.starts_with(b"RIFF"));
    assert_ne!(first, second, "each file holds its own message's voice");
}

/// 地址会重定向的表情从重定向的终点下载；从内容看不出格式时，按终点地址的文件名确定格式。
#[tokio::test]
async fn a_redirected_sticker_takes_its_extension_from_the_final_address() {
    use std::io::{Read, Write};
    use weflow_native::fixture::{MsgSpec, SessionSpec, T0};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut request = Vec::new();
            let mut buf = [0u8; 1024];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                match stream.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => request.extend_from_slice(&buf[..n]),
                }
            }
            let response: &[u8] = if request.starts_with(b"GET /sticker ") {
                b"HTTP/1.1 302 Found\r\nLocation: /cdn/real.png\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            } else if request.starts_with(b"GET /cdn/real.png ") {
                b"HTTP/1.1 200 OK\r\nContent-Length: 12\r\nConnection: close\r\n\r\nnot an image"
            } else {
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            };
            let _ = stream.write_all(response);
        }
    });
    let md5 = md5_hex("redirected sticker");
    let sticker = format!("<msg><emoji md5=\"{md5}\" cdnurl=\"http://{addr}/sticker\"/></msg>");
    let (root, hub, _fixture) = common::custom_hub("sticker-redirect", |f| {
        f.session_db(&[SessionSpec {
            username: "wxid_bob",
            summary: "",
            last_timestamp: T0,
            unread: 0,
            last_msg_type: 47,
            ..Default::default()
        }]);
        f.message_shard(
            0,
            &[(
                "wxid_bob",
                vec![MsgSpec::text(1, "wxid_bob", T0, &sticker).of_type(47)],
            )],
        );
    });
    let out = root.join("exported");
    let r = serde_json::to_value(
        hub.export_media(Some("wxid_bob"), &out, "emoji", None, None)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(r["exported"].as_i64(), Some(1), "{r}");
    assert_eq!(
        std::fs::read(out.join(format!("wxid_bob/emojis/{md5}.png"))).unwrap(),
        b"not an image"
    );
}

/// 导出的表情按下载到的内容取扩展名；消息里没有 md5 的表情以地址的 md5 缓存，文件按消息命名；
/// 下载过的表情下次从缓存复制；服务器拒绝或回答为空的表情算作缺少。
#[tokio::test]
async fn exported_stickers_are_named_by_what_they_hold_and_downloaded_once() {
    use std::io::{Read, Write};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use weflow_native::fixture::{MsgSpec, SessionSpec, T0};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let asked = std::sync::Arc::new(AtomicUsize::new(0));
    let counter = asked.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut request = Vec::new();
            let mut buf = [0u8; 1024];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                match stream.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => request.extend_from_slice(&buf[..n]),
                }
            }
            counter.fetch_add(1, Ordering::Relaxed);
            let body: &[u8] = if request.starts_with(b"GET /png ") {
                b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"
            } else if request.starts_with(b"GET /gif ") {
                b"GIF89a\x01\0\x01\0\x80\0\0\0"
            } else {
                b""
            };
            let status = match body {
                b"" if request.starts_with(b"GET /empty ") => "200 OK",
                b"" => "404 Not Found",
                _ => "200 OK",
            };
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(body);
        }
    });
    let [png, missing, empty] = ["sticker png", "sticker missing", "sticker empty"].map(md5_hex);
    let sticker = |md5: Option<&str>, path: &str| {
        let md5 = md5.map(|m| format!(" md5=\"{m}\"")).unwrap_or_default();
        format!("<msg><emoji{md5} cdnurl=\"http://{addr}/{path}\"/></msg>")
    };
    let (root, hub, _fixture) = common::custom_hub("sticker-kinds", |f| {
        f.session_db(&[SessionSpec {
            username: "wxid_bob",
            summary: "",
            last_timestamp: T0 + 3,
            unread: 0,
            last_msg_type: 47,
            ..Default::default()
        }]);
        f.message_shard(
            0,
            &[(
                "wxid_bob",
                vec![
                    MsgSpec::text(1, "wxid_bob", T0, &sticker(Some(&png), "png")).of_type(47),
                    MsgSpec::text(2, "wxid_bob", T0 + 1, &sticker(None, "gif")).of_type(47),
                    MsgSpec::text(3, "wxid_bob", T0 + 2, &sticker(Some(&missing), "missing"))
                        .of_type(47),
                    MsgSpec::text(4, "wxid_bob", T0 + 3, &sticker(Some(&empty), "empty"))
                        .of_type(47),
                ],
            )],
        );
    });
    let mut names = Vec::new();
    for round in ["first", "second"] {
        let out = root.join(round);
        let r = serde_json::to_value(
            hub.export_media(Some("wxid_bob"), &out, "emoji", None, None)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            (r["exported"].as_i64(), r["missing"].as_i64()),
            (Some(2), Some(2)),
            "{r}"
        );
        assert_eq!(r["missingByKind"]["emoji"], 2, "{r}");
        let mut files: Vec<String> = std::fs::read_dir(out.join("wxid_bob/emojis"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        files.sort();
        names.push(files);
    }
    let mut want = [format!("{png}.png"), format!("emoji_{}_2.gif", T0 + 1)];
    want.sort();
    assert_eq!(names[0], want);
    assert_eq!(names[1], names[0]);
    assert_eq!(
        asked.load(Ordering::Relaxed),
        6,
        "the second export downloads only what it could not get the first time"
    );
}

/// `chat emoji` 统计下载失败的表情（#923）：服务器拒绝的表情计入 `failed`，不在 `files` 中。
#[tokio::test]
async fn chat_emoji_counts_the_stickers_it_could_not_download() {
    use std::io::{Read, Write};
    use weflow_native::fixture::{MsgSpec, SessionSpec, T0};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut request = Vec::new();
            let mut buf = [0u8; 1024];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                match stream.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => request.extend_from_slice(&buf[..n]),
                }
            }
            let response: &[u8] = if request.starts_with(b"GET /ok ") {
                b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\nGIF89a"
            } else {
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            };
            let _ = stream.write_all(response);
        }
    });
    let [ok, missing] = ["sticker ok", "sticker missing"].map(md5_hex);
    let sticker = |md5: &str, path: &str| {
        format!("<msg><emoji md5=\"{md5}\" cdnurl=\"http://{addr}/{path}\"/></msg>")
    };
    let (root, hub, _fixture) = common::custom_hub("chat-emoji-failed", |f| {
        f.session_db(&[SessionSpec {
            username: "wxid_bob",
            summary: "",
            last_timestamp: T0,
            unread: 0,
            last_msg_type: 47,
            ..Default::default()
        }]);
        f.message_shard(
            0,
            &[(
                "wxid_bob",
                vec![
                    MsgSpec::text(1, "wxid_bob", T0, &sticker(&ok, "ok")).of_type(47),
                    MsgSpec::text(2, "wxid_bob", T0 + 1, &sticker(&missing, "missing")).of_type(47),
                ],
            )],
        );
    });
    let out = root.join("stickers");
    let r = serde_json::to_value(hub.emoji_download("wxid_bob", &out).await.unwrap()).unwrap();
    assert_eq!(r["found"], 2, "{r}");
    assert_eq!(r["downloaded"], 1, "{r}");
    assert_eq!(r["failed"], 1, "{r}");
    let files = r["files"].as_array().unwrap();
    assert_eq!(files.len(), 1, "{r}");
    assert_eq!(files[0]["md5"], ok.as_str());
    assert!(out.join(format!("{ok}.gif")).is_file());
}

/// 微信的媒体索引（`hardlink.db`）只是会话文件夹之外的补充（#651）：它指向更好的版本时用它的，
/// 只有它知道的图片也能找到，其余情况保留文件夹找到的，索引里没有记录的大量图片也是这样。
#[test]
fn the_media_index_adds_to_what_the_folders_hold() {
    use weflow_native::fixture::{Fixture, HardlinkSpec};
    let (root, hub, account, img_dir) = setup("img-hardlink");
    let key: [u8; 16] = KEY.as_bytes().try_into().unwrap();
    let talker = md5_hex("wxid_bob");
    // 不是消息所在月份的月份文件夹
    let elsewhere = account.join("msg/attach").join(&talker).join("2020-01/Img");
    std::fs::create_dir_all(&elsewhere).unwrap();
    let put = |dir: &std::path::Path, name: &str, image: &[u8]| {
        std::fs::write(dir.join(name), encrypt_v2(image, &key, 0x5a)).unwrap();
    };
    // 四种情况各有：md5、文件夹里的文件、索引指向别处的文件、期望得到的图片
    let [only_thumb, tie, no_row, only_linked] = ["thumb", "tie", "no-row", "linked"].map(md5_hex);
    let (thumb, original, listed, renamed, plain, hd) = (
        jpeg(1200, 1),
        jpeg(2400, 2),
        jpeg(2500, 3),
        jpeg(2600, 4),
        jpeg(2700, 5),
        jpeg(2800, 6),
    );
    put(&img_dir, &format!("{only_thumb}_t.dat"), &thumb);
    put(&elsewhere, &format!("{only_thumb}.dat"), &original);
    put(&img_dir, &format!("{tie}.dat"), &listed);
    put(&elsewhere, "0123456789abcdef0123456789abcdef.dat", &renamed);
    put(&img_dir, &format!("{no_row}.dat"), &plain);
    put(&elsewhere, &format!("{only_linked}_h.dat"), &hd);
    let file = |md5: &str| format!("{md5}.dat");
    let hd_file = format!("{only_linked}_h.dat");
    Fixture::open(&root.join("data"), "wxid_me_ab12").hardlink_db(&[
        HardlinkSpec::image(&only_thumb, &file(&only_thumb), &talker, "2020-01"),
        HardlinkSpec::image(
            &tie,
            "0123456789abcdef0123456789abcdef.dat",
            &talker,
            "2020-01",
        ),
        HardlinkSpec::image(&only_linked, &hd_file, &talker, "2020-01"),
        // 文件已不在的行不起作用
        HardlinkSpec::image(
            &no_row,
            "fedcba9876543210fedcba9876543210_h.dat",
            &talker,
            "2020-01",
        ),
    ]);

    for (md5, expected, is_thumb, why) in [
        (
            &only_thumb,
            &original,
            false,
            "the index's original beats the folder's thumbnail",
        ),
        (
            &tie,
            &listed,
            false,
            "what the folders find is kept when the index has nothing better",
        ),
        (
            &no_row,
            &plain,
            false,
            "an image the index has no file for is found in the folders",
        ),
        (
            &only_linked,
            &hd,
            false,
            "an image only the index knows is found",
        ),
    ] {
        let r = hub.image_decrypt(&ImagePayload {
            session_id: Some("wxid_bob".into()),
            image_md5: Some(md5.clone()),
            create_time: Some(1_700_000_000),
            prefer_file_path: true,
            ..Default::default()
        });
        assert!(r.is_ok(), "{why}: {:?}", r.error);
        assert_eq!(
            &std::fs::read(r.local_path.unwrap()).unwrap(),
            expected,
            "{why}"
        );
        assert_eq!(r.is_thumb, Some(is_thumb), "{why}");
    }

    // 索引整个读一次，微信改动它之后再重读
    let later = md5_hex("later");
    let later_image = jpeg(2900, 7);
    put(&elsewhere, &file(&later), &later_image);
    let later_payload = ImagePayload {
        session_id: Some("wxid_bob".into()),
        image_md5: Some(later.clone()),
        create_time: Some(1_700_000_000),
        prefer_file_path: true,
        ..Default::default()
    };
    assert_eq!(
        hub.image_decrypt(&later_payload).failure_kind,
        Some("not_found")
    );
    Fixture::open(&root.join("data"), "wxid_me_ab12").hardlink_db(&[HardlinkSpec::image(
        &later,
        &file(&later),
        &talker,
        "2020-01",
    )]);
    let r = hub.image_decrypt(&later_payload);
    assert!(r.is_ok(), "{:?}", r.error);
    assert_eq!(std::fs::read(r.local_path.unwrap()).unwrap(), later_image);
}

/// 文件名与消息的 md5 不同的视频，在月份文件夹里按 md5 找不到，由微信的媒体索引给出它的位置（#651）。
/// 月份文件夹里找得到的视频，仍用文件夹里的那个。
#[test]
fn a_video_the_folders_miss_is_found_through_the_media_index() {
    use weflow_native::fixture::{Fixture, HardlinkSpec, MsgSpec};
    let (root, hub, account, _img_dir) = setup("video-hardlink");
    let at = 1_700_000_000;
    let month = weflow_core::image::year_month_from_create_time(Some(at));
    let folder = account.join("msg/video").join(&month);
    std::fs::create_dir_all(&folder).unwrap();
    let (renamed, listed) = (md5_hex("renamed"), md5_hex("listed"));
    let xml =
        |md5: &str| format!("<msg><videomsg md5=\"{md5}\" length=\"9\" playlength=\"1\" /></msg>");
    let fixture = Fixture::open(&root.join("data"), "wxid_me_ab12");
    fixture.message_shard(
        2,
        &[(
            "wxid_bob",
            vec![
                MsgSpec::text(20, "wxid_bob", at, &xml(&renamed)).of_type(43),
                MsgSpec::text(21, "wxid_bob", at + 1, &xml(&listed)).of_type(43),
            ],
        )],
    );
    // 第一条在磁盘上用的是另一个名字，封面在它旁边；第二条用的是它的 md5
    let other = "ffeeddccbbaa99887766554433221100";
    std::fs::write(folder.join(format!("{other}.mp4")), b"renamed video").unwrap();
    std::fs::write(folder.join(format!("{other}.jpg")), b"\xFF\xD8cover").unwrap();
    std::fs::write(folder.join(format!("{listed}.mp4")), b"listed video").unwrap();
    std::fs::write(
        folder.join("00112233445566778899aabbccddeeff.mp4"),
        b"elsewhere",
    )
    .unwrap();
    let other_file = format!("{other}.mp4");
    fixture.hardlink_db(&[
        HardlinkSpec::video(&renamed, &other_file, &month),
        HardlinkSpec::video(&listed, "00112233445566778899aabbccddeeff.mp4", &month),
    ]);

    let found = hub
        .video_files_for_message("wxid_bob", "20", Some(at))
        .unwrap();
    assert_eq!(std::fs::read(&found.video).unwrap(), b"renamed video");
    assert_eq!(found.cover, Some(folder.join(format!("{other}.jpg"))));
    let info = hub
        .video_info(&renamed, true, weflow_core::video::PosterFormat::DataUrl)
        .unwrap();
    assert!(info.exists);
    assert!(info
        .cover_url
        .unwrap()
        .starts_with("data:image/jpeg;base64,"));

    let kept = hub
        .video_files_for_message("wxid_bob", "21", Some(at + 1))
        .unwrap();
    assert_eq!(std::fs::read(&kept.video).unwrap(), b"listed video");
    // 以 md5 命名、放在月份文件夹里的视频直接找到，不必查媒体索引；哪里都没有的视频不在这台电脑上
    let direct = hub
        .video_info(&listed, false, weflow_core::video::PosterFormat::FileUrl)
        .unwrap();
    assert!(direct.exists);
    assert!(direct.video_url.is_some_and(|u| u.contains(&listed)));
    assert_eq!((direct.cover_url, direct.thumb_url), (None, None));
    let missing = hub
        .video_info(
            &md5_hex("missing"),
            true,
            weflow_core::video::PosterFormat::DataUrl,
        )
        .unwrap();
    assert!(!missing.exists);
}

/// 媒体导出既复制放在消息发送月份文件夹里的视频，也复制放在别的月份文件夹里的视频。
#[tokio::test]
async fn video_exports_find_videos_in_their_month_and_in_others() {
    use weflow_native::fixture::{Fixture, MsgSpec};
    let (root, hub, account, _img_dir) = setup("video-export");
    let at = 1_700_000_000;
    let month = weflow_core::image::year_month_from_create_time(Some(at));
    let (in_month, elsewhere, gone) = (md5_hex("in month"), md5_hex("elsewhere"), md5_hex("gone"));
    let xml =
        |md5: &str| format!("<msg><videomsg md5=\"{md5}\" length=\"9\" playlength=\"1\" /></msg>");
    Fixture::open(&root.join("data"), "wxid_me_ab12").message_shard(
        2,
        &[(
            "wxid_bob",
            vec![
                MsgSpec::text(20, "wxid_bob", at, &xml(&in_month)).of_type(43),
                MsgSpec::text(21, "wxid_bob", at + 1, &xml(&elsewhere)).of_type(43),
                MsgSpec::text(22, "wxid_bob", at + 2, &xml(&gone)).of_type(43),
            ],
        )],
    );
    let videos = account.join("msg/video");
    for (folder, md5, bytes) in [
        (month.as_str(), &in_month, &b"in month"[..]),
        ("2020-01", &elsewhere, b"elsewhere"),
    ] {
        std::fs::create_dir_all(videos.join(folder)).unwrap();
        std::fs::write(videos.join(folder).join(format!("{md5}.mp4")), bytes).unwrap();
    }

    let out = root.join("exported");
    let r = serde_json::to_value(
        hub.export_media(Some("wxid_bob"), &out, "video", None, None)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        (
            r["found"].as_i64(),
            r["exported"].as_i64(),
            r["missing"].as_i64()
        ),
        (Some(3), Some(2), Some(1)),
        "{r}"
    );
    let copied = out.join("wxid_bob/videos");
    assert_eq!(
        std::fs::read(copied.join(format!("{in_month}.mp4"))).unwrap(),
        b"in month"
    );
    assert_eq!(
        std::fs::read(copied.join(format!("{elsewhere}.mp4"))).unwrap(),
        b"elsewhere"
    );
}

/// 文件消息的文件复制到 `files/<month>/` 下，与微信存放的位置一致：
/// 先经微信的媒体索引查找，找不到时按文件名在发送的月份里找。不同月份的同名文件分开存放，发了两次的文件只复制一次，
/// 磁盘上没有的计为缺失（#694）。
#[tokio::test]
async fn file_messages_copy_their_files() {
    use weflow_native::fixture::{HardlinkSpec, MsgSpec, SessionSpec, T0};
    let (indexed, unindexed, gone) = (md5_hex("indexed"), md5_hex("unindexed"), md5_hex("gone"));
    let file = |name: &str, md5: &str| {
        format!(
            "<msg><appmsg><title>{name}</title><type>6</type><appattach><totallen>5</totallen>\
             <fileext>pdf</fileext></appattach><md5>{md5}</md5></appmsg></msg>"
        )
    };
    // 第二条在一个半月后发送，在另一个月份文件夹里
    let later = T0 + 45 * 86_400;
    let (root, hub, fixture) = common::custom_hub_with(
        "files",
        |f| {
            f.session_db(&[SessionSpec {
                username: "wxid_bob",
                summary: "",
                last_timestamp: later,
                unread: 0,
                last_msg_type: 49,
                ..Default::default()
            }]);
            f.message_shard(
                0,
                &[(
                    "wxid_bob",
                    vec![
                        MsgSpec::text(1, "wxid_bob", T0, &file("report.pdf", &indexed)).of_type(49),
                        MsgSpec::text(2, "wxid_bob", later, &file("report.pdf", &unindexed))
                            .of_type(49),
                        MsgSpec::text(3, "wxid_bob", later + 1, &file("gone.pdf", &gone))
                            .of_type(49),
                        MsgSpec::text(4, "wxid_me", later + 2, &file("report.pdf", &indexed))
                            .of_type(49),
                        MsgSpec::text(5, "wxid_bob", later + 3, "hello"),
                    ],
                )],
            );
        },
        |_| {},
    );
    let month = |t: i64| weflow_core::image::year_month_from_create_time(Some(t));
    let (first, second) = (month(T0), month(later));
    assert_ne!(first, second);
    // 索引里有的那个文件放在与发送时间不符的月份文件夹里
    let files = fixture.account_dir.join("msg/file");
    for (dir, body) in [("2019-01", "first"), (second.as_str(), "second")] {
        std::fs::create_dir_all(files.join(dir)).unwrap();
        std::fs::write(files.join(dir).join("report.pdf"), body).unwrap();
    }
    fixture.hardlink_db(&[HardlinkSpec::file(&indexed, "report.pdf", "2019-01")]);

    let dir = root.join("exp");
    let opts = weflow_core::api::ApiMediaOptions {
        enabled: true,
        files: true,
        ..Default::default()
    };
    let r = serde_json::to_value(
        hub.export_messages_with_media(&media_request("html"), &dir.join("chat.html"), &opts)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        (
            r["media"]["requested"].as_i64(),
            r["media"]["exported"].as_i64(),
            r["media"]["missing"].as_i64()
        ),
        (Some(4), Some(3), Some(1)),
        "{r}"
    );
    let copied =
        |rel: &str| std::fs::read_to_string(dir.join("media/chat/files").join(rel)).unwrap();
    assert_eq!(copied("2019-01/report.pdf"), "first");
    assert_eq!(copied(&format!("{second}/report.pdf")), "second");

    let html = std::fs::read_to_string(dir.join("chat.html")).unwrap();
    let open = "<script id=\"wf-data\" type=\"application/json\">";
    let start = html.find(open).unwrap() + open.len();
    let end = start + html[start..].find("</script>").unwrap();
    let data: serde_json::Value = serde_json::from_str(&html[start..end]).unwrap();
    let msgs = data["msgs"].as_array().unwrap();
    let paths: Vec<Option<&str>> = msgs.iter().map(|m| m["s"].as_str()).collect();
    assert_eq!(
        paths,
        [
            Some("media/chat/files/2019-01/report.pdf"),
            Some(format!("media/chat/files/{second}/report.pdf").as_str()),
            None,
            Some("media/chat/files/2019-01/report.pdf"),
            None,
        ]
    );
    assert!(
        msgs[..4].iter().all(|m| m["k"] == 6 && m["n"].is_string()),
        "{msgs:?}"
    );
    assert_eq!(msgs[2]["n"], "gone.pdf", "a file not copied keeps its card");

    // `export media --type file`：同样的文件，放在会话的文件夹下
    let out = root.join("media-out");
    let r = hub
        .export_media(Some("wxid_bob"), &out, "file", None, None)
        .await
        .unwrap();
    let r = serde_json::to_value(r).unwrap();
    assert_eq!(
        (
            r["found"].as_i64(),
            r["exported"].as_i64(),
            r["missing"].as_i64()
        ),
        (Some(4), Some(3), Some(1)),
        "{r}"
    );
    assert_eq!(
        std::fs::read_to_string(out.join("wxid_bob/files/2019-01/report.pdf")).unwrap(),
        "first"
    );
}

/// HTML 页面上的头像（#700）：先用微信在本机保存的副本；其余的从联系人的头像地址下载，要求不下载时除外；
/// 两者都没有的保留页面上的首字母。
#[tokio::test]
async fn html_pages_carry_the_avatars() {
    use std::io::{Read, Write};
    use weflow_native::fixture::{ContactSpec, MsgSpec, SessionSpec, T0};
    let (local, remote) = (jpeg(200, 1), jpeg(300, 2));
    // 联系人表中的头像地址指向这个服务器，它对每个请求都回答 `remote`
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/avatar.jpg", listener.local_addr().unwrap());
    let served = remote.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut request = Vec::new();
            let mut buf = [0u8; 1024];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                match stream.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => request.extend_from_slice(&buf[..n]),
                }
            }
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                served.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&served);
        }
    });
    let (root, hub, fixture) = common::custom_hub_with(
        "avatars",
        |f| {
            f.session_db(&[SessionSpec {
                username: "wxid_bob",
                summary: "",
                last_timestamp: T0 + 2,
                unread: 0,
                last_msg_type: 1,
                ..Default::default()
            }]);
            f.message_shard(
                0,
                &[(
                    "wxid_bob",
                    vec![
                        MsgSpec::text(1, "wxid_bob", T0, "hi"),
                        MsgSpec::text(2, "wxid_me", T0 + 1, "hello"),
                        MsgSpec::text(3, "wxid_bob", T0 + 2, "bye"),
                    ],
                )],
            );
        },
        |_| {},
    );
    // 本机保存了 Bob 的头像；账号所有者只有头像地址
    fixture.head_image_db(&[("wxid_bob", &local)]);
    let me = ContactSpec {
        avatar: &address,
        ..ContactSpec::new("wxid_me", 1, "Me")
    };
    fixture.contact_db(&[ContactSpec::new("wxid_bob", 1, "Bob"), me], &[]);

    let users = |html: &str| -> Vec<(String, String)> {
        let open = "<script id=\"wf-data\" type=\"application/json\">";
        let start = html.find(open).unwrap() + open.len();
        let end = start + html[start..].find("</script>").unwrap();
        let data: serde_json::Value = serde_json::from_str(&html[start..end]).unwrap();
        data["users"]
            .as_array()
            .unwrap()
            .iter()
            .map(|u| {
                (
                    u[0].as_str().unwrap().to_string(),
                    u[1].as_str().unwrap().to_string(),
                )
            })
            .collect()
    };
    let export = |name: &'static str, source| {
        let dir = root.join(name);
        let hub = &hub;
        async move {
            let opts = weflow_core::api::ApiMediaOptions {
                enabled: true,
                avatars: Some(source),
                ..Default::default()
            };
            hub.export_messages_with_media(&media_request("html"), &dir.join("chat.html"), &opts)
                .await
                .unwrap();
            (
                dir.clone(),
                std::fs::read_to_string(dir.join("chat.html")).unwrap(),
            )
        }
    };

    let (dir, html) = export("downloaded", weflow_core::api::AvatarSource::Download).await;
    let got = users(&html);
    assert_eq!(got.len(), 2, "{got:?}");
    assert!(
        got.iter()
            .all(|(_, path)| path.starts_with("media/chat/avatars/") && path.ends_with(".jpg")),
        "{got:?}"
    );
    let files: Vec<Vec<u8>> = got
        .iter()
        .map(|(_, p)| std::fs::read(dir.join(p)).unwrap())
        .collect();
    assert!(
        files.contains(&local) && files.contains(&remote),
        "Bob's kept copy and the user's downloaded one"
    );

    let (_, html) = export("kept", weflow_core::api::AvatarSource::Local).await;
    let got = users(&html);
    let with: Vec<&str> = got
        .iter()
        .filter(|(_, p)| !p.is_empty())
        .map(|(n, _)| n.as_str())
        .collect();
    assert_eq!(
        with.len(),
        1,
        "only Bob's kept copy, nothing downloaded: {got:?}"
    );
}

/// 列表的 HTML 页面（#704）：`export sessions` 在每个会话的 `username` 之后写出它的名字，列表各行的头像放在页面旁的
/// `media/<out name>/avatars/`，先用微信在本机保存的副本。
#[tokio::test]
async fn list_pages_name_the_sessions_and_carry_their_avatars() {
    use weflow_native::fixture::{ContactSpec, SessionSpec, T0};
    let local = jpeg(200, 3);
    let (root, hub, fixture) = common::custom_hub_with(
        "list-avatars",
        |f| {
            let session = |username, at| SessionSpec {
                username,
                summary: "",
                last_timestamp: at,
                unread: 0,
                last_msg_type: 1,
                ..Default::default()
            };
            f.session_db(&[session("wxid_bob", T0 + 1), session("wxid_stranger", T0)]);
        },
        |_| {},
    );
    fixture.head_image_db(&[("wxid_bob", &local)]);
    fixture.contact_db(&[ContactSpec::new("wxid_bob", 1, "Bob")], &[]);

    let sessions = hub.sessions_with_names().unwrap();
    let rows = sessions.as_array().unwrap();
    let name_of = |user: &str| {
        let row = rows.iter().find(|r| r["username"] == user).unwrap();
        let keys: Vec<&String> = row.as_object().unwrap().keys().collect();
        assert_eq!(keys[..2], ["username", "display_name"], "{row}");
        row["display_name"].clone()
    };
    assert_eq!(name_of("wxid_bob"), "Bob");
    assert_eq!(
        name_of("wxid_stranger"),
        "wxid_stranger",
        "no contact: the username"
    );

    let out = root.join("lists").join("sessions.html");
    let users = vec!["wxid_bob".to_string(), "wxid_stranger".to_string()];
    let avatars = hub
        .export_list_avatars(users, &out, weflow_core::api::AvatarSource::Local)
        .await
        .unwrap();
    assert_eq!(avatars.len(), 1, "only Bob's kept copy: {avatars:?}");
    let path = &avatars["wxid_bob"];
    assert!(path.starts_with("media/sessions/avatars/"), "{path}");
    assert_eq!(std::fs::read(root.join("lists").join(path)).unwrap(), local);
}
