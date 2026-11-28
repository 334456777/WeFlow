//! 各个服务共用的小工具：按 JavaScript 的方式解析数字、在各平台都安全的文件名，以及消息导出复制哪些媒体。

use crate::message::xml::rx;

/// 与 JavaScript 的 `parseInt(value, 10)` 一样读取开头的整数，结果为 NaN 时为 `None`。
pub fn js_parse_int(s: &str) -> Option<i64> {
    rx(r"^\s*[+-]?\d+")
        .find(s)
        .and_then(|m| m.as_str().trim().parse().ok())
}

/// 消息导出在消息旁边复制哪些媒体。
#[derive(Clone, Copy, Debug, Default)]
pub struct ApiMediaOptions {
    /// 是否复制媒体。
    pub enabled: bool,
    /// 图片。
    pub images: bool,
    /// 语音消息，解码后复制。
    pub voices: bool,
    /// 视频。
    pub videos: bool,
    /// 表情。
    pub emojis: bool,
    /// 收发的文件（文档、压缩包等，即类型为 6 的 app 消息）。
    pub files: bool,
    /// HTML 页面用的会话中发言者的头像；为 `None` 时不导出头像。
    pub avatars: Option<AvatarSource>,
}

/// 导出的头像从哪里来。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AvatarSource {
    /// 只用微信保存在这台电脑上的头像（`head_image.db`）。
    Local,
    /// 用这台电脑上的头像，其余的按联系人中的地址下载。
    Download,
}

/// 把 `value` 中文件名不能含的字符换成 `_`，去掉首尾空白和末尾的点；什么都不剩时为 `fallback`。
pub fn sanitize_file_name(value: &str, fallback: &str) -> String {
    let replaced: String = value
        .trim()
        .chars()
        .map(|c| {
            if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
                || (c as u32) < 0x20
            {
                '_'
            } else {
                c
            }
        })
        .collect();
    let safe = replaced.trim_end_matches('.').to_string();
    if safe.is_empty() {
        fallback.to_string()
    } else {
        safe
    }
}

/// 消息导出复制的一个媒体文件。
#[derive(Clone, Debug)]
pub struct ApiExportedMedia {
    /// 种类：`image`、`voice`、`video`、`emoji` 或 `file`。
    pub kind: &'static str,
    /// 文件名。
    pub file_name: String,
    /// 文件的完整路径。
    pub full_path: String,
    /// 相对导出文件夹的路径：`<conversation>/<kind>s/<name>`。
    pub relative_path: String,
    /// 只用于图片：导出的文件是缩略图（原图不在磁盘上）。
    pub thumbnail: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_names() {
        assert_eq!(js_parse_int(" 42abc"), Some(42));
        assert_eq!(js_parse_int("-7"), Some(-7));
        assert_eq!(js_parse_int("abc"), None);
        assert_eq!(sanitize_file_name(" a/b:c. ", "x"), "a_b_c");
        assert_eq!(sanitize_file_name("...", "x"), "x");
    }
}
