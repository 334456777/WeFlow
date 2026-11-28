//! 账号的备份：`backup create`（[`create_backup`]）、`backup inspect`（[`inspect_backup`]）和
//! `backup restore`（[`restore_backup`]），以及备份中的清单。

use std::fs;
use std::io::Read;
use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zip::ZipArchive;

mod create;
mod restore;

pub use create::create_backup;
pub use restore::restore_backup;

const MANIFEST_NAME: &str = "weflow_backup_manifest.json";

/// WeFlow 的表情缓存在备份中所在的文件夹。
const EMOJI_FOLDER: &str = "emojis";

/// 备份中除数据库（`db_storage/`，总会备份，语音也保存在其中）以外的内容。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BackupOptions {
    /// 微信保存的图片：`msg/attach/`。
    pub images: bool,
    /// 微信保存的视频：`msg/video/`。
    pub videos: bool,
    /// 收发的文件：`msg/file/`。
    pub files: bool,
    /// WeFlow 下载的表情的缓存，在备份中为 `emojis/`。
    pub emojis: bool,
}

/// 备份中的一个文件。
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct BackupEntry {
    /// 在备份中的路径：`db_storage/…`、`msg/attach/…`、`msg/video/…`、`msg/file/…` 或 `emojis/…`；
    /// 旧版 WeFlow 写的备份还可能有 `FileStorage/…`。
    pub path: String,
    /// 内容的 SHA-256，小写十六进制。
    pub sha256: String,
    /// 大小（字节）。
    pub size: u64,
}

/// 备份的内容（`backup inspect`）：压缩包中保存的清单。
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct BackupManifest {
    /// 清单自身的格式版本。
    pub version: String,
    /// 创建时间，Unix 秒。
    pub created_at: u64,
    /// 被备份的账号，即账号目录的名字（带后缀）。
    pub wxid: String,
    /// 写入备份的 WeFlow 的版本。
    pub weflow_version: String,
    /// 备份中的文件。
    pub entries: Vec<BackupEntry>,
    /// 媒体和表情中读不了、因而没有写入备份的文件。没有时省略，旧版 WeFlow 写的备份也没有这一项。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<SkippedFile>,
    /// 复制期间微信一直在写入的数据库（在备份中的路径）：备份中它们的主文件和 WAL 可能属于两个时刻。没有时省略。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unsettled: Vec<String>,
}

/// 因为读不了而没有写入备份的文件。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SkippedFile {
    /// 它本来在备份中的路径。
    pub path: String,
    /// 系统给出的原因。
    pub reason: String,
}

/// 读取 `archive_path` 处备份的清单。
///
/// # Errors
/// 文件无法打开、不是 zip，或者其中没有能解析的清单时。
pub fn inspect_backup(archive_path: &Path) -> Result<BackupManifest> {
    let file =
        fs::File::open(archive_path).with_context(|| format!("open {}", archive_path.display()))?;
    let mut zip = ZipArchive::new(file)
        .with_context(|| format!("{} is not a zip archive", archive_path.display()))?;
    let mut entry = zip
        .by_name(MANIFEST_NAME)
        .context("manifest not found in archive")?;
    let mut buf = Vec::new();
    entry.read_to_end(&mut buf).context("read manifest")?;
    serde_json::from_slice(&buf).context("parse manifest")
}

fn sha256_hex(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    hex_digest(&h.finalize())
}

fn hex_digest(digest: &[u8]) -> String {
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}
