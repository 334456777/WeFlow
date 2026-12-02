//! 模糊测试图片 `.dat` 文件的解密（`weflow-core` 的 `decrypt`），以及解密出的 WXGF 图片的转换（`image`、`hevc`）。
//!
//! 输入的第一个字节是账号的 XOR 密钥，其余是 `.dat` 文件；V2 文件用基准账号的图片 AES 密钥，没有密钥时必须报错。
//! 解密出的 WXGF 图片再按读图片时的做法转换。
#![no_main]

use std::sync::LazyLock;

use libfuzzer_sys::fuzz_target;
use weflow_core::{decrypt, image, sns};
use weflow_native::fixture::bench::IMAGE_AES_KEY;

/// 按配置中的写法解析的图片 AES 密钥。
static AES_KEY: LazyLock<Option<[u8; 16]>> =
    LazyLock::new(|| decrypt::parse_aes_key(IMAGE_AES_KEY));

fuzz_target!(|data: &[u8]| {
    let Some((&xor_key, dat)) = data.split_first() else {
        return;
    };
    if decrypt::detect_dat_version(dat) == 2 {
        assert!(
            decrypt::decrypt_dat(dat, xor_key, None).is_err(),
            "a V2 file was decrypted without an AES key"
        );
    }
    let Ok(result) = decrypt::decrypt_dat(dat, xor_key, AES_KEY.as_ref()) else {
        return;
    };
    let _ = image::detect_image_extension(&result.data);
    let _ = image::is_likely_corrupted_jpeg(&result.data);
    let _ = sns::detect_image_mime(&result.data, "image/jpeg");
    if result.is_wxgf {
        let _ = image::unwrap_wxgf(result.data);
    }
});
