//! 图片密钥的推导：由 code 推导密钥、用缩略图核对密钥、扫描样本缩略图，以及清洗候选的 wxid。
//! `kvcomm` 缓存给出的是 code，AES 密钥还取决于账号的 wxid，所以候选的 wxid 要用 `_t.dat` 样本核对。

use std::path::{Path, PathBuf};

use aes::cipher::{Array, BlockCipherDecrypt, KeyInit};

use crate::config::clean_account_dir_name;
use crate::decrypt::V2_MAGIC;

/// 推导图片密钥用的 wxid，去掉首尾空白：微信分配的 id 的账号目录名（`wxid_` 开头）去掉目录后缀，
/// 规则同 [`clean_account_dir_name`]；其他名称原样。
///
/// 裸 wxid 都不变：自己取名的微信号可以带下划线（`a_b_c`），不按下划线截断（#1669）。
/// 自己取名的微信号的目录名（`lily_ab12`）也原样，去掉后缀的 id 由
/// [`account_identities`](crate::image_keys::account_identities) 另外列出。
pub fn clean_wxid(wxid: &str) -> String {
    let wxid = wxid.trim();
    if crate::config::starts_as_assigned(wxid) {
        clean_account_dir_name(wxid)
    } else {
        wxid.to_string()
    }
}

/// code 对应的图片密钥：xor = code & 0xFF；aes 是 md5(code + [`clean_wxid`]) 的前 16 个十六进制字符的 ASCII 码，
/// `key image` 输出的就是这 16 个字符。
pub fn derive_image_keys(code: u64, wxid: &str) -> (u8, [u8; 16]) {
    use md5::{Digest, Md5};
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = Md5::digest(format!("{code}{}", clean_wxid(wxid)).as_bytes());
    let nibbles = digest.iter().flat_map(|byte| [byte >> 4, byte & 0x0f]);
    let mut aes = [0; 16];
    for (slot, nibble) in aes.iter_mut().zip(nibbles) {
        *slot = HEX[usize::from(nibble)];
    }
    ((code & 0xff) as u8, aes)
}

/// AES 密钥是否正确：用它解密样本的首块，要能得到图片头（也接受以 `RIFF` 或 `wxgf` 开头的块）。
pub fn verify_derived_aes_key(aes_key: &[u8; 16], ciphertext: &[u8; 16]) -> bool {
    let cipher = aes::Aes128::new(aes_key.into());
    let mut block = Array::from(*ciphertext);
    cipher.decrypt_block(&mut block);
    let d = block.as_slice();
    // 以 `RIFF` 开头的块都接受，不要求第 8 个字节起是 `WEBP`
    crate::image::ImageFormat::of(d).is_some() || d.starts_with(b"RIFF") || d.starts_with(b"wxgf")
}

/// 有预算的样本扫描：最多检查 `budget` 个条目，再从中选出最新的、结构有效的 V2 缩略图；
/// 不是找到 `limit` 个文件就停止，所以留下的是预算内最新的样本。
#[derive(Debug, Default, serde::Serialize)]
pub struct TemplateScan {
    /// 留下的缩略图，最新的在前，最多 `limit` 个。
    #[serde(skip)]
    pub templates: Vec<ImageTemplate>,
    /// 检查过的条目数。
    pub entries_scanned: usize,
    /// V2 格式、长度相符的 `_t.dat` 文件数。
    pub valid_templates: usize,
    /// 其他格式的 `_t.dat` 文件数。
    pub invalid_format: usize,
    /// 被截断或长度不符的 V2 `_t.dat` 文件数。
    pub damaged_templates: usize,
    /// 读不了的条目数。
    pub read_errors: usize,
    /// 预算之外是否还有条目。
    pub truncated: bool,
    /// 找到的缩略图是否比留下的多。
    pub templates_truncated: bool,
}

/// 用来核对图片密钥的 V2 缩略图。
#[derive(Debug)]
pub struct ImageTemplate {
    /// `_t.dat` 文件的路径。
    pub path: PathBuf,
    /// AES 部分的第一个块。
    pub cipher: [u8; 16],
    /// 最后两个字节是 JPEG 的结尾（`FF D9`）时由它们得出的 XOR 密钥；
    /// XOR 部分不到两个字节，或两个字节得出的密钥不一致时为 `None`。
    pub tail_xor: Option<u8>,
    /// 文件最后修改的时间。
    pub modified: Option<std::time::SystemTime>,
}

/// 按名称顺序遍历账号目录 `user_dir` 的前 `budget` 个条目，找出其中的 V2 缩略图（`_t.dat`），留下最新的 `limit` 个。
/// 不跟随符号链接（`user_dir` 本身除外）。
pub fn scan_templates(user_dir: &Path, budget: usize, limit: usize) -> TemplateScan {
    use std::io::{Read, Seek, SeekFrom};
    let mut scan = TemplateScan::default();
    let mut walk = walkdir::WalkDir::new(user_dir)
        .follow_links(false)
        .follow_root_links(true)
        .sort_by_file_name()
        .into_iter();
    for _ in 0..budget {
        let Some(entry) = walk.next() else {
            return finish_scan(scan, limit);
        };
        scan.entries_scanned += 1;
        let Ok(entry) = entry else {
            scan.read_errors += 1;
            continue;
        };
        if !entry.file_type().is_file() || !entry.file_name().to_string_lossy().ends_with("_t.dat")
        {
            continue;
        }
        let read = || -> std::io::Result<Option<ImageTemplate>> {
            let mut f = std::fs::File::open(entry.path())?;
            let metadata = f.metadata()?;
            let mut header = [0u8; 31];
            let mut magic = Vec::with_capacity(6);
            (&mut f).take(6).read_to_end(&mut magic)?;
            if magic != V2_MAGIC {
                return Ok(None);
            }
            header[..6].copy_from_slice(&magic);
            f.read_exact(&mut header[6..])?;
            let [_, _, _, _, _, _, a0, a1, a2, a3, x0, x1, x2, x3, _, cipher @ ..] = header;
            let aes_len = i32::from_le_bytes([a0, a1, a2, a3]);
            let xor_len = i32::from_le_bytes([x0, x1, x2, x3]);
            let aligned = (i64::from(aes_len) / 16 + 1) * 16;
            if aes_len < 16
                || xor_len < 0
                || metadata.len()
                    < 15 + aligned.cast_unsigned() + u64::from(xor_len.cast_unsigned())
            {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "invalid V2 lengths",
                ));
            }
            let tail_xor = if xor_len >= 2 {
                f.seek(SeekFrom::End(-2))?;
                let mut tail = [0; 2];
                f.read_exact(&mut tail)?;
                let k = tail[0] ^ 0xff;
                (k == tail[1] ^ 0xd9).then_some(k)
            } else {
                None
            };
            Ok(Some(ImageTemplate {
                path: entry.path().into(),
                cipher,
                tail_xor,
                modified: metadata.modified().ok(),
            }))
        };
        match read() {
            Ok(Some(t)) => {
                scan.valid_templates += 1;
                scan.templates.push(t);
            }
            Ok(None) => scan.invalid_format += 1,
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::UnexpectedEof | std::io::ErrorKind::InvalidData
                ) =>
            {
                scan.damaged_templates += 1;
            }
            Err(_) => scan.read_errors += 1,
        }
    }
    scan.truncated = walk.next().is_some();
    finish_scan(scan, limit)
}

/// 把找到的缩略图按修改时间从新到旧（相同时按路径）排序，只留下 `limit` 个。
fn finish_scan(mut scan: TemplateScan, limit: usize) -> TemplateScan {
    scan.templates.sort_by(|a, b| {
        b.modified
            .cmp(&a.modified)
            .then_with(|| a.path.cmp(&b.path))
    });
    scan.templates_truncated = scan.templates.len() > limit;
    scan.templates.truncate(limit);
    scan
}

#[cfg(test)]
mod tests {
    use super::*;
    use aes::cipher::BlockCipherEncrypt;

    /// 只有微信分配的 id 的账号目录名去掉后缀；自己取名的 id 和它的目录名原样，带几个下划线都一样（#1669）。
    #[test]
    fn only_an_assigned_wxid_loses_its_folder_suffix() {
        for (name, wxid) in [
            ("wxid_abc123_e50d", "wxid_abc123"),
            ("wxid_abc123", "wxid_abc123"),
            (" wxid_abc123_e50d ", "wxid_abc123"),
            ("plain", "plain"),
            ("name_1234", "name_1234"),
            ("a_b_c", "a_b_c"),
            ("a_b_c_ab12", "a_b_c_ab12"),
            ("lily_1998_ab12", "lily_1998_ab12"),
        ] {
            assert_eq!(clean_wxid(name), wxid, "{name}");
        }
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(256))]

        /// 推导用的 wxid 不改动任何裸 wxid，所以 [`derive_image_keys`] 对裸 wxid 就是 md5(code + wxid)；
        /// 微信分配的 id 的账号目录名去掉后缀就是 id。
        #[test]
        fn any_bare_wxid_is_derived_from_as_it_is(
            assigned in "wxid_[a-z0-9]{2,14}",
            named in "[a-v][a-z0-9_-]{0,19}",
            suffix in "[0-9a-z]{4}",
        ) {
            for id in [&assigned, &named] {
                proptest::prop_assert_eq!(&clean_wxid(id), id);
            }
            proptest::prop_assert_eq!(clean_wxid(&format!("{assigned}_{suffix}")), assigned);
        }
    }

    #[test]
    fn derivation_and_verification_round_trip() {
        let (xor, aes) = derive_image_keys(0x1234_5a5a, "wxid_abc_e50d");
        assert_eq!(xor, 0x5a);
        // md5("305420890wxid_abc") 的前 16 个十六进制字符
        assert_eq!(&aes, b"136bd18f23438799");
        assert_eq!((xor, aes), derive_image_keys(0x1234_5a5a, "wxid_abc"));
        let cipher = aes::Aes128::new(&aes.into());
        let mut block = Array::from([
            0xff, 0xd8, 0xff, 0xe0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12,
        ]);
        cipher.encrypt_block(&mut block);
        let block: [u8; 16] = block.into();
        assert!(verify_derived_aes_key(&aes, &block));
        assert!(!verify_derived_aes_key(b"0123456789abcdef", &block));
    }

    /// 扫描按种类数出遇到的样本：V2 格式、长度相符的缩略图，其他格式的，被截断或长度不符的，读不了的；
    /// 预算之外还有条目时为 `truncated`，找到的缩略图比留下的多时为 `templates_truncated`。
    #[test]
    fn a_scan_counts_each_kind_of_sample_it_met() {
        let dir = weflow_native::fixture::TestDir::new("weflow-keys-kinds");
        let v2 = |aes_len: i32, xor_len: i32, total: usize| {
            let mut data = V2_MAGIC.to_vec();
            data.extend_from_slice(&aes_len.to_le_bytes());
            data.extend_from_slice(&xor_len.to_le_bytes());
            data.push(1);
            data.resize(total, 0x11);
            data
        };
        // 文件头 15 字节，AES 部分 16 字节对齐成 32 字节，XOR 部分 2 字节
        let whole = 15 + 32 + 2;
        let files: [(&str, Vec<u8>); 8] = [
            ("a_t.dat", v2(16, 2, whole)),
            ("b_t.dat", v2(16, 2, whole)),
            ("c_t.dat", b"\x07\x08V1\x08\x07 an older format".to_vec()),
            (
                "d_t.dat",
                V2_MAGIC[..].iter().chain(&[1, 2, 3]).copied().collect(),
            ),
            ("e_t.dat", v2(16, 500, 60)),
            ("f_t.dat", v2(8, 2, whole)),
            ("g_t.dat", v2(16, 2, whole)),
            ("x.dat", v2(16, 2, whole)),
        ];
        for (name, data) in &files {
            std::fs::write(dir.join(name), data).unwrap();
        }
        let held = unreadable(&dir.join("g_t.dat"));
        let scan = scan_templates(&dir, 10_000, 1);
        drop(held);
        assert_eq!(
            (
                scan.valid_templates,
                scan.invalid_format,
                scan.damaged_templates,
                scan.read_errors
            ),
            (2, 1, 3, 1)
        );
        assert_eq!(scan.templates.len(), 1);
        assert!(scan.templates_truncated && !scan.truncated);
        assert_eq!(
            scan.entries_scanned, 9,
            "the folder itself and its eight files"
        );

        let cut = scan_templates(&dir, 3, 32);
        assert_eq!((cut.entries_scanned, cut.valid_templates), (3, 2));
        assert!(cut.truncated && !cut.templates_truncated);
    }

    /// 在丢弃之前让别人读不了 `path`：Unix 上去掉所有权限，Windows 上独占地打开它。
    struct Unreadable {
        #[cfg(windows)]
        _held: std::fs::File,
        #[cfg(unix)]
        path: PathBuf,
    }

    fn unreadable(path: &Path) -> Unreadable {
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let held = std::fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(path)
                .unwrap();
            Unreadable { _held: held }
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o000)).unwrap();
            Unreadable {
                path: path.to_path_buf(),
            }
        }
    }

    #[cfg(unix)]
    impl Drop for Unreadable {
        fn drop(&mut self) {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(0o644));
        }
    }

    #[test]
    fn a_scanned_template_yields_cipher_and_xor_key() {
        let dir = weflow_native::fixture::TestDir::new("weflow-keys");
        std::fs::create_dir_all(dir.join("a/b")).unwrap();
        let mut data = V2_MAGIC.to_vec();
        data.extend_from_slice(&16i32.to_le_bytes());
        data.extend_from_slice(&2i32.to_le_bytes());
        data.push(1);
        data.extend((0u8..16).collect::<Vec<_>>());
        data.extend_from_slice(&[0; 16]);
        data.extend_from_slice(&[0, 0]);
        // 尾部 (x, y)，满足 x ^ 0xFF == y ^ 0xD9
        let x = 0xa5u8;
        let y = (x ^ 0xff) ^ 0xd9;
        let n = data.len();
        data[n - 2] = x;
        data[n - 1] = y;
        std::fs::write(dir.join("a/b/x_t.dat"), &data).unwrap();
        std::fs::write(dir.join("a/other.dat"), b"nope").unwrap();
        let scan = scan_templates(&dir, 10_000, 32);
        let template = scan.templates.first().expect("the thumbnail is a template");
        assert_eq!(template.cipher[..4], [0, 1, 2, 3]);
        assert_eq!(template.tail_xor, Some(x ^ 0xff));
    }
}
