//! 微信保存在磁盘上的视频。
//!
//! 查找视频（`<账号>/msg/video/<yyyy-mm>/<md5>.mp4`）及其封面和缩略图，并从消息的 XML 中取出视频的 md5。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use base64::Engine;

use crate::chat_msg::normalize_video_file_token;
use crate::message::xml::rx;

/// 视频的封面和缩略图以什么形式给出。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PosterFormat {
    /// 含图片内容的 `data:` URL。
    DataUrl,
    /// 指向图片的 `file://` URL。
    FileUrl,
}

/// 所有月份文件夹的列表中一个视频的文件：视频、封面和缩略图。
#[derive(Debug, Clone, Default)]
struct IndexEntry {
    video: Option<PathBuf>,
    cover: Option<PathBuf>,
    thumb: Option<PathBuf>,
}

/// 消息的视频及其封面所在的位置（`video info`），没有内容的字段省略。
#[derive(Debug, Clone, Default, serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct VideoInfo {
    /// 视频文件的路径。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video_url: Option<String>,
    /// 封面：`data:` URL；带 `--no-data-url` 时为 `file://` URL。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cover_url: Option<String>,
    /// 小缩略图，形式与 `coverUrl` 相同。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumb_url: Option<String>,
    /// 视频是否在这台电脑上。
    pub exists: bool,
}

/// `base` 下的年月目录，最新的在前（相当于对 ASCII 名称做 `b.localeCompare(a)`）。
fn year_month_dirs(base: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(base)
        .map(|rd| {
            rd.filter_map(Result::ok)
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect()
        })
        .unwrap_or_default();
    dirs.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
    dirs
}

/// 列出所有月份文件夹，按 md5 建立视频、封面和缩略图的索引：新的月份在前，同一个名称取先找到的；
/// `<md5>_raw.mp4` 也记在 `<md5>` 下，`_raw` 的条目没有封面或缩略图时用 `<md5>` 的。
fn build_index(base: &Path) -> HashMap<String, IndexEntry> {
    let mut index: HashMap<String, IndexEntry> = HashMap::new();
    for dir in year_month_dirs(base) {
        let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
            .map(|rd| rd.filter_map(Result::ok).map(|e| e.path()).collect())
            .unwrap_or_default();
        files.sort();
        for full in files {
            let Some(name) = full.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let lower = name.to_lowercase();
            if let Some(md5) = lower.strip_suffix(".mp4") {
                let e = index.entry(md5.to_string()).or_default();
                if e.video.is_none() {
                    e.video = Some(full.clone());
                }
                if let Some(base_md5) = md5.strip_suffix("_raw") {
                    let be = index.entry(base_md5.to_string()).or_default();
                    if be.video.is_none() {
                        be.video = Some(full.clone());
                    }
                }
                continue;
            }
            let Some(jpg) = lower.strip_suffix(".jpg") else {
                continue;
            };
            if let Some(base_md5) = jpg.strip_suffix("_thumb") {
                let e = index.entry(base_md5.to_string()).or_default();
                if e.thumb.is_none() {
                    e.thumb = Some(full.clone());
                }
            } else {
                let e = index.entry(jpg.to_string()).or_default();
                if e.cover.is_none() {
                    e.cover = Some(full.clone());
                }
            }
        }
    }
    let raw_keys: Vec<String> = index
        .keys()
        .filter(|k| k.ends_with("_raw"))
        .cloned()
        .collect();
    for key in raw_keys {
        let base_key = key.trim_end_matches("_raw").to_string();
        let Some(base_entry) = index.get(&base_key).cloned() else {
            continue;
        };
        let Some(e) = index.get_mut(&key) else {
            continue;
        };
        if e.cover.is_none() {
            e.cover = base_entry.cover;
        }
        if e.thumb.is_none() {
            e.thumb = base_entry.thumb;
        }
    }
    index
}

/// `path` 的 `file://` URL，与 Node.js 的 `pathToFileURL(path).toString()` 相同：相对路径先接在当前目录后面，
/// URL 中不允许直接出现的字节按百分号编码。
pub fn path_to_file_url(path: &Path) -> String {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(path)
    };
    let text = abs.to_string_lossy().replace('\\', "/");
    let mut out = String::from("file://");
    if !text.starts_with('/') {
        out.push('/');
    }
    for b in text.bytes() {
        match b {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'.'
            | b'_'
            | b'~'
            | b'!'
            | b'$'
            | b'&'
            | b'\''
            | b'('
            | b')'
            | b'*'
            | b'+'
            | b','
            | b';'
            | b'='
            | b':'
            | b'@'
            | b'/' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// `path` 处的图片按 `format` 给出的 URL；没有路径或文件不存在时为 `None`。
fn poster_url(path: Option<&Path>, mime: &str, format: PosterFormat) -> Option<String> {
    let path = path.filter(|p| p.exists())?;
    match format {
        PosterFormat::FileUrl => Some(path_to_file_url(path)),
        PosterFormat::DataUrl => {
            let bytes = std::fs::read(path).ok()?;
            Some(format!(
                "data:{mime};base64,{}",
                base64::engine::general_purpose::STANDARD.encode(bytes)
            ))
        }
    }
}

/// 已经找到的视频的 [`VideoInfo`]；`include_poster` 为 `false` 时不给封面和缩略图。
fn info_for(
    video: &Path,
    cover: Option<&Path>,
    thumb: Option<&Path>,
    include_poster: bool,
    format: PosterFormat,
) -> VideoInfo {
    let mut info = VideoInfo {
        video_url: Some(video.to_string_lossy().to_string()),
        exists: true,
        ..Default::default()
    };
    if include_poster {
        info.cover_url = poster_url(cover, "image/jpeg", format);
        info.thumb_url = poster_url(thumb, "image/jpeg", format);
    }
    info
}

/// 在所有月份文件夹的列表中找到的视频的信息（先按 md5，再按对应的 `_raw`）；找不到时 `exists` 为 `false`。
pub fn video_info(
    video_base_dir: &Path,
    md5: &str,
    include_poster: bool,
    format: PosterFormat,
) -> VideoInfo {
    VideoFolder::new(video_base_dir.to_path_buf())
        .find(md5, "")
        .map_or_else(VideoInfo::default, |f| info_of(&f, include_poster, format))
}

/// 微信为一个视频保存的文件：视频本身，以及封面和小缩略图的位置（它们可能不存在）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoFiles {
    /// 视频，`<md5>.mp4`。
    pub video: PathBuf,
    /// 封面，`<md5>.jpg`。
    pub cover: Option<PathBuf>,
    /// 小缩略图，`<md5>_thumb.jpg`。
    pub thumb: Option<PathBuf>,
}

/// 视频可能用的两个名称：md5 本身和对应的 `_raw`；md5 为空时为 `None`。
fn names_of(md5: &str) -> Option<Vec<String>> {
    let normalized = md5.trim().to_lowercase();
    if normalized.is_empty() {
        return None;
    }
    let real = normalize_video_file_token(&normalized).unwrap_or(normalized);
    let twin = match real.strip_suffix("_raw") {
        Some(base) => base.to_string(),
        None => format!("{real}_raw"),
    };
    Some(vec![real, twin])
}

/// 视频文件 `video` 的各个文件：封面和缩略图在它旁边，按它的名称（去掉 `_raw`）命名。
pub fn files_beside(video: PathBuf) -> VideoFiles {
    let stem = video
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let base = stem.strip_suffix("_raw").unwrap_or(&stem).to_string();
    let dir = video.parent().map(Path::to_path_buf).unwrap_or_default();
    VideoFiles {
        cover: Some(dir.join(format!("{base}.jpg"))),
        thumb: Some(dir.join(format!("{base}_thumb.jpg"))),
        video,
    }
}

/// 对已经找到的文件给出 [`video_info`] 的结果。
pub fn info_of(files: &VideoFiles, include_poster: bool, format: PosterFormat) -> VideoInfo {
    info_for(
        &files.video,
        files.cover.as_deref(),
        files.thumb.as_deref(),
        include_poster,
        format,
    )
}

/// 在一个月份文件夹 `dir` 中按 `names`（md5 和对应的 `_raw`）找到的视频文件。
fn in_folder(dir: &Path, names: &[String]) -> Option<VideoFiles> {
    names.iter().find_map(|name| {
        let video = dir.join(format!("{name}.mp4"));
        video.exists().then(|| {
            let base = name.trim_end_matches("_raw");
            VideoFiles {
                video,
                cover: Some(dir.join(format!("{base}.jpg"))),
                thumb: Some(dir.join(format!("{base}_thumb.jpg"))),
            }
        })
    })
}

/// 微信的视频文件夹（`msg/video`），用来查找消息的视频。在消息发送月份的文件夹中的视频不用列出任何文件夹就能找到；
/// 其余的在所有月份文件夹的列表中查找，列表在第一次需要时生成，之后一直保留，所以一次导出最多列出一次。
#[derive(Debug)]
pub struct VideoFolder {
    base: PathBuf,
    index: OnceLock<HashMap<String, IndexEntry>>,
}

impl VideoFolder {
    /// 文件夹 `base`，还没有列出。
    pub fn new(base: PathBuf) -> Self {
        Self {
            base,
            index: OnceLock::new(),
        }
    }

    /// 在 `month`（`yyyy-mm`，即微信存放它的月份；不知道时为空）发送的视频 `md5` 的文件：
    /// 先在这个月份的文件夹中找，找不到时在所有月份文件夹的列表中找（先 `md5` 后对应的 `_raw`，新的月份优先）。
    pub fn find(&self, md5: &str, month: &str) -> Option<VideoFiles> {
        let names = names_of(md5)?;
        if !month.is_empty() {
            if let Some(found) = in_folder(&self.base.join(month), &names) {
                return Some(found);
            }
        }
        let index = self.index.get_or_init(|| build_index(&self.base));
        names.iter().find_map(|key| {
            let entry = index.get(key)?;
            let video = entry.video.as_ref().filter(|p| p.exists())?;
            Some(VideoFiles {
                video: video.clone(),
                cover: entry.cover.clone(),
                thumb: entry.thumb.clone(),
            })
        })
    }
}

/// 在 `month` 发送的消息的视频文件（见 [`VideoFolder::find`]）。
pub fn video_files(video_base_dir: &Path, md5: &str, month: &str) -> Option<VideoFiles> {
    VideoFolder::new(video_base_dir.to_path_buf()).find(md5, month)
}

/// 从消息内容中取出视频的 md5，转成小写。按下面的顺序尝试五种写法，顺序与桌面版相同：
/// `<videomsg>` 的 `md5`、`rawmd5` 属性，前面不是字母的任意 `md5` 属性，`<md5>` 元素，任意的 `rawmd5` 属性。
pub fn parse_video_md5(content: &str) -> Option<String> {
    if content.is_empty() {
        return None;
    }
    let lower = |c: &regex::Captures<'_>| c[1].to_lowercase();
    if let Some(c) = rx(r#"(?i)<videomsg[^>]*\smd5\s*=\s*['"]([a-fA-F0-9]+)['"]"#).captures(content)
    {
        return Some(lower(&c));
    }
    if let Some(c) =
        rx(r#"(?i)<videomsg[^>]*\srawmd5\s*=\s*['"]([a-fA-F0-9]+)['"]"#).captures(content)
    {
        return Some(lower(&c));
    }
    // 不用后顾断言实现 `(?<![a-z])md5\s*=`：要求前面是非字母字符或开头
    if let Some(c) = rx(r#"(?i)(?:^|[^a-z])md5\s*=\s*['"]([a-fA-F0-9]+)['"]"#).captures(content) {
        return Some(lower(&c));
    }
    if let Some(c) = rx(r"(?i)<md5>([a-fA-F0-9]+)</md5>").captures(content) {
        return Some(lower(&c));
    }
    if let Some(c) = rx(r#"(?i)\srawmd5\s*=\s*['"]([a-fA-F0-9]+)['"]"#).captures(content) {
        return Some(lower(&c));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> weflow_native::fixture::TestDir {
        weflow_native::fixture::TestDir::new(&format!("weflow-video-{tag}"))
    }

    #[test]
    fn md5_strategies_follow_the_desktop_priority() {
        assert_eq!(
            parse_video_md5(r#"<msg><videomsg length="1" md5="ABCD12" rawmd5="ffff"/></msg>"#)
                .as_deref(),
            Some("abcd12")
        );
        assert_eq!(
            parse_video_md5(r#"<videomsg length="1" rawmd5="EEee"/>"#).as_deref(),
            Some("eeee")
        );
        assert_eq!(parse_video_md5(r"<x md5='aa11'/>").as_deref(), Some("aa11"));
        assert_eq!(parse_video_md5("<md5>ab12</md5>").as_deref(), Some("ab12"));
        assert_eq!(
            parse_video_md5(r#"<x newmd5="zz" rawmd5="beef"/>"#).as_deref(),
            Some("beef")
        );
        assert_eq!(
            parse_video_md5(r#"<x cdnthumbmd5="abcd"/>"#),
            None,
            "a longer attribute name never matches the bare md5 rule"
        );
        assert_eq!(parse_video_md5(""), None);
    }

    #[test]
    fn index_prefers_newest_month_and_links_raw_twins() {
        let base = tmp("idx");
        std::fs::create_dir_all(base.join("2024-01")).unwrap();
        std::fs::create_dir_all(base.join("2024-02")).unwrap();
        let md5 = "0123456789abcdef0123456789abcdef";
        std::fs::write(base.join("2024-01").join(format!("{md5}.mp4")), b"old").unwrap();
        std::fs::write(base.join("2024-02").join(format!("{md5}.mp4")), b"new").unwrap();
        std::fs::write(
            base.join("2024-02").join(format!("{md5}.jpg")),
            b"\xff\xd8cover",
        )
        .unwrap();
        std::fs::write(
            base.join("2024-02").join(format!("{md5}_thumb.jpg")),
            b"\xff\xd8thumb",
        )
        .unwrap();

        let info = video_info(&base, md5, true, PosterFormat::DataUrl);
        assert!(info.exists);
        assert!(info.video_url.as_deref().unwrap().contains("2024-02"));
        assert!(info
            .cover_url
            .as_deref()
            .unwrap()
            .starts_with("data:image/jpeg;base64,"));
        assert!(info.thumb_url.is_some());

        let info = video_info(&base, &md5.to_uppercase(), false, PosterFormat::DataUrl);
        assert!(info.exists && info.cover_url.is_none() && info.thumb_url.is_none());
        let json = serde_json::to_value(&info).unwrap();
        assert!(json.get("coverUrl").is_none());
        assert_eq!(json["exists"], true);

        // 按 `_raw` 查找时找到不带 `_raw` 的文件，反过来也一样
        let raw = format!("{md5}_raw");
        assert!(video_info(&base, &raw, true, PosterFormat::FileUrl).exists);
        let fu = video_info(&base, md5, true, PosterFormat::FileUrl);
        assert!(fu.cover_url.unwrap().starts_with("file:///"));

        assert!(
            !video_info(
                &base,
                "ffffffffffffffffffffffffffffffff",
                true,
                PosterFormat::DataUrl
            )
            .exists
        );
        assert!(!video_info(&base.join("missing"), md5, true, PosterFormat::DataUrl).exists);
    }

    #[test]
    fn a_video_folder_is_listed_once_and_only_for_videos_outside_their_month() {
        let base = tmp("folder");
        let [in_month, elsewhere, later] = [
            "0123456789abcdef0123456789abcdef",
            "fedcba9876543210fedcba9876543210",
            "00112233445566778899aabbccddeeff",
        ];
        for (month, md5) in [("2024-01", in_month), ("2023-06", elsewhere)] {
            std::fs::create_dir_all(base.join(month)).unwrap();
            std::fs::write(base.join(month).join(format!("{md5}.mp4")), b"video").unwrap();
        }
        let folder = VideoFolder::new(base.to_path_buf());

        // 在它的月份文件夹中：不列出文件夹就能找到
        let found = folder.find(in_month, "2024-01").unwrap();
        assert!(found.video.ends_with(format!("2024-01/{in_month}.mp4")));
        assert!(
            folder.index.get().is_none(),
            "listed for a video in its month"
        );

        // 在别的月份中（或不知道月份）：在列表中找到
        let found = folder.find(elsewhere, "2024-01").unwrap();
        assert!(found.video.ends_with(format!("2023-06/{elsewhere}.mp4")));
        assert!(folder.find(&format!("{elsewhere}_raw"), "").is_some());
        assert!(folder
            .find("ffffffffffffffffffffffffffffffff", "2024-01")
            .is_none());

        // 列表一直保留：之后才出现的视频只能在它的月份文件夹中找到
        std::fs::write(base.join("2023-06").join(format!("{later}.mp4")), b"video").unwrap();
        assert!(folder.find(later, "").is_none());
        assert!(folder.find(later, "2023-06").is_some());
        assert!(VideoFolder::new(base.to_path_buf())
            .find(later, "")
            .is_some());
    }

    #[test]
    fn file_urls_percent_encode_like_node() {
        // 在 Windows 上，以根开头的路径会加上当前驱动器（`file:///D:/a%20b/...`）。
        let url = path_to_file_url(Path::new("/a b/c#d/é.mp4"));
        assert!(url.starts_with("file:///"), "{url}");
        assert!(url.ends_with("/a%20b/c%23d/%C3%A9.mp4"), "{url}");
    }

    /// 相对路径与 Node.js 一样先接在当前目录后面。
    #[test]
    fn a_relative_path_is_taken_from_the_current_folder() {
        let url = path_to_file_url(Path::new("clips/a b.mp4"));
        let here = path_to_file_url(&std::env::current_dir().unwrap());
        assert_eq!(url, format!("{here}/clips/a%20b.mp4"));
    }

    /// 视频旁边的封面和小缩略图按去掉 `_raw` 的名称命名，所以原画的视频与压缩的视频共用它们。
    #[test]
    fn a_videos_cover_and_thumbnail_sit_beside_it_without_raw() {
        let dir = Path::new("msg/video/2024-01");
        let raw = files_beside(dir.join("abc_raw.mp4"));
        assert_eq!(raw.video, dir.join("abc_raw.mp4"));
        assert_eq!(raw.cover.as_deref(), Some(dir.join("abc.jpg").as_path()));
        assert_eq!(
            raw.thumb.as_deref(),
            Some(dir.join("abc_thumb.jpg").as_path())
        );
        assert_eq!(files_beside(dir.join("abc.mp4")).cover, raw.cover);
    }
}
