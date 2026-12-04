//! 图片密钥的获取。`key image` 只读取 `kvcomm` 中的文件名和账号的缩略图来推导密钥，不用原生辅助程序，
//! 也不访问微信进程；`key image-mem` 在微信内存中找到的候选密钥也在这里用缩略图核对。
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::{json, Value};

use crate::config::clean_account_dir_name;
use crate::error::{AppError, AppResult};
use crate::keys::{clean_wxid, derive_image_keys, scan_templates, verify_derived_aes_key};

/// `--scan-budget` 没有给出时，`key image` 为找样本缩略图最多遍历账号目录中的多少个条目。
pub const DEFAULT_SCAN_BUDGET: usize = 10_000;
/// 最多保留多少张样本缩略图（最近修改的）。
const TEMPLATE_LIMIT: usize = 32;
/// 完整核对密钥时读入的样本文件的大小上限，更大的样本不用。
const MAX_SAMPLE_BYTES: u64 = 16 * 1024 * 1024;

/// 读出 code 的 `kvcomm` 文件，以及读取文件名的方式。
#[derive(Debug, Clone, Serialize, PartialEq, Eq, PartialOrd, Ord, schemars::JsonSchema)]
pub struct CandidateSource {
    /// 文件的路径。
    pub path: PathBuf,
    /// 读取文件名的方式：`loose_decimal_tokens`，即下划线之间的每个数字都当作一个 code。
    pub parsing: &'static str,
}

/// `kvcomm` 的文件名中的一个 code，可能推导出图片密钥。
#[derive(Debug, Serialize)]
pub struct CodeCandidate {
    /// 这个 code。
    pub code: u32,
    /// 文件名中有它的文件。
    pub sources: Vec<CandidateSource>,
}

/// `kvcomm` 文件夹中读不了的目录或文件。
#[derive(Debug, Serialize)]
pub struct CollectionError {
    /// 目录或文件的路径。
    pub path: PathBuf,
    /// I/O 错误的种类，用 Rust 的名称（`NotFound`、`PermissionDenied` 等）。
    pub kind: String,
}

/// 从 `kvcomm` 文件夹读出的 code，以及读不了的部分。
#[derive(Debug, Default, Serialize)]
pub struct CodeCollection {
    /// 各个 code，从小到大排列。
    pub candidates: Vec<CodeCandidate>,
    /// 能列出内容的文件夹数。
    pub readable_directories: usize,
    /// 读不了的部分，按路径排序。
    pub errors: Vec<CollectionError>,
}

/// 从 `kvcomm` 的文件名读出候选 code：只看 `key_` 开头的文件名（可以去掉末尾的 `.statistic`），
/// 取以下划线分隔的 ASCII 十进制字段，范围为 `1..=u32::MAX`。每个数字都只是宽松的候选，不是密钥。
fn parse_codes(name: &str) -> BTreeSet<u32> {
    let Some(name) = name.strip_prefix("key_") else {
        return BTreeSet::new();
    };
    let name = name.strip_suffix(".statistic").unwrap_or(name);
    name.split('_')
        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        .filter_map(|s| s.parse::<u32>().ok())
        .filter(|n| *n != 0)
        .collect()
}

/// 从给定的目录中按确定的顺序收集候选 code，保留每个不同的来源。
/// 部分目录或条目读不了时，结果同时保留能用的候选和 I/O 的诊断信息。
pub fn collect_codes(directories: &[PathBuf]) -> CodeCollection {
    let mut result = CodeCollection::default();
    let mut candidates = BTreeMap::<u32, BTreeSet<CandidateSource>>::new();
    let directories: BTreeSet<_> = directories.iter().collect();
    for dir in directories {
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => {
                result.readable_directories += 1;
                entries
            }
            Err(e) => {
                result.errors.push(CollectionError {
                    path: dir.clone(),
                    kind: format!("{:?}", e.kind()),
                });
                continue;
            }
        };
        for entry in entries {
            let entry = match entry {
                Ok(e) => e,
                Err(e) => {
                    result.errors.push(CollectionError {
                        path: dir.clone(),
                        kind: format!("{:?}", e.kind()),
                    });
                    continue;
                }
            };
            match entry.file_type() {
                Ok(t) if t.is_file() => {
                    let name = entry.file_name();
                    let Some(name) = name.to_str() else { continue };
                    for code in parse_codes(name) {
                        candidates.entry(code).or_default().insert(CandidateSource {
                            path: entry.path(),
                            parsing: "loose_decimal_tokens",
                        });
                    }
                }
                Err(e) => result.errors.push(CollectionError {
                    path: entry.path(),
                    kind: format!("{:?}", e.kind()),
                }),
                _ => {}
            }
        }
    }
    result
        .errors
        .sort_by(|a, b| a.path.cmp(&b.path).then_with(|| a.kind.cmp(&b.kind)));
    result.candidates = candidates
        .into_iter()
        .map(|(code, sources)| CodeCandidate {
            code,
            sources: sources.into_iter().collect(),
        })
        .collect();
    result
}

/// 选定账号自己的身份，去重：配置的 wxid 和账号目录名各经 [`clean_wxid`]，以及目录名去掉后缀的裸 wxid
/// （[`clean_account_dir_name`]，与 [`Owner::wxid`](crate::owner::Owner::wxid) 的规则相同）。
///
/// 自己取名的微信号 `lily` 的目录 `lily_ab12` 由此有 `lily` 和 `lily_ab12` 两个候选（#1669）。
/// 配置的 wxid 写成路径时不算一个身份，用的是账号目录名（#1663）。不含兄弟账号的名称和 `unknown`。
pub fn account_identities(account: &Path, configured_wxid: Option<&str>) -> BTreeSet<String> {
    let configured = configured_wxid.filter(|wxid| !crate::config::is_path(wxid.trim()));
    let folder = crate::config::account_folder_name(account);
    let bare = folder.as_deref().map(clean_account_dir_name);
    configured
        .into_iter()
        .chain(folder.as_deref())
        .map(clean_wxid)
        .chain(bare)
        .filter(|s| !s.is_empty() && s != "unknown")
        .collect()
}

/// 用 `aes` 和 `xor` 完整解密 `path` 处的样本：能解码成 JPEG，且 JPEG 的结束标记落在 XOR 尾段中，
/// 才能证实推导出的 XOR 密钥。只检查文件头，或者样本没有 XOR 尾段，都无法验证整组密钥。
fn verify_pair(path: &Path, aes: &[u8; 16], xor: u8) -> bool {
    use std::io::Read;
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    let mut data = Vec::new();
    if file
        .take(MAX_SAMPLE_BYTES + 1)
        .read_to_end(&mut data)
        .is_err()
        || data.len() as u64 > MAX_SAMPLE_BYTES
    {
        return false;
    }
    // 15 字节的文件头和 AES 部分的第一个块；文件头偏移 10 处是 XOR 尾段的大小
    let Some(header) = data.first_chunk::<31>() else {
        return false;
    };
    let xor_len = i32::from_le_bytes([header[10], header[11], header[12], header[13]]);
    if crate::decrypt::detect_dat_version(&data) != 2 || xor_len < 2 {
        return false;
    }
    let Ok(decoded) = crate::decrypt::decrypt_dat(&data, xor, Some(aes)) else {
        return false;
    };
    if decoded.ext != ".jpg" || !decoded.data.ends_with(&[0xff, 0xd9]) {
        return false;
    }
    let mut decoder = jpeg_decoder::Decoder::new(decoded.data.as_slice());
    // 不让畸形样本的尺寸导致分配没有上限的像素缓冲区。
    decoder.set_max_decoding_buffer_size(64 * 1024 * 1024);
    decoder.decode().is_ok_and(|pixels| !pixels.is_empty())
}

/// `account` 处账号的图片密钥（`key image`）：由 `directories` 中的 code 和账号的身份推导，
/// 用账号目录前 `budget` 个条目中找到的缩略图核对。
///
/// # Errors
/// 没有目录或预算为 0 时返回用法错误。目录都读不了、没有候选 code、找不到样本缩略图、
/// 没有 code 推导出的密钥能打开样本，或者有不止一组密钥能打开时，返回对应的 `image_key_*` 错误（退出码 4），
/// 详情中附带采集和扫描的诊断信息。
pub fn acquire_image_keys(
    directories: &[PathBuf],
    account: &Path,
    wxid: Option<&str>,
    budget: usize,
) -> AppResult<crate::contract::ImageKeys> {
    if directories.is_empty() || budget == 0 {
        return Err(AppError::usage(
            "image-key acquisition needs kvcomm directories and a nonzero scan budget\nNo kvcomm directory was found: pass --kvcomm-dir, and keep --scan-budget above 0.",
        ));
    }
    let collection = collect_codes(directories);
    let collection_diagnostics = json!({
        "readable_directories": collection.readable_directories,
        "candidate_codes": collection.candidates.len(), "errors": collection.errors,
    });
    let fail = |code, message: &str, scan: Option<Value>| {
        AppError::new(code, message, 4)
            .with_details(json!({ "collection": collection_diagnostics, "scan": scan }))
    };
    if collection.readable_directories == 0 {
        return Err(fail(
            "image_key_directory_unreadable",
            "No kvcomm directory could be read",
            None,
        ));
    }
    if collection.candidates.is_empty() {
        return Err(fail(
            "image_key_no_candidates",
            "No candidate code found in the kvcomm filenames",
            None,
        ));
    }
    let identities = account_identities(account, wxid);
    let scan = scan_templates(account, budget, TEMPLATE_LIMIT);
    let diagnostics =
        serde_json::to_value(&scan).map_err(|err| AppError::runtime(format!("{err:#}")))?;
    if scan.templates.is_empty() {
        return Err(fail(
            "image_key_no_template",
            "No valid V2 thumbnail found in the selected account",
            Some(diagnostics),
        ));
    }
    // 以推导出的密钥组合为键，而不是 code 与 wxid 的组合或枚举的顺序
    let mut matches = BTreeMap::<(u8, [u8; 16]), (bool, BTreeSet<CandidateSource>)>::new();
    for identity in identities {
        for candidate in &collection.candidates {
            let (xor, aes) = derive_image_keys(candidate.code.into(), &identity);
            let templates: Vec<_> = scan
                .templates
                .iter()
                .filter(|t| verify_derived_aes_key(&aes, &t.cipher))
                .collect();
            if templates.is_empty() {
                continue;
            }
            let verified = templates
                .iter()
                .any(|t| t.tail_xor == Some(xor) && verify_pair(&t.path, &aes, xor));
            let entry = matches.entry((xor, aes)).or_default();
            entry.0 |= verified;
            entry.1.extend(candidate.sources.iter().cloned());
        }
    }
    if matches.is_empty() {
        return Err(fail(
            "image_key_verification_failed",
            "The cached codes do not match the selected account's V2 samples",
            Some(diagnostics),
        ));
    }
    // 也通过了完整 JPEG 验证的组合，优先于只是碰巧解出图片头的组合
    if matches.len() > 1 && matches.values().filter(|m| m.0).count() == 1 {
        matches.retain(|_, m| m.0);
    }
    let mut pairs = matches.into_iter();
    let (Some(((xor, aes), (verified, sources))), None) = (pairs.next(), pairs.next()) else {
        return Err(fail(
            "image_key_ambiguous",
            "Multiple distinct image-key pairs match the selected account; no pair was chosen",
            Some(diagnostics),
        ));
    };
    Ok(crate::contract::ImageKeys {
        image_xor_key: Some(xor),
        image_aes_key: Some(aes.into_iter().map(char::from).collect()),
        verified,
        verification: if verified {
            "jpeg_decode_and_xor_tail"
        } else {
            "aes_header_only"
        }
        .into(),
        sources: sources.into_iter().collect(),
        collection: collection_diagnostics,
        scan: diagnostics,
        saved: Vec::new(),
    })
}

/// Linux 微信在用户主目录下的 `xwechat` 目录。
const LINUX_XWECHAT_ROOTS: [&str; 3] = [
    ".xwechat",
    "Documents/WeChat_Data/home/.xwechat",
    "Documents/.xwechat",
];

/// macOS 微信 4 在用户主目录下存放 `net*/kvcomm` 目录的目录（#869）。
const MACOS_APP_DATA: &str = "Library/Containers/com.tencent.xinWeChat/Data/Documents/app_data";

/// 这个平台上 `kvcomm` 的位置是否已知；已知时 `key image` 不需要 `--kvcomm-dir`。
pub const HAS_DEFAULT_KVCOMM_DIRS: bool = cfg!(any(
    windows,
    target_os = "macos",
    all(target_os = "linux", target_arch = "x86_64")
));

/// 微信保存的、已经存在的 `net*/kvcomm` 目录（`net`、`net_1` 等）。
///
/// Windows 上在 `%APPDATA%\Tencent\xwechat` 下，macOS 上在微信容器中的 `app_data` 下，
/// Linux x64 上在用户主目录的各个 `xwechat` 目录下；在 `sudo` 下用户主目录取调用者的（#861）。
/// 其他平台没有已知的位置，调用方必须明确给出目录。
pub fn default_kvcomm_dirs() -> Vec<PathBuf> {
    if cfg!(windows) {
        let Some(appdata) = std::env::var_os("APPDATA") else {
            return Vec::new();
        };
        return net_kvcomm_dirs(&Path::new(&appdata).join("Tencent").join("xwechat"));
    }
    if !HAS_DEFAULT_KVCOMM_DIRS {
        return Vec::new();
    }
    let Some(home) = crate::sudo_caller::home_dir() else {
        return Vec::new();
    };
    if cfg!(target_os = "macos") {
        return net_kvcomm_dirs(&home.join(MACOS_APP_DATA));
    }
    let dirs: BTreeSet<_> = LINUX_XWECHAT_ROOTS
        .iter()
        .flat_map(|root| net_kvcomm_dirs(&home.join(root)))
        .collect();
    dirs.into_iter().collect()
}

/// `xwechat` 下的 `net*/kvcomm` 目录，已排序。
fn net_kvcomm_dirs(xwechat: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(xwechat) else {
        return Vec::new();
    };
    let mut dirs: Vec<_> = entries
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("net"))
        .map(|e| e.path().join("kvcomm"))
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    dirs
}

/// 没有给出密文时，`key image-mem` 用多少个不同缩略图的首块尝试微信内存的每个窗口；每多一个，
/// 每个窗口就多解密一次。
pub const MEMORY_SCAN_CIPHERTEXTS: usize = 3;

/// `account` 中最新的 V2 缩略图，最新的在前：`key image-mem` 用它们的首块搜索微信的内存，
/// 找到的每个密钥都用全部这些缩略图核对。
///
/// # Errors
///
/// 账号在扫描预算内没有 V2 缩略图时返回 `image_key_no_template`。
pub fn memory_samples(account: &Path) -> AppResult<Vec<crate::keys::ImageTemplate>> {
    let scan = scan_templates(account, DEFAULT_SCAN_BUDGET, TEMPLATE_LIMIT);
    if scan.templates.is_empty() {
        let diagnostics = serde_json::to_value(&scan).unwrap_or(Value::Null);
        return Err(AppError::new(
            "image_key_no_template",
            "No valid V2 thumbnail found in the selected account; open a few images in WeChat first",
            4,
        )
        .with_details(json!({ "scan": diagnostics })));
    }
    Ok(scan.templates)
}

/// `key image-mem` 搜索微信内存时用的首块：`samples` 中最新的 [`MEMORY_SCAN_CIPHERTEXTS`] 个互不相同的首块。
pub fn memory_ciphertexts(samples: &[crate::keys::ImageTemplate]) -> Vec<[u8; 16]> {
    let mut seen = BTreeSet::new();
    samples
        .iter()
        .map(|sample| sample.cipher)
        .filter(|cipher| seen.insert(*cipher))
        .take(MEMORY_SCAN_CIPHERTEXTS)
        .collect()
}

/// 在微信内存中找到的密钥是怎样用账号的缩略图确认的。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryKeyCheck {
    /// 用这个密钥和从缩略图尾段读出的这个 XOR 密钥，一张缩略图能整张解码成 JPEG。
    DecodedWithXor(u8),
    /// 这么多张（两张或更多）首块不同的缩略图，首块都能解成图片头。
    FirstBlocks(usize),
}

/// 在微信内存中找到的候选密钥 `key` 是否就是账号的图片 AES 密钥；不是时为 `None`。
///
/// `samples` 中有一张缩略图能用它和尾段给出的 XOR 密钥整张解码成 JPEG，
/// 或者至少两张首块不同的缩略图的首块都能用它解成图片头时，才算是。
/// 在一次完整的扫描中，随机的内存窗口碰巧通过单个块的图片头检查的次数不少，所以需要这两个条件之一。
pub fn check_memory_key(
    samples: &[crate::keys::ImageTemplate],
    key: &[u8; 16],
) -> Option<MemoryKeyCheck> {
    let matched: Vec<_> = samples
        .iter()
        .filter(|sample| weflow_native::image_key_scan::decrypts_to_image(key, &sample.cipher))
        .collect();
    if let Some(xor) = matched.iter().find_map(|sample| {
        let xor = sample.tail_xor?;
        verify_pair(&sample.path, key, xor).then_some(xor)
    }) {
        return Some(MemoryKeyCheck::DecodedWithXor(xor));
    }
    let distinct: BTreeSet<_> = matched.iter().map(|sample| sample.cipher).collect();
    (distinct.len() >= 2).then_some(MemoryKeyCheck::FirstBlocks(distinct.len()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::ImageTemplate;

    fn sample(cipher: u8) -> ImageTemplate {
        ImageTemplate {
            path: PathBuf::from(format!("{cipher}_t.dat")),
            cipher: [cipher; 16],
            tail_xor: None,
            modified: None,
        }
    }

    #[test]
    fn net_kvcomm_dirs_lists_each_net_directory_with_a_kvcomm() {
        let dir = weflow_native::fixture::TestDir::new("weflow-kvcomm-dirs");
        for name in ["net_1/kvcomm", "net/kvcomm", "other/kvcomm", "net_2"] {
            std::fs::create_dir_all(dir.join(name)).unwrap();
        }
        assert_eq!(
            net_kvcomm_dirs(&dir),
            [
                dir.join("net").join("kvcomm"),
                dir.join("net_1").join("kvcomm")
            ]
        );
        assert!(net_kvcomm_dirs(&dir.join("missing")).is_empty());
    }

    /// 只在子进程中运行的测试：父测试把用户的主目录和 `APPDATA` 指向自己的临时文件夹，并设上这个变量。
    const CHILD: &str = "WEFLOW_TEST_KVCOMM_CHILD";

    /// 在微信保存 `kvcomm` 的位置找到它的各个 `net*/kvcomm`：Windows 上在 `%APPDATA%\Tencent\xwechat` 下，
    /// macOS 上在微信容器的 `app_data` 下，Linux x64 上在用户主目录的几个 `xwechat` 目录下。
    #[test]
    fn kvcomm_folders_are_found_where_wechat_keeps_them() {
        let home = weflow_native::fixture::TestDir::new("weflow-kvcomm-home");
        for dir in [
            "Tencent/xwechat/net/kvcomm",
            "Tencent/xwechat/net_1/kvcomm",
            "Tencent/xwechat/other/kvcomm",
            "Library/Containers/com.tencent.xinWeChat/Data/Documents/app_data/net/kvcomm",
            ".xwechat/net/kvcomm",
            "Documents/.xwechat/net_1/kvcomm",
            "Documents/WeChat_Data/home/.xwechat/net/kvcomm",
        ] {
            std::fs::create_dir_all(home.join(dir)).unwrap();
        }
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "image_keys::tests::lists_the_kvcomm_folders_under_home",
                "--test-threads=1",
            ])
            .env("HOME", &*home)
            .env("APPDATA", &*home)
            .env(CHILD, "1")
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "the child test failed: {status}");
    }

    /// 由 [`kvcomm_folders_are_found_where_wechat_keeps_them`] 在主目录和 `APPDATA` 都指向临时文件夹的子进程中运行。
    #[test]
    #[ignore = "另一个测试的子进程"]
    fn lists_the_kvcomm_folders_under_home() {
        if std::env::var_os(CHILD).is_none() {
            return;
        }
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        let found = default_kvcomm_dirs();
        let want: Vec<PathBuf> = if cfg!(windows) {
            let xwechat = home.join("Tencent").join("xwechat");
            vec![
                xwechat.join("net").join("kvcomm"),
                xwechat.join("net_1").join("kvcomm"),
            ]
        } else if cfg!(target_os = "macos") {
            vec![home.join(MACOS_APP_DATA).join("net").join("kvcomm")]
        } else if HAS_DEFAULT_KVCOMM_DIRS {
            let mut dirs = vec![
                home.join(".xwechat/net/kvcomm"),
                home.join("Documents/.xwechat/net_1/kvcomm"),
                home.join("Documents/WeChat_Data/home/.xwechat/net/kvcomm"),
            ];
            dirs.sort();
            dirs
        } else {
            Vec::new()
        };
        assert_eq!(found, want);
    }

    #[test]
    fn memory_ciphertexts_are_a_few_distinct_first_blocks_newest_first() {
        let samples = [sample(1), sample(1), sample(2), sample(3), sample(4)];
        assert_eq!(
            memory_ciphertexts(&samples),
            [[1; 16], [2; 16], [3; 16]],
            "duplicates skipped, at most {MEMORY_SCAN_CIPHERTEXTS}"
        );
    }
}
