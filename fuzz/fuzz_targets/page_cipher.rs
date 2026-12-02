//! 模糊测试 SQLCipher 页的 HMAC 校验和解密，以及 WAL 的解析（`weflow-native` 的 `sqlcipher`）。
//!
//! 输入的第一个字节除以 3 的余数是主文件的页数，接着是这些页（输入不够时只取其中的整页），其余字节是 WAL。与
//! `cipher_vfs` 打开文件时一样，WAL 中已提交的帧覆盖主文件的页，再校验并解密读取方看到的每一页。检查：
//! - WAL 中采用的每一帧都有一整页（打开文件时按这个偏移切出页），页号不为 0；
//! - 一次校验几页（`verify_each`）与逐页校验（`verify`）的结论相同；
//! - 校验通过的页，只解密其中几个块（`decrypt_blocks`）得到的字节与解密整页相同；
//! - 主文件的第一页当作明文，按 SQLCipher 4 的方式加密后能解密还原。
#![no_main]

use std::sync::LazyLock;

use libfuzzer_sys::fuzz_target;
use weflow_native::fuzzing;
use weflow_native::sqlcipher::{testutil, total_pages, PageCipher, PAGE_SIZE};

/// 页内容的字节数：页末尾的 80 字节是 IV 和 HMAC。
const USABLE: usize = PAGE_SIZE - 80;

/// 测试数据库的密钥（派生一次约 0.1 秒，所以只派生一次）。
static CIPHER: LazyLock<PageCipher> =
    LazyLock::new(|| PageCipher::derive(&testutil::KEY, &testutil::SALT));

fuzz_target!(|data: &[u8]| {
    let Some((&count, rest)) = data.split_first() else {
        return;
    };
    let main_len = (usize::from(count % 3) * PAGE_SIZE).min(rest.len() / PAGE_SIZE * PAGE_SIZE);
    let (main, wal) = rest.split_at(main_len);
    round_trip(main);

    let frames = fuzzing::wal_frames(wal);
    let total = total_pages(main.len() as u64, frames.db_pages);
    let mut pages: Vec<(u32, &[u8])> = Vec::new();
    for &(pgno, at) in &frames.pages {
        assert_ne!(pgno, 0, "a WAL frame for page 0 was adopted");
        let page = wal.get(at..at + PAGE_SIZE);
        assert!(
            page.is_some(),
            "frame of page {pgno} at {at} runs past the end of the {}-byte WAL",
            wal.len()
        );
        if let Some(page) = page.filter(|_| pgno <= total) {
            pages.push((pgno, page));
        }
    }
    for (pgno, page) in (1u32..).zip(main.as_chunks::<PAGE_SIZE>().0) {
        if pgno <= total && !frames.pages.iter().any(|&(p, _)| p == pgno) {
            pages.push((pgno, page));
        }
    }
    check_pages(&pages);
});

/// 校验并解密 `pages`（页号和加密的字节），检查各种解密方式的结论一致。
fn check_pages(pages: &[(u32, &[u8])]) {
    let mut written: Vec<(u32, &[u8])> = Vec::new();
    let mut each_ok = true;
    for &(pgno, page) in pages {
        let mut out = vec![0u8; PAGE_SIZE];
        let decrypted = CIPHER.decrypt_page(pgno, page, &mut out);
        if page.iter().all(|b| *b == 0) {
            assert!(
                decrypted.is_ok(),
                "an unwritten page {pgno} failed: {decrypted:?}"
            );
            continue;
        }
        written.push((pgno, page));
        let verified = fuzzing::verify(&CIPHER, pgno, page).is_ok();
        each_ok &= verified;
        assert_eq!(
            decrypted.is_ok(),
            verified,
            "page {pgno}: decrypting and verifying disagree"
        );
        if verified && pgno != 1 {
            check_blocks(page, &out);
        }
    }
    let together = fuzzing::verify_each(&CIPHER, &written).is_ok();
    assert_eq!(
        together,
        each_ok,
        "verifying {} pages together and one by one disagree",
        written.len()
    );
}

/// 解密 `page` 中几段块得到的字节与解密整页得到的 `whole` 相同。
fn check_blocks(page: &[u8], whole: &[u8]) {
    let blocks = USABLE / 16;
    for range in [0..1, 0..4, 3..9, blocks - 2..blocks] {
        let mut out = vec![0u8; PAGE_SIZE];
        let decrypted = fuzzing::decrypt_blocks(&CIPHER, page, range.clone(), &mut out);
        assert!(decrypted.is_ok(), "blocks {range:?}: {decrypted:?}");
        let bytes = range.start * 16..range.end * 16;
        assert_eq!(out[bytes.clone()], whole[bytes], "blocks {range:?}");
    }
}

/// 把 `main` 的第一页当作第 2 页的明文加密，再解密：页内容还原，保留区为 0。
fn round_trip(main: &[u8]) {
    let Some(plain) = main.get(..PAGE_SIZE) else {
        return;
    };
    let iv: [u8; 16] = std::array::from_fn(|i| plain[USABLE + i]);
    let encrypted = testutil::encrypt_page(&CIPHER, 2, plain, iv);
    let mut out = vec![0u8; PAGE_SIZE];
    let decrypted = fuzzing::decrypt_verified_page(&CIPHER, 2, &encrypted, &mut out);
    assert!(decrypted.is_ok(), "{decrypted:?}");
    assert_eq!(out[..USABLE], plain[..USABLE], "page content");
    assert!(out[USABLE..].iter().all(|b| *b == 0), "reserved bytes");
    assert!(CIPHER.decrypt_page(2, &encrypted, &mut out).is_ok());
}
