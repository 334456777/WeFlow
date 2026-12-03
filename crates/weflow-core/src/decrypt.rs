//! 解密微信保存图片的 `.dat` 文件。
//!
//! 没有文件头的文件本身就是图片，或者是与单字节异或过的图片。V1 或 V2 文件（按开头 6 字节的文件头区分）
//! 由 AES-128-ECB 部分、未加密的中间部分和异或过的尾部组成；V1 文件用固定的 AES 密钥，V2 文件用账号的图片密钥。

use std::path::Path;

use aes::cipher::{BlockModeDecrypt, KeyInit};
use anyhow::{anyhow, Context, Result};

type Aes128EcbDec = ecb::Decryptor<aes::Aes128>;

const V1_MAGIC: [u8; 6] = [0x07, 0x08, 0x56, 0x31, 0x08, 0x07];
/// V2 `.dat` 文件开头的 6 个字节。
pub(crate) const V2_MAGIC: [u8; 6] = [0x07, 0x08, 0x56, 0x32, 0x08, 0x07];

/// 解密后的 `.dat` 文件。
pub struct DecryptResult {
    /// 解密后的字节。
    pub data: Vec<u8>,
    /// 这些字节的扩展名，按 [`detect_image_extension`] 判断。
    pub ext: String,
    /// 是否为微信自己的 WXGF 容器，而不是图片。
    pub is_wxgf: bool,
}

/// 只显示字节数，不显示字节本身。
impl std::fmt::Debug for DecryptResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DecryptResult")
            .field("bytes", &self.data.len())
            .field("ext", &self.ext)
            .field("is_wxgf", &self.is_wxgf)
            .finish()
    }
}

/// V1 或 V2 的 `.dat` 文件比文件头声明的短（AES 部分或异或过的尾部不全），微信还在写入的文件就是这样（#1112）。
/// [`decrypt_dat`] 和 [`decrypt_file`] 以它失败，用 `anyhow::Error::is` 可以把它与密钥不对区分开。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CutShort(&'static str);

/// 文件头声明了、文件里却没有的部分。
impl std::fmt::Display for CutShort {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for CutShort {}

/// 按文件头判断的 `.dat` 文件格式版本：1 或 2；没有文件头时为 0。
pub fn detect_dat_version(data: &[u8]) -> u8 {
    if data.len() < 6 {
        return 0;
    }
    if data[..6] == V1_MAGIC {
        return 1;
    }
    if data[..6] == V2_MAGIC {
        return 2;
    }
    0
}

/// 解密后的 `.dat` 的扩展名：图片的扩展名，微信自己的容器为 `.wxgf`，其他内容（或不到 4 个字节）为 `.bin`。
pub fn detect_image_extension(data: &[u8]) -> &'static str {
    if data.len() < 4 {
        return ".bin";
    }
    match crate::image::ImageFormat::of(data) {
        Some(format) => format.extension(),
        None if data.starts_with(b"wxgf") => ".wxgf",
        None => ".bin",
    }
}

/// V1（`07 08 56 31 08 07`）`.dat` 文件的固定密钥。
const V1_AES_KEY: [u8; 16] = *b"cfcd208495d565ef";

/// 把配置的图片 AES 密钥换成 16 个字节的密钥：去掉首尾空白后开头是 32 位十六进制数字时按十六进制解析；
/// 否则按 ASCII 取前 16 个字节，`key image` 得出的 16 个十六进制字符就是这种形式。不到 16 个字符或含非 ASCII
/// 字符时为 `None`。
pub fn parse_aes_key(text: &str) -> Option<[u8; 16]> {
    let t = text.trim();
    if !t.is_ascii() {
        return None;
    }
    let t = t.as_bytes();
    t.get(..32)
        .and_then(weflow_native::hex::decode_array)
        .or_else(|| t.first_chunk().copied())
}

/// 用账号的 XOR 密钥（V2 文件还要 AES 密钥）解密 `.dat` 文件的字节。
///
/// 没有文件头、本身不是图片、异或后也不是图片的文件原样返回，扩展名为 `.bin`。
///
/// # Errors
///
/// V2 文件没有给出 `aes_key`，填充不是 PKCS #7（密钥不对），或者文件不够文件头声明的大小（[`CutShort`]）。
pub fn decrypt_dat(data: &[u8], xor_key: u8, aes_key: Option<&[u8; 16]>) -> Result<DecryptResult> {
    match detect_dat_version(data) {
        1 => decrypt_dat_v4(data, xor_key, &V1_AES_KEY),
        2 => {
            let aes = aes_key.ok_or_else(|| anyhow!("V2 .dat requires an AES key"))?;
            decrypt_dat_v4(data, xor_key, aes)
        }
        // 没有文件头
        _ => {
            let ext = detect_image_extension(data).to_string();
            if ext != ".bin" {
                let is_wxgf = ext == ".wxgf";
                return Ok(DecryptResult {
                    data: data.to_vec(),
                    ext,
                    is_wxgf,
                });
            }
            // 旧的 V3 格式：整个文件与单字节异或
            let xored: Vec<u8> = data.iter().map(|b| b ^ xor_key).collect();
            let ext = detect_image_extension(&xored).to_string();
            if ext != ".bin" {
                let is_wxgf = ext == ".wxgf";
                return Ok(DecryptResult {
                    data: xored,
                    ext,
                    is_wxgf,
                });
            }
            Ok(DecryptResult {
                data: data.to_vec(),
                ext,
                is_wxgf: false,
            })
        }
    }
}

/// 按 V1、V2 的布局解密：`[15 字节文件头][AES-128-ECB 部分（PKCS7）][未加密的中间部分][XOR 尾部]`；
/// 文件头偏移 6 处是 AES 部分的明文大小，偏移 10 处是尾部的大小。
fn decrypt_dat_v4(data: &[u8], xor_key: u8, aes_key: &[u8; 16]) -> Result<DecryptResult> {
    if data.len() < 0x0f {
        return Err(CutShort("dat file too small").into());
    }
    let payload = &data[0x0f..];
    let aes_size = i64::from(read_i32_le(data, 6));
    let xor_size = i64::from(read_i32_le(data, 10));
    let remainder = ((aes_size % 16) + 16) % 16;
    let aligned = usize::try_from(aes_size + (16 - remainder))
        .ok()
        .filter(|&n| n <= payload.len())
        .ok_or(CutShort("invalid aes size"))?;
    let aes_data = &payload[..aligned];
    let plain_aes = if aes_data.is_empty() {
        Vec::new()
    } else {
        let mut cipher = Aes128EcbDec::new(aes_key.into());
        let mut decrypted = Vec::with_capacity(aes_data.len());
        // `aligned` 是 16 的倍数，没有余下的字节要丢掉
        let (blocks, _) = aes_data.as_chunks::<16>();
        for chunk in blocks {
            let mut block = aes::cipher::Array::from(*chunk);
            cipher.decrypt_block(&mut block);
            decrypted.extend_from_slice(&block);
        }
        strict_remove_pkcs7(decrypted)?
    };
    let remaining = &payload[aligned..];
    let xor_size = usize::try_from(xor_size)
        .ok()
        .filter(|&n| n <= remaining.len())
        .ok_or(CutShort("invalid xor size"))?;
    let raw_len = remaining.len() - xor_size;
    let mut out = Vec::with_capacity(plain_aes.len() + remaining.len());
    out.extend_from_slice(&plain_aes);
    out.extend_from_slice(&remaining[..raw_len]);
    out.extend(remaining[raw_len..].iter().map(|b| b ^ xor_key));
    let ext = detect_image_extension(&out).to_string();
    let is_wxgf = ext == ".wxgf";
    Ok(DecryptResult {
        data: out,
        ext,
        is_wxgf,
    })
}

/// 严格检查并去掉 PKCS7 填充：最后一个字节为 1 到 16，且填充的每个字节都等于它；否则返回错误（通常是密钥不对）。
fn strict_remove_pkcs7(mut data: Vec<u8>) -> Result<Vec<u8>> {
    let pad = *data.last().ok_or_else(|| anyhow!("empty decrypted data"))? as usize;
    if pad == 0
        || pad > 16
        || pad > data.len()
        || data[data.len() - pad..].iter().any(|b| *b as usize != pad)
    {
        return Err(anyhow!("invalid pkcs7 padding"));
    }
    data.truncate(data.len() - pad);
    Ok(data)
}

/// `data` 中偏移 `offset` 处的小端 `i32`；`data` 至少要有 `offset + 4` 个字节，否则 panic。
fn read_i32_le(data: &[u8], offset: usize) -> i32 {
    let bytes = [
        data[offset],
        data[offset + 1],
        data[offset + 2],
        data[offset + 3],
    ];
    i32::from_le_bytes(bytes)
}

/// 读取 `path` 处的文件并用 [`decrypt_dat`] 解密。
///
/// # Errors
///
/// 文件读不了，或者 [`decrypt_dat`] 的各种错误。
pub fn decrypt_file(path: &Path, xor_key: u8, aes_key: Option<&[u8; 16]>) -> Result<DecryptResult> {
    let data = std::fs::read(path).with_context(|| format!("failed to read {}", path.display()))?;
    decrypt_dat(&data, xor_key, aes_key)
}

#[cfg(test)]
#[expect(
    clippy::cast_possible_truncation,
    reason = "测试中的值确定放得下，或者本来就要回绕"
)]
mod tests {
    use super::*;

    #[test]
    fn detects_v1_magic() {
        let mut data = vec![0u8; 32];
        data[..6].copy_from_slice(&V1_MAGIC);
        assert_eq!(detect_dat_version(&data), 1);
    }

    #[test]
    fn detects_v2_magic() {
        let mut data = vec![0u8; 32];
        data[..6].copy_from_slice(&V2_MAGIC);
        assert_eq!(detect_dat_version(&data), 2);
    }

    #[test]
    fn detects_raw_version() {
        let data = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10];
        assert_eq!(detect_dat_version(&data), 0);
    }

    #[test]
    fn detects_jpeg() {
        assert_eq!(detect_image_extension(&[0xFF, 0xD8, 0xFF, 0xE0]), ".jpg");
    }

    #[test]
    fn detects_png() {
        assert_eq!(detect_image_extension(&[0x89, 0x50, 0x4E, 0x47]), ".png");
    }

    #[test]
    fn detects_webp() {
        let data = [
            0x52, 0x49, 0x46, 0x46, 0x00, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50,
        ];
        assert_eq!(detect_image_extension(&data), ".webp");
    }

    #[test]
    fn detects_gif() {
        assert_eq!(detect_image_extension(&[0x47, 0x49, 0x46, 0x38]), ".gif");
    }

    /// 按微信的写法构造 V1、V2 布局的 `.dat`。
    fn encrypt_v4(
        sig: [u8; 6],
        plain: &[u8],
        aes_len: usize,
        xor_len: usize,
        key: &[u8; 16],
        xor_key: u8,
    ) -> Vec<u8> {
        use aes::cipher::{BlockModeEncrypt, KeyInit};
        let aes_part = &plain[..aes_len];
        let xor_part = &plain[plain.len() - xor_len..];
        let raw_part = &plain[aes_len..plain.len() - xor_len];
        let pad = 16 - aes_part.len() % 16;
        let mut padded = aes_part.to_vec();
        padded.extend(std::iter::repeat_n(pad as u8, pad));
        let mut enc = ecb::Encryptor::<aes::Aes128>::new(key.into());
        let mut cipher = Vec::new();
        for chunk in padded.chunks(16) {
            let mut block = aes::cipher::Array::try_from(chunk).expect("a 16-byte block");
            enc.encrypt_block(&mut block);
            cipher.extend_from_slice(&block);
        }
        let mut out = sig.to_vec();
        out.extend_from_slice(&i32::try_from(aes_len).unwrap().to_le_bytes());
        out.extend_from_slice(&i32::try_from(xor_len).unwrap().to_le_bytes());
        out.push(0x01);
        out.extend(cipher);
        out.extend_from_slice(raw_part);
        out.extend(xor_part.iter().map(|b| b ^ xor_key));
        out
    }

    fn sample_jpeg(len: usize) -> Vec<u8> {
        let mut v = vec![0xFF, 0xD8, 0xFF, 0xE0];
        v.extend((0..len - 4).map(|i| (i % 251) as u8));
        v
    }

    #[test]
    fn decrypts_v2_with_raw_middle_and_xor_tail() {
        let key = *b"0123456789abcdef";
        let plain = sample_jpeg(3000);
        for aes_len in [1024usize, 1000, 16] {
            let file = encrypt_v4(V2_MAGIC, &plain, aes_len, 200, &key, 0x5a);
            let got = decrypt_dat(&file, 0x5a, Some(&key)).unwrap();
            assert_eq!(got.data, plain, "aes_len={aes_len}");
            assert_eq!(got.ext, ".jpg");
        }
        assert!(
            decrypt_dat(&encrypt_v4(V2_MAGIC, &plain, 1024, 0, &key, 1), 1, None).is_err(),
            "V2 needs a key"
        );
        let wrong = decrypt_dat(
            &encrypt_v4(V2_MAGIC, &plain, 1024, 0, &key, 1),
            1,
            Some(b"ffffffffffffffff"),
        );
        assert!(wrong.is_err(), "bad key fails the strict padding check");
    }

    #[test]
    fn a_file_shorter_than_its_header_says_is_cut_short() {
        let key = *b"0123456789abcdef";
        let file = encrypt_v4(V2_MAGIC, &sample_jpeg(3000), 1024, 200, &key, 0x5a);
        // 分别截断在文件头、AES 部分和异或过的尾部中
        for keep in [10, 15 + 512, 15 + 1040 + 100] {
            let err = decrypt_dat(&file[..keep], 0x5a, Some(&key)).unwrap_err();
            assert!(err.is::<CutShort>(), "kept {keep}: {err:#}");
        }
        let wrong = decrypt_dat(&file, 0x5a, Some(b"ffffffffffffffff")).unwrap_err();
        assert!(
            !wrong.is::<CutShort>(),
            "a wrong key is not a cut: {wrong:#}"
        );
    }

    #[test]
    fn decrypts_v1_with_the_default_key_and_legacy_xor() {
        let plain = sample_jpeg(2048);
        let file = encrypt_v4(V1_MAGIC, &plain, 1024, 64, &V1_AES_KEY, 0x11);
        assert_eq!(decrypt_dat(&file, 0x11, None).unwrap().data, plain);
        // 没有签名：本身就是图片，或者整个文件经过异或
        assert_eq!(decrypt_dat(&plain, 0x11, None).unwrap().data, plain);
        let xored: Vec<u8> = plain.iter().map(|b| b ^ 0x11).collect();
        let got = decrypt_dat(&xored, 0x11, None).unwrap();
        assert_eq!(got.data, plain);
        assert_eq!(got.ext, ".jpg");
    }

    #[test]
    fn aes_keys_parse_from_ascii_or_hex() {
        assert_eq!(
            parse_aes_key("0123456789abcdef"),
            Some(*b"0123456789abcdef")
        );
        assert_eq!(
            parse_aes_key(" 0123456789abcdefXYZ "),
            Some(*b"0123456789abcdef")
        );
        let hex = "00112233445566778899aabbccddeeff";
        assert_eq!(parse_aes_key(hex).unwrap()[15], 0xff);
        assert_eq!(parse_aes_key("short"), None);
        assert_eq!(parse_aes_key(&format!("{hex}中")), None, "not ASCII");
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(256))]

        /// 任意密钥写成的十六进制读回的就是它，大写小写都一样，后面还有别的字符也一样；
        /// 其中一个字符换成不是十六进制数字的，就按 ASCII 取前 16 个字符。
        #[test]
        fn any_aes_key_reads_back(
            key in proptest::prelude::any::<[u8; 16]>(),
            tail in "[!-~]{0,4}",
            at in 0..32usize,
            other in proptest::sample::select(&["+", "-", "/", ":", "@", "G", "`", "g"][..]),
        ) {
            let mut text = weflow_native::db::hex(&key) + &tail;
            proptest::prop_assert_eq!(parse_aes_key(&text), Some(key), "{}", text);
            let upper = text.to_uppercase();
            proptest::prop_assert_eq!(parse_aes_key(&upper), Some(key), "{}", upper);
            text.replace_range(at..=at, other);
            let ascii = text.as_bytes().first_chunk().copied();
            proptest::prop_assert_eq!(parse_aes_key(&text), ascii, "{}", text);
        }
    }

    #[test]
    fn read_i32_le_correct() {
        let data = [
            0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00,
            0x00,
        ];
        assert_eq!(read_i32_le(&data, 6), 7);
        assert_eq!(read_i32_le(&data, 10), 8);
    }
}
