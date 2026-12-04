//! 查找和解密消息图片时文件以外的部分：`.dat` 和缓存文件的命名、清晰度的等级、拆开 WXGF（HEVC），
//! 以及 JPEG 的完整性检查。
use std::path::{Path, PathBuf};

use chrono::{Datelike, Local, TimeZone};

use crate::api::sanitize_file_name;
use crate::message::xml::rx;
use crate::num::count_f64;

pub mod ending;

// ───────────────────────── 命名 ─────────────────────────

/// `s` 是否为 32 位十六进制数字。
pub fn looks_like_md5(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// `path` 的文件名，转成小写；没有文件名时为空。
fn file_name_lower(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

/// 转成小写的 `base` 去掉末尾的一个版本后缀：`_thumb`、`_hd`、`_t` 这些已知的后缀，
/// 或者 `_`、`.` 加一个小写字母。
fn strip_dat_variant_suffix(base: &str) -> String {
    let lower = base.to_lowercase();
    for suffix in [
        "_thumb", ".thumb", "_hd", ".hd", "_h", ".h", "_b", ".b", "_w", ".w", "_t", ".t", "_c",
        ".c",
    ] {
        if lower.ends_with(suffix) {
            return lower[..lower.len() - suffix.len()].to_string();
        }
    }
    let b = lower.as_bytes();
    if b.len() >= 2
        && (b[b.len() - 2] == b'.' || b[b.len() - 2] == b'_')
        && b[b.len() - 1].is_ascii_lowercase()
    {
        return lower[..lower.len() - 2].to_string();
    }
    lower
}

/// 图片文件的基名：转成小写，去掉 `.dat` 或 `.jpg` 以及所有的版本后缀。
pub fn normalize_dat_base(name: &str) -> String {
    let mut base = name.to_lowercase();
    if base.ends_with(".dat") || base.ends_with(".jpg") {
        base.truncate(base.len() - 4);
    }
    loop {
        let stripped = strip_dat_variant_suffix(&base);
        if stripped == base {
            return base;
        }
        base = stripped;
    }
}

/// 文件名 `name` 是否含缩略图的标记（`_t.dat`、`.t.dat` 或 `_thumb.dat`）。
fn is_thumbnail_dat(name: &str) -> bool {
    let l = name.to_lowercase();
    l.contains("_t.dat") || l.contains(".t.dat") || l.contains("_thumb.dat")
}

/// `.dat` 文件是否为微信下载的原图：文件名去掉 `.dat` 后以 `_h`、`.h`、`_hd` 或 `.hd` 结尾。
pub fn is_hd_dat_path(dat_path: &str) -> bool {
    let name = file_name_lower(dat_path);
    let Some(stem) = name.strip_suffix(".dat") else {
        return false;
    };
    stem.ends_with("_h") || stem.ends_with(".h") || stem.ends_with("_hd") || stem.ends_with(".hd")
}

/// `.dat` 文件是否为缩略图：文件名含 `_t.dat`、`.t.dat` 或 `_thumb.dat`。
pub fn is_t_variant_dat(dat_path: &str) -> bool {
    is_thumbnail_dat(&file_name_lower(dat_path))
}

/// `.dat` 文件是否就是 `base_md5` 本身的图片，即 `<md5>.dat`。
pub fn is_base_dat_path(dat_path: &str, base_md5: &str) -> bool {
    let base = base_md5.trim().to_lowercase();
    !base.is_empty() && file_name_lower(dat_path) == format!("{base}.dat")
}

/// `path`（`?` 之前的部分）的文件名主干和扩展名，都转成小写；扩展名带 `.`，没有时为空。
fn stem_and_ext(path: &str) -> (String, String) {
    let raw = path.split('?').next().unwrap_or("");
    let name = Path::new(raw)
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    match name.rfind('.') {
        Some(i) if i > 0 => (name[..i].to_lowercase(), name[i..].to_lowercase()),
        _ => (name.to_lowercase(), String::new()),
    }
}

/// 解密缓存的文件是否为高清版本（`…_hd.jpg`）。
pub fn is_hd_path(path: &str) -> bool {
    stem_and_ext(path).0.ends_with("_hd")
}

/// `path` 是否为缩略图，按文件名中的子串判断。
///
/// 文件名转成小写后含 `_thumb`、`_t` 或 `.t.` 时为缩略图，与桌面版的判断相同。只看文件名，不看文件夹：
/// 会话或文件夹的名字形如 `wxid_t…` 或 `my_temp` 时，其中的图片不会因此都算缩略图。
pub fn is_thumbnail_path(path: &str) -> bool {
    let l = file_name_lower(path);
    l.contains("_thumb") || l.contains("_t") || l.contains(".t.")
}

/// 只保留 `raw_suffix` 中的小写字母、数字和 `.`、`_`、`-`；不以 `_` 或 `.` 开头时在前面加上 `_`，
/// 什么都不剩时为空。
fn safe_suffix(raw_suffix: &str) -> String {
    let safe: String = raw_suffix
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
        .collect();
    if safe.is_empty() {
        String::new()
    } else if safe.starts_with('_') || safe.starts_with('.') {
        safe
    } else {
        format!("_{safe}")
    }
}

/// 缓存文件名中表示 `.dat` 版本的后缀：原图为 `_hd`，其他为 `.dat` 文件名中基名之后的部分（[`safe_suffix`]）。
fn cache_variant_suffix_from_dat(dat_path: &str) -> String {
    if is_hd_dat_path(dat_path) {
        return "_hd".into();
    }
    let lower = file_name_lower(dat_path);
    let stem = lower.strip_suffix(".dat").unwrap_or(&lower).to_string();
    let base = normalize_dat_base(&stem);
    safe_suffix(&stem[base.len().min(stem.len())..])
}

/// 在缓存中查找时依次尝试的版本后缀：先是 `primary` 和 `_hd`（`prefer_hd` 时 `_hd` 在前），
/// 然后是其余的后缀，最后是不带后缀；每个后缀只出现一次。
fn suffix_search_order(primary: &str, prefer_hd: bool) -> Vec<&str> {
    const FALLBACK: [&str; 11] = [
        "_hd", "_thumb", "_t", ".t", "_b", ".b", "_w", ".w", "_c", ".c", "",
    ];
    let first = if prefer_hd {
        ["_hd", primary]
    } else {
        [primary, "_hd"]
    };
    let mut ordered = Vec::with_capacity(first.len() + FALLBACK.len());
    for suffix in first.into_iter().chain(FALLBACK) {
        if !ordered.contains(&suffix) {
            ordered.push(suffix);
        }
    }
    ordered
}

/// 会话在缓存中的文件夹名（见 [`sanitize_file_name`]）；没有会话或名称什么都不剩时为 `unknown`。
pub(crate) fn session_folder(session_id: Option<&str>) -> String {
    const UNKNOWN: &str = "unknown";
    sanitize_file_name(session_id.unwrap_or(UNKNOWN), UNKNOWN)
}

/// 修改时间为 `modified` 的 `.dat` 文件的缓存文件夹：这个时间在本地时区的 `YYYY-MM`；没有时用现在的时间。
pub fn month_folder(modified: Option<std::time::SystemTime>) -> String {
    let dt = modified
        .map(chrono::DateTime::<Local>::from)
        .unwrap_or_else(Local::now);
    format!("{}-{:02}", dt.year(), dt.month())
}

/// 消息的创建时间（秒或毫秒）在本地时区的 `YYYY-MM`；没有、不是正数或无效时为空。
pub fn year_month_from_create_time(create_time: Option<i64>) -> String {
    let Some(raw) = create_time.filter(|t| *t > 0) else {
        return String::new();
    };
    let ms = if raw > 1_000_000_000_000 {
        raw
    } else {
        raw * 1000
    };
    match Local.timestamp_millis_opt(ms).single() {
        Some(d) => format!("{}-{:02}", d.year(), d.month()),
        None => String::new(),
    }
}

/// 会话的附件文件夹：微信把聊天附件放在 `md5(用户名)` 下，用户名先转成小写。
/// 即 [`session_dirs_for_storage`] 的第一个；用户名为空时为空。
pub fn session_dir_for_storage(session_id: &str) -> String {
    session_dirs_for_storage(session_id)
        .into_iter()
        .next()
        .unwrap_or_default()
}

/// 会话的附件可能所在的 `msg/attach` 下的文件夹，可能性大的在前（#657）。
///
/// 第一个是完整用户名的 `md5`；用户名能像账号目录名那样去掉后缀（`clean_account_dir_name`）时，
/// 再加上去掉后缀后的 `md5`，这是桌面版查找的文件夹。本身就是 md5 的用户名就是它自己的文件夹。
pub fn session_dirs_for_storage(session_id: &str) -> Vec<String> {
    let normalized = session_id.trim().to_lowercase();
    if normalized.is_empty() {
        return Vec::new();
    }
    if looks_like_md5(&normalized) {
        return vec![normalized];
    }
    let mut dirs = vec![md5_hex(&normalized)];
    let cleaned = crate::config::clean_account_dir_name(&normalized).to_lowercase();
    if !cleaned.is_empty() && cleaned != normalized {
        dirs.push(if looks_like_md5(&cleaned) {
            cleaned
        } else {
            md5_hex(&cleaned)
        });
    }
    dirs
}

/// `text` 的 MD5，写成小写的十六进制。
fn md5_hex(text: &str) -> String {
    use md5::{Digest, Md5};
    Md5::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// 名为 `file_name` 的 `.dat` 文件是否可能属于图片 `base_md5`（小写）：`<md5>.dat`、`<md5>_t.dat` 这样的版本，
/// 或者规范化后就是这个 MD5 的名称。
pub fn is_hardlink_candidate_name(file_name: &str, base_md5: &str) -> bool {
    let lower = file_name.trim().to_lowercase();
    let Some(base) = lower.strip_suffix(".dat") else {
        return false;
    };
    if base == base_md5 {
        return true;
    }
    if base.starts_with(&format!("{base_md5}_")) || base.starts_with(&format!("{base_md5}.")) {
        return true;
    }
    if base.len() == base_md5.len() + 1 && base.starts_with(base_md5) {
        return true;
    }
    normalize_dat_base(base) == base_md5
}

/// `path` 是否在图片文件夹（`img`、`image` 或 `msgimg`，不分大小写）中。
pub fn is_img_scoped_dat_path(path: &str) -> bool {
    rx(r"[\\/](img|image|msgimg)[\\/]").is_match(&path.to_lowercase())
}

// ───────────────────────── 缓存的布局 ─────────────────────────

/// 解密缓存中图片文件的扩展名。
const CACHE_EXTENSIONS: [&str; 5] = [".jpg", ".jpeg", ".png", ".gif", ".webp"];

/// 从 `dat_path` 解密出的图片在缓存 `root` 中的位置：`<会话>/<月份>/<md5><版本后缀><扩展名>`，
/// 月份是 `.dat` 文件的 [`month_folder`]。
pub fn cache_output_path(
    root: &Path,
    dat_path: &str,
    month: &str,
    ext: &str,
    session_id: Option<&str>,
) -> PathBuf {
    let lower = file_name_lower(dat_path);
    let base = lower.strip_suffix(".dat").unwrap_or(&lower).to_string();
    let normalized = normalize_dat_base(&base);
    let suffix = cache_variant_suffix_from_dat(dat_path);
    root.join(session_folder(session_id))
        .join(month)
        .join(format!("{normalized}{suffix}{ext}"))
}

/// 从 `dat_path` 解密出的图片在缓存 `root` 中所有可能的位置，可能性最大的在前：
/// 先是 [`cache_output_path`] 的布局（`prefer_hd` 时原图的后缀在前），然后是旧的布局。
pub fn cache_output_candidates(
    root: &Path,
    dat_path: &str,
    month: &str,
    session_id: Option<&str>,
    prefer_hd: bool,
) -> Vec<PathBuf> {
    let candidates = CacheCandidates::new(root, dat_path, month, session_id, prefer_hd);
    let mut out = Vec::new();
    for folder in candidates.folders() {
        folder.each_name(|name| out.push(folder.path().join(name)));
    }
    out
}

/// 按三个文件夹及每个文件夹中尝试的名称表示的 [`cache_output_candidates`]：查找时先用文件夹的列表核对名称，
/// 再拼成路径。一张图片要尝试 125 到 135 个名称，其中存在的很少。
#[derive(Debug)]
pub struct CacheCandidates {
    /// 每个候选名称开头的基名。
    normalized: String,
    /// `.dat` 文件的版本后缀。
    primary: String,
    prefer_hd: bool,
    /// 会话的月份文件夹、图片自己的文件夹（旧的布局）和根文件夹（最旧的布局）。
    paths: [PathBuf; 3],
}

/// [`CacheCandidates`] 中的一个文件夹。
#[derive(Clone, Copy, Debug)]
pub struct CacheFolder<'a> {
    of: &'a CacheCandidates,
    path: &'a Path,
    /// 名称是否按查找顺序带上每个版本后缀；为 `false` 时只用根文件夹的三种后缀。
    variants: bool,
}

impl CacheCandidates {
    /// 从 `dat_path` 解密出的图片的候选位置，与 [`cache_output_candidates`] 相同。
    pub fn new(
        root: &Path,
        dat_path: &str,
        month: &str,
        session_id: Option<&str>,
        prefer_hd: bool,
    ) -> Self {
        let lower = file_name_lower(dat_path);
        let base = lower.strip_suffix(".dat").unwrap_or(&lower);
        let normalized = normalize_dat_base(base);
        let current = root.join(session_folder(session_id)).join(month);
        let legacy = root.join(&normalized);
        Self {
            primary: cache_variant_suffix_from_dat(dat_path),
            prefer_hd,
            paths: [current, legacy, root.to_path_buf()],
            normalized,
        }
    }

    /// 各个文件夹，按尝试的顺序排列。
    pub fn folders(&self) -> [CacheFolder<'_>; 3] {
        let [current, legacy, root] = &self.paths;
        [(current, true), (legacy, true), (root, false)].map(|(path, variants)| CacheFolder {
            of: self,
            path,
            variants,
        })
    }
}

impl CacheFolder<'_> {
    /// 文件夹的路径。
    pub fn path(&self) -> &Path {
        self.path
    }

    /// 按顺序用这个文件夹中尝试的每个文件名调用 `found`；候选路径就是 [`Self::path`] 加上这些名称。
    /// 名称都是小写，与缓存写入时相同。
    pub fn each_name(&self, mut found: impl FnMut(&str)) {
        let normalized = &self.of.normalized;
        let mut name = String::with_capacity(normalized.len() + 12);
        let mut tried = |suffix: &str, ext: &str| {
            name.clear();
            name.push_str(normalized);
            name.push_str(suffix);
            name.push_str(ext);
            found(&name);
        };
        if self.variants {
            for suffix in suffix_search_order(&self.of.primary, self.of.prefer_hd) {
                for ext in CACHE_EXTENSIONS {
                    tried(suffix, ext);
                }
            }
        } else {
            for ext in CACHE_EXTENSIONS {
                for suffix in ["", "_t", "_hd"] {
                    tried(suffix, ext);
                }
            }
        }
    }
}

/// `path` 的扩展名是否为缓存保存的图片格式（GIF、PNG、JPEG 或 WebP）。
pub fn is_image_file(path: &str) -> bool {
    matches!(
        stem_and_ext(path).1.as_str(),
        ".gif" | ".png" | ".jpg" | ".jpeg" | ".webp"
    )
}

/// 图片扩展名（带 `.`，不分大小写）对应的 MIME 类型；不认识的扩展名为 `None`。
pub fn mime_from_extension(ext: &str) -> Option<&'static str> {
    match ext.to_lowercase().as_str() {
        ".gif" => Some("image/gif"),
        ".png" => Some("image/png"),
        ".jpg" | ".jpeg" => Some("image/jpeg"),
        ".webp" => Some("image/webp"),
        _ => None,
    }
}

/// 微信的文件、微信的服务器和 WeFlow 的缓存中的四种图片格式，按文件开头的字节判断。
///
/// 按内容给图片命名或提供图片的地方都在这里判断，再补上只有它自己知道的部分
/// （WXGF、BMP、HEIF，以及判断不出时用的扩展名）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageFormat {
    /// GIF 图片。
    Gif,
    /// PNG 图片。
    Png,
    /// JPEG 图片。
    Jpeg,
    /// WebP 图片。
    Webp,
}

impl ImageFormat {
    /// `bytes` 开头表明的格式：`GIF`、`\x89PNG`、`FF D8 FF`，或者 `RIFF` 且从第 8 个字节起为 `WEBP`。
    pub fn of(bytes: &[u8]) -> Option<Self> {
        if bytes.starts_with(b"GIF") {
            Some(Self::Gif)
        } else if bytes.starts_with(b"\x89PNG") {
            Some(Self::Png)
        } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
            Some(Self::Jpeg)
        } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP".as_slice()) {
            Some(Self::Webp)
        } else {
            None
        }
    }

    /// 带 `.` 的文件扩展名。
    pub fn extension(self) -> &'static str {
        match self {
            Self::Gif => ".gif",
            Self::Png => ".png",
            Self::Jpeg => ".jpg",
            Self::Webp => ".webp",
        }
    }

    /// MIME 类型。
    pub fn mime(self) -> &'static str {
        match self {
            Self::Gif => "image/gif",
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Webp => "image/webp",
        }
    }
}

/// 按开头的字节判断的图片扩展名（至少要 12 个字节，只认四种格式）。
pub fn detect_image_extension(b: &[u8]) -> Option<&'static str> {
    if b.len() < 12 {
        return None;
    }
    ImageFormat::of(b).map(ImageFormat::extension)
}

// ───────────────────────── JPEG 的完整性 ─────────────────────────

/// `data` 中为 0 的字节数，每 255 个字节用一个 `u8` 计数一次：编译器会把这样的计数变成向量比较和加法，
/// 而对整段逐字节计数时每步只处理一个字节。缓存的图片要整个读入后用它计数。
fn count_zeros(data: &[u8]) -> usize {
    data.chunks(255)
        .map(|chunk| usize::from(chunk.iter().fold(0u8, |n, &b| n + u8::from(b == 0))))
        .sum()
}

/// JPEG 是否可能损坏：编码器被送入无效数据时，写出的扫描数据几乎全是 0。
///
/// 不到 4096 字节的不算。整个文件 98.5% 以上是 0 时算损坏；文件头中有 ffmpeg 编码器的标记 `Lavc` 时，
/// 扫描数据 98.5% 以上是 0 也算损坏，找不到完整的扫描数据或扫描数据不到 1024 字节时，整个文件 95% 以上是 0 就算。
pub fn is_likely_corrupted_jpeg(data: &[u8]) -> bool {
    if data.len() < 4096 {
        return false;
    }
    let zero_ratio = count_f64(count_zeros(data)) / count_f64(data.len());
    if zero_ratio >= 0.985 {
        return true;
    }
    let has_lavc = data.len() >= 24 && data[..24].windows(4).any(|w| w == b"Lavc");
    if !has_lavc {
        return false;
    }
    let Some(sos) = (2..data.len() - 1).find(|&i| data[i] == 0xff && data[i + 1] == 0xda) else {
        return zero_ratio >= 0.95;
    };
    if sos + 4 >= data.len() {
        return zero_ratio >= 0.95;
    }
    let sos_len = ((data[sos + 2] as usize) << 8) | data[sos + 3] as usize;
    let scan_start = sos + 2 + sos_len;
    if scan_start + 2 >= data.len() {
        return zero_ratio >= 0.95;
    }
    let Some(eoi) = (scan_start..=data.len() - 2)
        .rev()
        .find(|&i| data[i] == 0xff && data[i + 1] == 0xd9)
    else {
        return zero_ratio >= 0.95;
    };
    if eoi <= scan_start {
        return zero_ratio >= 0.95;
    }
    let scan = &data[scan_start..eoi];
    if scan.len() < 1024 {
        return zero_ratio >= 0.95;
    }
    count_f64(count_zeros(scan)) / count_f64(scan.len()) >= 0.985
}

// ───────────────────────── WXGF 容器 ─────────────────────────

/// WXGF 数据中（跳过开头 4 个字节）以 3 或 4 字节起始码分隔的 HEVC NAL 单元，不含起始码；
/// 去掉不到 2 个字节和禁止位不为 0 的单元。
fn extract_hevc_nalus(buf: &[u8]) -> Vec<&[u8]> {
    let mut starts: Vec<(usize, usize)> = Vec::new(); // （起始位置，起始码长度）
    let mut i = 4usize;
    while i + 3 < buf.len() {
        let p4 = buf[i] == 0 && buf[i + 1] == 0 && buf[i + 2] == 0 && buf[i + 3] == 1;
        let p3 = buf[i] == 0 && buf[i + 1] == 0 && buf[i + 2] == 1;
        if p4 || p3 {
            let len = if p4 { 4 } else { 3 };
            starts.push((i, len));
            i += len;
            continue;
        }
        i += 1;
    }
    let mut units = Vec::new();
    for (idx, (start, plen)) in starts.iter().enumerate() {
        let end = starts.get(idx + 1).map(|s| s.0).unwrap_or(buf.len());
        let payload_start = start + plen;
        if payload_start >= end {
            continue;
        }
        let payload = &buf[payload_start..end];
        if payload.len() < 2 || payload[0] & 0x80 != 0 {
            continue;
        }
        units.push(payload);
    }
    units
}

/// 把 NAL 单元拼回 Annex B 码流，每个单元前加 4 字节起始码；跳过不到 2 个字节的单元。
fn merge_nalus(units: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    for u in units {
        if u.len() < 2 {
            continue;
        }
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(u);
    }
    out
}

/// 为 WXGF 数据依次尝试的 HEVC 码流及其名称：以 VPS 分隔、含类型 1、19 或 20 条带的各组（最大的在前），
/// 全部 NAL 单元，跳过 4 个字节后的原始负载；去掉重复的和不到 100 字节的码流。
pub fn wxgf_hevc_candidates(buf: &[u8]) -> Vec<(String, Vec<u8>)> {
    let units = extract_hevc_nalus(buf);
    let mut out: Vec<(String, Vec<u8>)> = Vec::new();
    let mut add = |name: String, data: Vec<u8>| {
        if data.len() < 100 || out.iter().any(|(_, d)| *d == data) {
            return;
        }
        out.push((name, data));
    };
    let nal_type = |u: &[u8]| (u[0] >> 1) & 0x3f;
    let vps: Vec<usize> = units
        .iter()
        .enumerate()
        .filter(|(_, u)| u.len() >= 2 && nal_type(u) == 32)
        .map(|(i, _)| i)
        .collect();
    let mut groups: Vec<(usize, Vec<u8>)> = Vec::new();
    for (gi, &start) in vps.iter().enumerate() {
        let end = vps.get(gi + 1).copied().unwrap_or(units.len());
        let group = &units[start..end];
        if !group
            .iter()
            .any(|u| u.len() >= 2 && matches!(nal_type(u), 19 | 20 | 1))
        {
            continue;
        }
        groups.push((gi, merge_nalus(group)));
    }
    groups.sort_by_key(|a| std::cmp::Reverse(a.1.len()));
    for (gi, data) in groups {
        add(format!("group_{gi}"), data);
    }
    add("scan_all_nalus".into(), merge_nalus(&units));
    add("raw_skip4".into(), buf[4.min(buf.len())..].to_vec());
    out
}

/// WXGF 数据的前 4 KiB 内嵌的 JPEG 或 PNG：从签名处直到数据末尾。
pub fn wxgf_embedded_image(buf: &[u8]) -> Option<&[u8]> {
    if buf.len() < 20 || &buf[0..4] != b"wxgf" {
        return None;
    }
    let limit = (buf.len() - 12).min(4096);
    for i in 4..limit {
        if buf[i] == 0xff && buf[i + 1] == 0xd8 && buf[i + 2] == 0xff {
            return Some(&buf[i..]);
        }
        if buf[i] == 0x89 && buf[i + 1] == 0x50 && buf[i + 2] == 0x4e && buf[i + 3] == 0x47 {
            return Some(&buf[i..]);
        }
    }
    None
}

/// `buf` 是否为 WXGF 图片（微信的 HEVC 容器）：以 `wxgf` 开头，且至少有 20 个字节。
pub fn is_wxgf(buf: &[u8]) -> bool {
    buf.len() >= 20 && &buf[0..4] == b"wxgf"
}

/// `buf` 中的图片字节；`buf` 是 WXGF 数据时先转换。
///
/// 返回的数据仍是未解码的 WXGF 时，第二个值是内置解码器（[`crate::hevc`]）无法转换它的原因；
/// 返回的是图片，或者原本就不是 WXGF 时为 `None`。候选码流依次尝试，给出的原因是第一个候选（最大的一组）的，
/// 其余候选都由同一段数据切分而来。
///
/// 内嵌的 JPEG 或 PNG（[`wxgf_embedded_image`]）只在含有完整的图片时使用：它的签名字节也会碰巧出现在
/// HEVC 数据中，其后并不是图片（一个真实账号约 6,000 张 WXGF 中有 3 张，#1112）。
pub fn unwrap_wxgf(buf: Vec<u8>) -> (Vec<u8>, Option<crate::hevc::Unsupported>) {
    if !is_wxgf(&buf) {
        return (buf, None);
    }
    if let Some(inner) = wxgf_embedded_image(&buf).filter(|inner| !ending::is_cut_short(inner)) {
        return (inner.to_vec(), None);
    }
    let candidates = wxgf_hevc_candidates(&buf);
    let mut failure = None;
    for (_, data) in &candidates {
        match crate::hevc::decode_to_jpeg(data) {
            Ok(jpg) => return (jpg, None),
            Err(e) => {
                failure.get_or_insert(e);
            }
        }
    }
    let fallback = candidates
        .first()
        .map(|(_, d)| d.clone())
        .unwrap_or_else(|| buf[4..].to_vec());
    (
        fallback,
        Some(failure.unwrap_or(crate::hevc::Unsupported::NoPicture)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const MD5: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn dat_names_normalize_like_the_desktop_app() {
        assert_eq!(normalize_dat_base(&format!("{MD5}_h.dat")), MD5);
        assert_eq!(normalize_dat_base(&format!("{MD5}_t")), MD5);
        assert_eq!(normalize_dat_base(&format!("{MD5}.thumb.DAT")), MD5);
        assert_eq!(
            normalize_dat_base(&format!("{MD5}_hd_t")),
            MD5,
            "suffixes are stripped repeatedly"
        );
        assert_eq!(
            normalize_dat_base(&format!("{MD5}_x")),
            MD5,
            "any single trailing letter variant"
        );
        assert!(is_hd_dat_path(&format!("/a/{MD5}_h.dat")));
        assert!(is_hd_dat_path(&format!("/a/{MD5}.hd.dat")));
        assert!(!is_hd_dat_path(&format!("/a/{MD5}_t.dat")));
        assert!(is_t_variant_dat(&format!("/a/{MD5}_t.dat")));
        assert!(is_base_dat_path(&format!("/a/{MD5}.dat"), MD5));
    }

    #[test]
    fn hardlink_candidate_names() {
        for ok in [
            format!("{MD5}.dat"),
            format!("{MD5}_h.dat"),
            format!("{MD5}.t.dat"),
            format!("{MD5}x.dat"),
            format!("{}.DAT", MD5.to_uppercase()),
        ] {
            assert!(is_hardlink_candidate_name(&ok, MD5), "{ok}");
        }
        for bad in [
            format!("{MD5}.jpg"),
            "other.dat".to_string(),
            format!("{MD5}f.txt"),
        ] {
            assert!(!is_hardlink_candidate_name(&bad, MD5), "{bad}");
        }
    }

    #[test]
    fn cache_suffixes_and_tiers() {
        assert_eq!(
            cache_variant_suffix_from_dat(&format!("/x/{MD5}_h.dat")),
            "_hd"
        );
        assert_eq!(
            cache_variant_suffix_from_dat(&format!("/x/{MD5}_t.dat")),
            "_t"
        );
        assert_eq!(cache_variant_suffix_from_dat(&format!("/x/{MD5}.dat")), "");
        assert_eq!(
            cache_variant_suffix_from_dat(&format!("/x/{MD5}.t.dat")),
            ".t"
        );
        assert!(is_hd_path(&format!("/c/{MD5}_hd.png")));
        assert!(!is_hd_path(&format!("/c/{MD5}.png")));
        assert!(is_thumbnail_path(&format!("/c/{MD5}_t.jpg")));
        assert!(is_thumbnail_path(&format!("/c/{MD5}.t.jpg")));
        assert!(
            !is_thumbnail_path(&format!("/my_temp/Images/wxid_tom/{MD5}.jpg")),
            "only the file name tells a thumbnail"
        );
        assert_eq!(
            suffix_search_order("_t", false)[..3],
            ["_t", "_hd", "_thumb"]
        );
        assert_eq!(
            suffix_search_order("_t", true)[..3],
            ["_hd", "_t", "_thumb"]
        );
        assert_eq!(suffix_search_order("", false)[0], "");
    }

    #[test]
    fn candidate_list_covers_current_legacy_and_flat_layouts() {
        let root = Path::new("/cache/Images");
        let c = cache_output_candidates(
            root,
            &format!("/nonexistent/{MD5}_h.dat"),
            "2024-05",
            Some("wxid:bob"),
            true,
        );
        assert_eq!(
            c[0].file_name().unwrap().to_string_lossy(),
            format!("{MD5}_hd.jpg")
        );
        assert!(
            c[0].starts_with("/cache/Images/wxid_bob/2024-05"),
            "{:?}",
            c[0]
        );
        assert!(c
            .iter()
            .any(|p| p == &root.join(MD5).join(format!("{MD5}_hd.webp"))));
        assert!(c.iter().any(|p| p == &root.join(format!("{MD5}_t.gif"))));
        let out = cache_output_path(
            root,
            &format!("/nonexistent/{MD5}_t.dat"),
            "2024-05",
            ".png",
            Some("a/b"),
        );
        let out = out.to_string_lossy().replace('\\', "/");
        assert!(out.contains("/a_b/2024-05/"));
        assert!(out.ends_with(&format!("{MD5}_t.png")));
    }

    /// 会话的文件夹总在缓存里面、名称不以空白和点结尾；没有会话或名称什么都不剩时是 `unknown`。
    #[test]
    fn the_session_folder_stays_inside_the_cache() {
        let root = Path::new("/cache/Images");
        for (session, folder) in [
            (Some("wxid_bob"), "wxid_bob"),
            (Some("123@chatroom"), "123@chatroom"),
            (Some(" wxid_bob . "), "wxid_bob"),
            (Some(".."), "unknown"),
            (Some(" "), "unknown"),
            (None, "unknown"),
        ] {
            let dat = format!("/nonexistent/{MD5}.dat");
            let month = root.join(folder).join("2024-05");
            let out = cache_output_path(root, &dat, "2024-05", ".png", session);
            assert_eq!(out, month.join(format!("{MD5}.png")), "{session:?}");
            let candidates = CacheCandidates::new(root, &dat, "2024-05", session, true);
            assert_eq!(candidates.folders()[0].path(), month, "{session:?}");
        }
    }

    /// 一次拼一条路径得到的候选位置，每个后缀列表都用集合去重。
    fn cache_output_candidates_each(
        root: &Path,
        dat_path: &str,
        month: &str,
        session_id: Option<&str>,
        prefer_hd: bool,
    ) -> Vec<PathBuf> {
        let lower = file_name_lower(dat_path);
        let base = lower.strip_suffix(".dat").unwrap_or(&lower).to_string();
        let normalized = normalize_dat_base(&base);
        let primary = cache_variant_suffix_from_dat(dat_path);
        let mut suffixes: Vec<String> = if prefer_hd {
            vec!["_hd".into(), primary]
        } else {
            vec![primary, "_hd".into()]
        };
        suffixes.extend(
            [
                "_hd", "_thumb", "_t", ".t", "_b", ".b", "_w", ".w", "_c", ".c", "",
            ]
            .map(String::from),
        );
        let mut seen = std::collections::HashSet::new();
        suffixes.retain(|s| seen.insert(s.clone()));
        let current = root.join(session_folder(session_id)).join(month);
        let legacy = root.join(&normalized);
        let mut out = Vec::new();
        for dir in [&current, &legacy] {
            for suffix in &suffixes {
                for ext in CACHE_EXTENSIONS {
                    out.push(dir.join(format!("{normalized}{suffix}{ext}")));
                }
            }
        }
        for ext in CACHE_EXTENSIONS {
            out.push(root.join(format!("{normalized}{ext}")));
            out.push(root.join(format!("{normalized}_t{ext}")));
            out.push(root.join(format!("{normalized}_hd{ext}")));
        }
        out
    }

    /// 微信写的以及可能出现的 `.dat` 文件名：大小写任意的 MD5，加上版本后缀、无意义的后缀或者不加后缀。
    fn dat_names() -> impl proptest::strategy::Strategy<Value = String> {
        use proptest::prelude::*;
        let stem = prop_oneof![
            Just(MD5.to_string()),
            Just(MD5.to_uppercase()),
            "[0-9a-fA-F]{0,40}",
            "[a-zA-Z0-9_.é-]{0,12}",
        ];
        let suffix = prop_oneof![
            Just(String::new()),
            proptest::sample::select(vec![
                "_h", ".h", "_hd", ".hd", "_t", ".t", "_thumb", ".thumb", "_b", "_w", ".c", "_x",
                "_hd_t", "_W", "-1",
            ])
            .prop_map(String::from),
            "[._-]?[a-zA-Z0-9]{0,3}",
        ];
        let ext = prop_oneof![Just(".dat"), Just(".DAT"), Just(""), Just(".jpg")];
        (stem, suffix, ext).prop_map(|(stem, suffix, ext)| format!("{stem}{suffix}{ext}"))
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(256))]

        /// 对任意 `.dat` 文件和会话，由文件夹和其中的名称得到的候选位置与一次拼一条路径得到的相同，顺序也相同，
        /// 并且每个名称都是它的路径的小写文件名。
        #[test]
        fn any_dat_file_has_the_candidates_made_one_path_at_a_time(
            name in dat_names(),
            session in proptest::option::of("[a-zA-Z0-9_@:/ .-]{0,16}"),
            prefer_hd in proptest::bool::ANY,
        ) {
            let root = Path::new("/cache/Images");
            let dat = format!("/attach/abc/2024-05/Img/{name}");
            let session = session.as_deref();
            proptest::prop_assert_eq!(
                cache_output_candidates(root, &dat, "2024-05", session, prefer_hd),
                cache_output_candidates_each(root, &dat, "2024-05", session, prefer_hd)
            );
            let candidates = CacheCandidates::new(root, &dat, "2024-05", session, prefer_hd);
            for folder in candidates.folders() {
                let mut names = Vec::new();
                folder.each_name(|n| names.push(n.to_string()));
                for n in names {
                    let path = folder.path().join(&n);
                    proptest::prop_assert_eq!(path.parent(), Some(folder.path()));
                    proptest::prop_assert_eq!(
                        path.file_name().map(|f| f.to_string_lossy().to_lowercase()),
                        Some(n)
                    );
                }
            }
        }
    }

    #[test]
    fn session_dirs_are_md5_of_the_username() {
        assert_eq!(
            session_dir_for_storage("WXID_bob"),
            "8a7b11f2fd24e19a60664a5fe5d56342"
        );
        assert_eq!(session_dir_for_storage(MD5), MD5);
        assert_eq!(session_dir_for_storage(""), "");
        // 结尾像账号目录名的用户名先按完整的名称找，再像桌面版那样去掉后缀找（#657）
        assert_eq!(
            session_dirs_for_storage("name_1998"),
            [md5_hex("name_1998"), md5_hex("name")]
        );
        assert_eq!(
            session_dirs_for_storage("wxid_abc_1a2b"),
            [md5_hex("wxid_abc_1a2b"), md5_hex("wxid_abc")]
        );
        assert_eq!(
            session_dirs_for_storage(&format!("{MD5}_1a2b")),
            [md5_hex(&format!("{MD5}_1a2b")), MD5.to_string()]
        );
        assert_eq!(session_dirs_for_storage("123@chatroom").len(), 1);
        assert!(session_dirs_for_storage("  ").is_empty());
    }

    #[test]
    fn year_month_uses_seconds_or_milliseconds() {
        let a = year_month_from_create_time(Some(1_700_000_000));
        let b = year_month_from_create_time(Some(1_700_000_000_000));
        assert_eq!(a, b);
        assert!(a.starts_with("2023-1"));
        assert_eq!(year_month_from_create_time(None), "");
        assert_eq!(year_month_from_create_time(Some(0)), "");
    }

    #[test]
    fn image_signatures() {
        let mut jpg = vec![0xff, 0xd8, 0xff, 0xe0];
        jpg.extend([0u8; 12]);
        assert_eq!(detect_image_extension(&jpg), Some(".jpg"));
        assert_eq!(detect_image_extension(&jpg[..8]), None, "needs 12 bytes");
        let mut webp = b"RIFF\0\0\0\0WEBP".to_vec();
        webp.push(0);
        assert_eq!(detect_image_extension(&webp), Some(".webp"));
        assert_eq!(detect_image_extension(b"wxgf\0\0\0\0\0\0\0\0"), None);
    }

    #[test]
    fn formats_are_told_by_their_first_bytes() {
        let told = |bytes: &[u8]| ImageFormat::of(bytes).map(|f| (f.extension(), f.mime()));
        assert_eq!(told(b"GIF89a"), Some((".gif", "image/gif")));
        assert_eq!(told(b"\x89PNG\r\n\x1a\n"), Some((".png", "image/png")));
        assert_eq!(told(&[0xff, 0xd8, 0xff]), Some((".jpg", "image/jpeg")));
        assert_eq!(told(b"RIFF\0\0\0\0WEBPVP8 "), Some((".webp", "image/webp")));
        // 不是 WebP 的 RIFF 文件、被截短的开头，以及根本不是图片的数据
        for other in [
            b"RIFF\0\0\0\0WAVEfmt ".as_slice(),
            b"RIFF\0\0\0\0WEB",
            &[0xff, 0xd8],
            b"wxgf",
            b"BM",
            b"",
        ] {
            assert_eq!(told(other), None, "{other:?}");
        }
    }

    #[test]
    fn corrupted_jpegs_are_mostly_zero() {
        let mut good = vec![0xff, 0xd8, 0xff, 0xe0];
        good.extend((0..6000).map(|i| u8::try_from(i % 251 + 1).unwrap()));
        assert!(!is_likely_corrupted_jpeg(&good));
        let mut bad = vec![0xff, 0xd8, 0xff, 0xe0];
        bad.extend(vec![0u8; 6000]);
        assert!(is_likely_corrupted_jpeg(&bad));
        assert!(
            !is_likely_corrupted_jpeg(&bad[..100]),
            "small files are never flagged"
        );
    }

    /// ffmpeg 写的 JPEG（文件头中有 `Lavc`）：文件头之外的表可以很长，所以只看扫描数据（SOS 之后到 EOI 之前）
    /// 是不是几乎全是 0；找不到完整的扫描数据，或者它不到 1024 字节时，退回看整个文件是否 95% 以上是 0。
    #[test]
    fn an_ffmpeg_jpeg_is_judged_by_its_scan_data() {
        // SOI、带 `Lavc` 的 APP0 段，然后是 `tables` 个不为 0 的字节（量化表、霍夫曼表）
        let head = |tables: usize| {
            let mut v = vec![0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10];
            v.extend_from_slice(b"JFIF\0Lavc58.54.100\0");
            v.extend((0..tables).map(|i| u8::try_from(i % 200 + 1).unwrap()));
            v
        };
        // SOS 段（长度 12），之后是 `scan`，再是 EOI
        let with_scan = |tables: usize, scan: &[u8]| {
            let mut v = head(tables);
            v.extend_from_slice(&[0xff, 0xda, 0x00, 0x0c]);
            v.extend_from_slice(&[1; 10]);
            v.extend_from_slice(scan);
            v.extend_from_slice(&[0xff, 0xd9]);
            v
        };
        let zeros = vec![0u8; 4000];
        let mut picture = vec![0u8; 4000];
        for (i, b) in picture.iter_mut().enumerate().step_by(3) {
            *b = u8::try_from(i % 250 + 1).unwrap();
        }
        // 整个文件只有约 60% 是 0：不看扫描数据时认不出来
        assert!(is_likely_corrupted_jpeg(&with_scan(2600, &zeros)));
        assert!(!is_likely_corrupted_jpeg(&with_scan(2600, &picture)));

        // 没有 SOS：整个文件 95% 以上是 0 才算损坏
        let mostly_zero = |zero_share: usize| {
            let mut v = head(0);
            let rest = 5000 - v.len();
            let nonzero = rest * (100 - zero_share) / 100;
            v.extend(std::iter::repeat_n(7u8, nonzero));
            v.resize(5000, 0);
            v
        };
        assert!(is_likely_corrupted_jpeg(&mostly_zero(97)));
        assert!(!is_likely_corrupted_jpeg(&mostly_zero(90)));
        // 扫描数据太短，或者 EOI 不在它后面：也看整个文件
        let short = with_scan(4000, &[0; 100]);
        assert!(!is_likely_corrupted_jpeg(&short));
        let mut no_end = with_scan(100, &zeros);
        no_end.truncate(no_end.len() - 2);
        assert!(is_likely_corrupted_jpeg(&no_end), "the file is mostly zero");
    }

    /// 缓存中图片文件的扩展名和 MIME 类型只认四种格式，扩展名不分大小写；缓存文件夹按本地时间的月份命名。
    #[test]
    fn cached_image_names_types_and_month_folders() {
        for (path, image) in [
            ("a/b/x.WEBP", true),
            ("x.jpeg?size=1", true),
            ("x.gif", true),
            ("x.bmp", false),
            ("noext", false),
            (".hidden", false),
        ] {
            assert_eq!(is_image_file(path), image, "{path}");
        }
        assert_eq!(mime_from_extension(".PNG"), Some("image/png"));
        assert_eq!(mime_from_extension(".webp"), Some("image/webp"));
        assert_eq!(mime_from_extension(".jpeg"), Some("image/jpeg"));
        assert_eq!(mime_from_extension(".bmp"), None);

        let modified: std::time::SystemTime = Local
            .with_ymd_and_hms(2023, 7, 15, 12, 0, 0)
            .unwrap()
            .into();
        assert_eq!(month_folder(Some(modified)), "2023-07");
        let now = Local::now();
        assert_eq!(
            month_folder(None),
            format!("{}-{:02}", now.year(), now.month())
        );
        assert_eq!(year_month_from_create_time(Some(i64::MAX)), "");
    }

    /// 图片文件夹（`Img`、`Image`、`MsgImg`，不分大小写）中的 `.dat`，两种路径分隔符都认；其他文件夹中的不算。
    #[test]
    fn dat_files_in_image_folders_are_told_by_their_folder() {
        for path in [
            r"C:\WeChat\msg\attach\0a\2024-01\Img\x.dat",
            "/home/me/xwechat/msg/attach/0a/2024-01/image/x.dat",
            "/data/MsgImg/x.dat",
        ] {
            assert!(is_img_scoped_dat_path(path), "{path}");
        }
        for path in [
            "/data/video/x.dat",
            "/data/imgs/x.dat",
            "img.dat",
            "/data/myimg/x.dat",
        ] {
            assert!(!is_img_scoped_dat_path(path), "{path}");
        }
    }

    /// `.dat` 文件名中基名之后的部分只留下安全的字符，作为缓存文件名的后缀。
    #[test]
    fn a_dat_variant_suffix_keeps_safe_characters_only() {
        let md5 = "0123456789abcdef0123456789abcdef";
        assert_eq!(
            cache_variant_suffix_from_dat(&format!("{md5}_hd.dat")),
            "_hd"
        );
        assert_eq!(cache_variant_suffix_from_dat(&format!("{md5}.dat")), "");
        assert_eq!(safe_suffix("big$1"), "_big1");
        assert_eq!(safe_suffix(".t"), ".t");
        assert_eq!(safe_suffix("$%"), "");
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(256))]

        /// 对任意字节，不论大多为 0 还是几乎没有 0，也不论长度在每步 255 个的前后哪里，
        /// 按步计数的 0 都与逐个计数的相同。
        #[test]
        fn any_bytes_have_the_zeros_counted_one_by_one(
            data in proptest::collection::vec(
                proptest::prop_oneof![
                    3 => proptest::strategy::Just(0u8),
                    1 => proptest::num::u8::ANY,
                ],
                0..2000,
            ),
            dense in proptest::bool::ANY,
        ) {
            let data: Vec<u8> = if dense { data } else { data.iter().map(|b| b.wrapping_add(1)).collect() };
            proptest::prop_assert_eq!(count_zeros(&data), data.iter().filter(|&&b| b == 0).count());
        }
    }

    #[test]
    fn wxgf_with_an_embedded_jpeg_is_unwrapped_as_it_is() {
        let mut blob = b"wxgf".to_vec();
        blob.extend([1u8; 20]);
        // SOI、数据为两个字节的 APP0 段、EOI
        blob.extend([0xff, 0xd8, 0xff, 0xe0, 0, 4, 9, 9, 0xff, 0xd9]);
        blob.extend([7u8; 32]);
        let (out, failure) = unwrap_wxgf(blob);
        assert_eq!(failure, None);
        assert_eq!(&out[..3], &[0xff, 0xd8, 0xff]);
        let (plain, failure) = unwrap_wxgf(vec![1, 2, 3]);
        assert_eq!(plain, vec![1, 2, 3]);
        assert_eq!(failure, None);
    }

    #[test]
    fn a_jpeg_signature_in_the_hevc_data_is_not_an_embedded_picture() {
        let mut blob = b"wxgf".to_vec();
        blob.extend([0x24u8, 0x01, 0x00, 0x46, 0x00, 0x2e]);
        // 码流之前碰巧出现的 `FF D8 FF`，其后并没有图片
        blob.extend([0xff, 0xd8, 0xff, 0x11, 0x22, 0x33]);
        blob.extend(include_bytes!("../testdata/wxgf/full_range.hevc"));
        let (jpg, failure) = unwrap_wxgf(blob);
        assert_eq!(failure, None);
        assert_eq!(
            ending::of(&jpg),
            ending::Ending::At(jpg.len()),
            "the decoder's JPEG"
        );
        assert_eq!(
            &jpg[3..4],
            &[0xe0],
            "starts with the JFIF segment the encoder writes"
        );
    }

    #[test]
    fn a_wxgf_blob_the_built_in_decoder_cannot_read_says_why() {
        let mut blob = b"wxgf".to_vec();
        blob.extend([0x11u8; 1300]);
        let (out, failure) = unwrap_wxgf(blob);
        assert_eq!(failure, Some(crate::hevc::Unsupported::NoPicture));
        assert_eq!(
            out,
            vec![0x11u8; 1300],
            "the stream after the magic is left as it is"
        );
        let mut blob = b"wxgf".to_vec();
        blob.extend([0x24u8, 0x01, 0x00, 0x46, 0x00, 0x2e]);
        blob.extend(include_bytes!("../testdata/wxgf/full_range.hevc"));
        let (jpg, failure) = unwrap_wxgf(blob);
        assert_eq!((failure, &jpg[..3]), (None, &[0xff, 0xd8, 0xff][..]));
    }

    /// 模糊测试得到的 V3 `.dat`（第一个字节是 XOR 密钥），其中 WXGF 图片的 PPS 把 SAO 偏移的缩放位数写得远超
    /// HEVC 的上限：报告为损坏，移位和取负不溢出（测试构建开启了溢出检查，溢出在这里会 panic，#1545）。
    #[test]
    fn an_sao_offset_scale_out_of_range_is_damage() {
        const INPUT: [u8; 105] = [
            0x5a, 0x2d, 0x22, 0x3d, 0x3c, 0x1d, 0x5a, 0x47, 0x49, 0x46, 0x59, 0x5a, 0x5a, 0x59,
            0x5a, 0xc2, 0x53, 0x5a, 0x5a, 0x5a, 0x5b, 0x18, 0x5b, 0x5b, 0x5b, 0x3a, 0x5a, 0x5a,
            0x59, 0x5a, 0xca, 0x5a, 0x5a, 0x59, 0x5a, 0x5a, 0x59, 0x5a, 0x44, 0xfa, 0x7e, 0xd9,
            0x47, 0x0c, 0x03, 0x03, 0xf4, 0x16, 0xf5, 0x5b, 0x36, 0x52, 0x5a, 0x5a, 0x52, 0x5a,
            0x5a, 0x59, 0x5a, 0x52, 0x1a, 0x5a, 0x5a, 0x5a, 0x5b, 0x1e, 0x5b, 0x9b, 0x29, 0x67,
            0x65, 0x2f, 0x6a, 0x70, 0xcc, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82, 0x8b,
            0xd3, 0x5a, 0x5a, 0x5b, 0x72, 0x5b, 0xf5, 0x49, 0x18, 0xec, 0x92, 0x23, 0xb6, 0x46,
            0x2a, 0x9b, 0xb8, 0x00, 0x00, 0x3a, 0xd8,
        ];
        let (&xor_key, dat) = INPUT.split_first().unwrap();
        let wxgf = crate::decrypt::decrypt_dat(dat, xor_key, None).unwrap();
        assert!(wxgf.is_wxgf, "decrypts to a WXGF picture");
        let (_, failure) = unwrap_wxgf(wxgf.data);
        assert_eq!(failure, Some(crate::hevc::Unsupported::Damaged));
    }

    #[test]
    fn hevc_candidates_group_by_vps() {
        // wxgf 文件头，然后是以 VPS 分隔的两组；第二组更大。
        let mut blob = b"wxgf".to_vec();
        blob.extend([0xAAu8; 8]); // 第一个起始码之前的容器字节
        let nal = |t: u8, len: usize| -> Vec<u8> {
            let mut v = vec![0, 0, 0, 1, t << 1, 1];
            v.extend(vec![0x11; len]);
            v
        };
        blob.extend(nal(32, 4));
        blob.extend(nal(19, 40));
        blob.extend(nal(32, 4));
        blob.extend(nal(19, 200));
        let c = wxgf_hevc_candidates(&blob);
        assert_eq!(c[0].0, "group_1", "largest group first");
        assert!(c.iter().any(|(n, _)| n == "scan_all_nalus"));
        assert!(c.iter().any(|(n, _)| n == "raw_skip4"));
        assert!(c.iter().all(|(_, d)| d.len() >= 100));
    }
}
