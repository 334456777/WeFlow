//! 获取图片密钥：`kvcomm` 文件夹中的 code、样本缩略图，以及哪一对密钥算作已验证。
#![expect(clippy::unwrap_used, reason = "测试辅助函数用 panic 让测试失败")]

mod common;

use std::fs::{self, FileTimes};
use std::path::Path;
use std::time::{Duration, SystemTime};

use aes::cipher::{Array, BlockCipherEncrypt, KeyInit};
use weflow_core::image_keys::{
    account_identities, acquire_image_keys, check_memory_key, collect_codes, memory_ciphertexts,
    memory_samples, MemoryKeyCheck,
};
use weflow_core::keys::{derive_image_keys, scan_templates};

fn jpeg() -> Vec<u8> {
    let mut output = Vec::new();
    let pixels: Vec<u8> = (0..32 * 32 * 3)
        .map(|n| u8::try_from(n * 17 % 256).unwrap())
        .collect();
    jpeg_encoder::Encoder::new(&mut output, 90)
        .encode(&pixels, 32, 32, jpeg_encoder::ColorType::Rgb)
        .unwrap();
    output
}

/// V2 `.dat` 的文件头。
const V2_MAGIC: [u8; 6] = [7, 8, 0x56, 0x32, 8, 7];
/// V1 `.dat` 的文件头。
const V1_MAGIC: [u8; 6] = [7, 8, 0x56, 0x31, 8, 7];
/// V1 `.dat` 固定的 AES 密钥。
const V1_KEY: &[u8; 16] = b"cfcd208495d565ef";

/// 用由 `code` 和 `identity` 推导出的密钥加密的 V2 缩略图。
fn encrypt(plain: &[u8], code: u32, identity: &str, xor_len: usize) -> Vec<u8> {
    let (xor, aes) = derive_image_keys(code.into(), identity);
    seal(V2_MAGIC, &aes, xor, plain, xor_len)
}

/// 按 `.dat` 的布局加密 `plain`：文件头 `magic`，用 `key` 加密的第一个块和填充块，原样的中段，
/// 最后 `xor_len` 个字节与 `xor` 异或。
fn seal(magic: [u8; 6], key: &[u8; 16], xor: u8, plain: &[u8], xor_len: usize) -> Vec<u8> {
    let cipher = aes::Aes128::new(key.into());
    let mut output = magic.to_vec();
    output.extend_from_slice(&16i32.to_le_bytes());
    output.extend_from_slice(&i32::try_from(xor_len).unwrap().to_le_bytes());
    output.push(1);
    let mut block = Array::try_from(&plain[..16]).unwrap();
    cipher.encrypt_block(&mut block);
    output.extend_from_slice(&block);
    let mut padding = Array::from([16; 16]);
    cipher.encrypt_block(&mut padding);
    output.extend_from_slice(&padding);
    output.extend_from_slice(&plain[16..plain.len() - xor_len]);
    output.extend(plain[plain.len() - xor_len..].iter().map(|b| b ^ xor));
    output
}

fn sample(dir: &Path, name: &str, code: u32, wxid: &str, xor_len: usize) {
    fs::create_dir_all(dir).unwrap();
    fs::write(dir.join(name), encrypt(&jpeg(), code, wxid, xor_len)).unwrap();
}

/// `key image-mem` 在内存中找到的图片 AES 密钥的原始字节，即派生出的密钥的 ASCII 字符。
fn memory_key(code: u32, wxid: &str) -> [u8; 16] {
    derive_image_keys(code.into(), wxid).1
}

/// 不带 `--ciphertext` 的 `key image-mem`：用最新几张缩略图的首块搜索内存，只有一张缩略图能用这个密钥和尾段给出的
/// XOR 密钥整张解码，或者两张缩略图的首块都能用它解密时，才采用这个密钥（#853）。
#[test]
fn memory_scan_takes_a_key_only_once_the_samples_confirm_it() {
    let root = common::temp_dir("image-memory-samples");
    assert_eq!(
        memory_samples(&root).unwrap_err().code,
        "image_key_no_template"
    );
    sample(&root.join("a"), "1_t.dat", 123, "wxid_me", 64);
    let (xor, _) = derive_image_keys(123, "wxid_me");
    let key = memory_key(123, "wxid_me");
    let samples = memory_samples(&root).unwrap();
    assert_eq!(memory_ciphertexts(&samples), [samples[0].cipher]);
    assert_eq!(
        check_memory_key(&samples, &key),
        Some(MemoryKeyCheck::DecodedWithXor(xor))
    );
    assert_eq!(
        check_memory_key(&samples, &memory_key(124, "wxid_me")),
        None
    );

    // 没有异或的尾段：一张缩略图确认不了密钥，两张首块不同的可以
    let bare = common::temp_dir("image-memory-no-tail");
    sample(&bare, "1_t.dat", 123, "wxid_me", 0);
    assert_eq!(
        check_memory_key(&memory_samples(&bare).unwrap(), &key),
        None
    );
    // 另一个首块：JFIF 的像素密度不同
    let mut other = jpeg();
    other[15] ^= 2;
    fs::write(bare.join("2_t.dat"), encrypt(&other, 123, "wxid_me", 0)).unwrap();
    assert_eq!(
        check_memory_key(&memory_samples(&bare).unwrap(), &key),
        Some(MemoryKeyCheck::FirstBlocks(2))
    );
}

/// 核对时重新从磁盘读样本，而找到样本之后它可能已被换掉（`key image-mem` 在两者之间要搜索整个微信进程的内存）：
/// 换成 V1 文件、未加密的 JPEG 或没有 XOR 尾段的 V2 文件后，即使能得出同一张 JPEG，也不算用尾段确认了密钥。
#[test]
fn a_sample_swapped_after_the_scan_does_not_confirm_the_key() {
    let root = common::temp_dir("image-memory-swapped");
    sample(&root, "1_t.dat", 123, "wxid_me", 64);
    let (xor, _) = derive_image_keys(123, "wxid_me");
    let key = memory_key(123, "wxid_me");
    let samples = memory_samples(&root).unwrap();
    assert_eq!(
        check_memory_key(&samples, &key),
        Some(MemoryKeyCheck::DecodedWithXor(xor))
    );
    for (kind, swapped) in [
        ("V1", seal(V1_MAGIC, V1_KEY, xor, &jpeg(), 64)),
        ("unencrypted JPEG", jpeg()),
        (
            "V2 without an XOR tail",
            encrypt(&jpeg(), 123, "wxid_me", 0),
        ),
    ] {
        fs::write(&samples[0].path, swapped).unwrap();
        assert_eq!(check_memory_key(&samples, &key), None, "{kind}");
    }
}

#[test]
fn collection_preserves_loose_sources_and_rejects_unrelated_tokens() {
    let root = common::temp_dir("image-codes");
    let dirs = [root.join("net/kvcomm"), root.join("net_1/kvcomm")];
    for dir in &dirs {
        fs::create_dir_all(dir).unwrap();
    }
    for name in [
        "key_123_456.statistic",
        "key_000123_suffix",
        "other_999",
        "key_0_4294967296_-2_+3_１２",
    ] {
        fs::write(dirs[0].join(name), []).unwrap();
    }
    fs::create_dir_all(dirs[0].join("key_789")).unwrap();
    fs::write(dirs[1].join("key_prefix_123_tail"), []).unwrap();
    let mut input = dirs.to_vec();
    input.push(dirs[0].clone());
    input.push(root.join("missing"));
    let result = collect_codes(&input);
    assert_eq!(result.readable_directories, 2);
    assert_eq!(result.errors.len(), 1);
    assert_eq!(
        result.candidates.iter().map(|c| c.code).collect::<Vec<_>>(),
        [123, 456]
    );
    assert_eq!(result.candidates[0].sources.len(), 3);
    assert!(result
        .candidates
        .iter()
        .flat_map(|c| &c.sources)
        .all(|s| s.parsing == "loose_decimal_tokens"));
    input.reverse();
    assert_eq!(
        serde_json::to_value(result).unwrap(),
        serde_json::to_value(collect_codes(&input)).unwrap()
    );
}

#[test]
fn selected_account_is_deduplicated_and_siblings_are_excluded() {
    let root = common::temp_dir("image-identities");
    fs::create_dir_all(root.join("wxid_other_suffix")).unwrap();
    let identities = account_identities(&root.join("wxid_me_suffix"), Some("wxid_me"));
    assert_eq!(identities.into_iter().collect::<Vec<_>>(), ["wxid_me"]);
    // 配置的 wxid 写成账号目录的路径，包括以 `..` 结尾的：账号目录名仍在其中（#1663）
    fs::create_dir_all(root.join("wxid_me_suffix/msg")).unwrap();
    for path in ["wxid_me_suffix/", "wxid_me_suffix/msg/.."] {
        let account = root.join(path);
        let identities = account_identities(&account, account.to_str());
        assert!(identities.contains("wxid_me"), "{path}: {identities:?}");
    }
    assert_eq!(
        account_identities(Path::new("/private/custom"), Some("plain-id")).len(),
        2
    );
}

/// md5(code + `id`) 推导出的图片密钥，`id` 原样参与计算。
fn keys_of(code: u32, id: &str) -> (u8, [u8; 16]) {
    use md5::{Digest, Md5};
    let hex: String = Md5::digest(format!("{code}{id}"))
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let aes = hex.as_bytes()[..16].try_into().unwrap();
    (u8::try_from(code & 0xff).unwrap(), aes)
}

/// 自己取名的微信号（#1669）：账号 `id` 的缩略图用 md5(code + id) 推导的密钥加密时，档案里的 wxid 写成 id、
/// 账号目录名、目录的路径或者不写，都推得出这对密钥。id 里有下划线、目录没有后缀时也一样。
#[test]
fn an_account_named_by_its_owner_derives_the_key_from_its_id() {
    let root = common::temp_dir("image-key-named");
    let dir = root.join("kvcomm");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("key_123_suffix"), []).unwrap();
    for (id, folder) in [
        ("lily", "lily_ab12"),
        ("lily_1998", "lily_1998_ab12"),
        ("a_b_c", "a_b_c_ab12"),
        ("wxid_abc", "wxid_abc_ab12"),
        ("lily", "lily"),
    ] {
        let account = root.join(folder);
        let (xor, aes) = keys_of(123, id);
        fs::create_dir_all(&account).unwrap();
        fs::write(
            account.join("a_t.dat"),
            seal(V2_MAGIC, &aes, xor, &jpeg(), 64),
        )
        .unwrap();
        for configured in [Some(id), Some(folder), account.to_str(), None] {
            let keys = acquire_image_keys(std::slice::from_ref(&dir), &account, configured, 100);
            let keys = keys.unwrap_or_else(|err| panic!("{folder} as {configured:?}: {err:?}"));
            assert_eq!(
                keys.image_aes_key.as_deref(),
                std::str::from_utf8(&aes).ok(),
                "{folder} as {configured:?}"
            );
            assert_eq!(keys.image_xor_key, Some(xor), "{folder} as {configured:?}");
            assert!(keys.verified, "{folder} as {configured:?}");
        }
    }
    // 试的是账号自己的写法：不把 `lily_1998` 当成带后缀的 `lily`，也不把路径当成 id
    let account = root.join("lily_1998_ab12");
    for configured in [Some("lily_1998"), account.to_str()] {
        let identities = account_identities(&account, configured);
        assert!(identities.contains("lily_1998"), "{identities:?}");
        assert!(
            !identities.contains("lily") && !identities.iter().any(|id| id.contains(['/', '\\'])),
            "{identities:?}"
        );
    }
}

#[test]
fn templates_select_newest_valid_after_scanning_and_report_truncation() {
    let root = common::temp_dir("image-template-budget");
    for n in 0..40 {
        let name = format!("{n:03}_t.dat");
        sample(&root, &name, 123, "wxid_me", 64);
        fs::File::options()
            .write(true)
            .open(root.join(name))
            .unwrap()
            .set_times(
                FileTimes::new().set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(n)),
            )
            .unwrap();
    }
    fs::write(root.join("bad_t.dat"), [7, 8, 0x56, 0x32, 8, 7]).unwrap();
    fs::write(root.join("other_t.dat"), b"not a V2 image").unwrap();
    fs::write(root.join("tiny_t.dat"), [7, 8]).unwrap();
    let scan = scan_templates(&root, 100, 2);
    assert!(!scan.truncated);
    assert!(scan.templates_truncated);
    assert_eq!(scan.valid_templates, 40);
    assert_eq!(scan.damaged_templates, 1);
    assert_eq!(scan.invalid_format, 2);
    assert_eq!(scan.templates[0].path.file_name().unwrap(), "039_t.dat");
    assert_eq!(scan.templates[1].path.file_name().unwrap(), "038_t.dat");
    let limited = scan_templates(&root, 4, 32);
    assert!(limited.truncated);
    assert_eq!(limited.entries_scanned, 4);
    let missing = scan_templates(&root.join("missing"), 100, 32);
    assert_eq!(missing.read_errors, 1);
}

#[test]
fn service_acquires_and_decodes_without_native_helpers_or_saved_image_keys() {
    let (root, hub) = common::mock_hub_with("image-key-rust-service", |p| {
        p.image_aes_key = None;
        p.image_xor_key = None;
    });
    let account = root.join("data/wxid_me_ab12");
    let dirs = [root.join("net/kvcomm"), root.join("net_1/kvcomm")];
    for dir in &dirs {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join("key_123_999.statistic"), []).unwrap();
    }
    // 另一个账号留下的 code 不能被选中，即使附近有它自己的样本
    fs::write(dirs[0].join("key_456_other"), []).unwrap();
    sample(
        &root.join("data/wxid_other_suffix"),
        "other_t.dat",
        456,
        "wxid_other",
        64,
    );
    sample(
        &account.join("msg/attach"),
        "current_t.dat",
        123,
        "wxid_me",
        64,
    );
    let result = serde_json::to_value(hub.key_image(None, &dirs, 1000).unwrap()).unwrap();
    let (xor, aes) = derive_image_keys(123, "wxid_me");
    assert_eq!(result["image_aes_key"], std::str::from_utf8(&aes).unwrap());
    assert_eq!(result["image_xor_key"], xor);
    assert_eq!(result["sources"].as_array().unwrap().len(), 2);
    assert_eq!(result["verified"], true);
    let encoded = fs::read(account.join("msg/attach/current_t.dat")).unwrap();
    let key =
        weflow_core::decrypt::parse_aes_key(result["image_aes_key"].as_str().unwrap()).unwrap();
    let decoded = weflow_core::decrypt::decrypt_dat(&encoded, xor, Some(&key)).unwrap();
    assert_eq!(decoded.data, jpeg());
    assert!(jpeg_decoder::Decoder::new(decoded.data.as_slice())
        .decode()
        .is_ok());
}

#[test]
fn aes_header_alone_does_not_verify_xor_or_the_pair() {
    let root = common::temp_dir("image-partial-verification");
    let dir = root.join("kvcomm");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("key_123_suffix"), []).unwrap();
    let account = root.join("wxid_me_suffix");
    sample(&account, "zero-tail_t.dat", 123, "wxid_me", 0);
    let result =
        serde_json::to_value(acquire_image_keys(&[dir], &account, Some("wxid_me"), 100).unwrap())
            .unwrap();
    assert_eq!(result["verified"], false);
}

#[test]
fn corrupt_jpeg_or_wrong_xor_never_verifies_the_pair() {
    let root = common::temp_dir("image-invalid-pair");
    let dir = root.join("kvcomm");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("key_123_suffix"), []).unwrap();
    let account = root.join("wxid_me_suffix");
    fs::create_dir_all(&account).unwrap();
    let mut fake = vec![0; 400];
    fake[..3].copy_from_slice(&[0xff, 0xd8, 0xff]);
    fake[398..].copy_from_slice(&[0xff, 0xd9]);
    fs::write(
        account.join("bad_t.dat"),
        encrypt(&fake, 123, "wxid_me", 64),
    )
    .unwrap();
    let result = serde_json::to_value(
        acquire_image_keys(std::slice::from_ref(&dir), &account, Some("wxid_me"), 100).unwrap(),
    )
    .unwrap();
    assert_eq!(result["verified"], false);
    let mut wrong = encrypt(&jpeg(), 123, "wxid_me", 64);
    let n = wrong.len();
    for byte in &mut wrong[n - 64..] {
        *byte ^= 1;
    }
    fs::write(account.join("bad_t.dat"), wrong).unwrap();
    assert!(
        !acquire_image_keys(&[dir], &account, Some("wxid_me"), 100)
            .unwrap()
            .verified
    );
}

/// 只有整张样本缩略图都能解码，这对密钥才算验证过：样本大于 16 MiB 时不读它，填充不对时解不开，
/// 两种情况下都只核对了 AES 的首块。
#[test]
fn a_sample_too_big_or_padded_wrongly_leaves_the_pair_unverified() {
    let root = common::temp_dir("image-unverifiable");
    let dir = root.join("kvcomm");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("key_123_suffix"), []).unwrap();
    let whole = encrypt(&jpeg(), 123, "wxid_me", 64);
    // 在没有加密的中间部分多放 16 MiB：解密后仍以 JPEG 的结尾结束
    let tail = whole.len() - 64;
    let mut big = whole[..tail].to_vec();
    big.resize(big.len() + 16 * 1024 * 1024, 0);
    big.extend_from_slice(&whole[tail..]);
    // 换掉 AES 部分的填充块：首块仍能解出 JPEG 的文件头
    let mut padded = whole.clone();
    for byte in &mut padded[31..47] {
        *byte ^= 0x5a;
    }
    for (name, data) in [("big", big), ("padded", padded)] {
        let account = root.join(format!("wxid_me_{name}"));
        fs::create_dir_all(&account).unwrap();
        fs::write(account.join("a_t.dat"), data).unwrap();
        let keys =
            acquire_image_keys(std::slice::from_ref(&dir), &account, Some("wxid_me"), 100).unwrap();
        assert!(!keys.verified, "{name}");
        assert_eq!(keys.verification, "aes_header_only", "{name}");
    }
}

#[test]
fn acquisition_errors_are_distinct_and_multiple_pairs_are_ambiguous() {
    let root = common::temp_dir("image-key-errors");
    let dir = root.join("kvcomm");
    let account = root.join("wxid_me_suffix");
    let call = || acquire_image_keys(std::slice::from_ref(&dir), &account, Some("wxid_me"), 100);
    assert_eq!(call().unwrap_err().code, "image_key_directory_unreadable");
    fs::create_dir_all(&dir).unwrap();
    assert_eq!(call().unwrap_err().code, "image_key_no_candidates");
    fs::write(dir.join("key_123_suffix"), []).unwrap();
    assert_eq!(call().unwrap_err().code, "image_key_no_template");
    sample(&account, "first_t.dat", 456, "wxid_me", 64);
    assert_eq!(call().unwrap_err().code, "image_key_verification_failed");
    fs::write(dir.join("key_456_suffix"), []).unwrap();
    sample(&account, "second_t.dat", 123, "wxid_me", 64);
    let error = call().unwrap_err();
    assert_eq!(error.code, "image_key_ambiguous");
    assert!(!error
        .details
        .as_ref()
        .unwrap()
        .to_string()
        .contains("image_aes_key"));
}

#[test]
fn fully_verified_pair_outranks_an_aes_header_only_match() {
    let root = common::temp_dir("image-verified-preferred");
    let dir = root.join("kvcomm");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("key_123_456"), []).unwrap();
    let account = root.join("wxid_me_suffix");
    sample(&account, "full_t.dat", 123, "wxid_me", 64);
    sample(&account, "header_only_t.dat", 456, "wxid_me", 0);
    let result =
        serde_json::to_value(acquire_image_keys(&[dir], &account, Some("wxid_me"), 100).unwrap())
            .unwrap();
    let (xor, aes) = derive_image_keys(123, "wxid_me");
    assert_eq!(result["image_aes_key"], std::str::from_utf8(&aes).unwrap());
    assert_eq!(result["image_xor_key"], xor);
    assert_eq!(result["verified"], true);
}

#[cfg(unix)]
#[test]
fn templates_are_found_through_a_symlinked_account_root() {
    let root = common::temp_dir("image-symlink-root");
    let real = root.join("real");
    sample(&real, "a_t.dat", 123, "wxid_me", 64);
    let link = root.join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    assert_eq!(scan_templates(&link, 100, 32).valid_templates, 1);
}
