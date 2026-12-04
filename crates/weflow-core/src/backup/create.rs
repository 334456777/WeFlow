//! `backup create`：把账号的数据库（各连同它的 WAL）和要求的媒体写进 ZIP 压缩包。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};
use walkdir::WalkDir;
use weflow_native::cipher_vfs::lock_bytes::DatabaseBytes;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::fs_atomic::{identity, is_one_of, Temporary};
use crate::zip_time::{file_zip_time, local_zip_time};

use super::{
    hex_digest, sha256_hex, BackupEntry, BackupManifest, BackupOptions, SkippedFile, EMOJI_FOLDER,
    MANIFEST_NAME,
};

/// 复制数据库期间微信写入它或让它的 WAL 从头开始时，这个数据库最多复制的次数。
/// 最后一次仍有变化时也保留这次的结果，并在备份的 `unsettled` 中列出这个数据库。
const COPY_ATTEMPTS: usize = 3;

/// WAL 文件头的长度（SQLite 的 `wal.c`）：魔数、格式版本、页大小、checkpoint 序号、两个 salt 和文件头的校验和。
/// 让 WAL 从头开始的 checkpoint 会换用新的序号和 salt。
const WAL_HEADER: usize = 32;

/// 账号的数据库所在的文件夹，在备份中的名字相同。
const DATABASE_FOLDER: &str = "db_storage";

/// 要放进备份的一个文件。
struct Collected {
    path: PathBuf,
    /// 在备份中的路径。
    name: String,
    method: CompressionMethod,
    /// 数据库的 WAL（旁边的 `<name>-wal`）及其在备份中的路径，与数据库一起复制。
    wal: Option<(PathBuf, String)>,
}

/// 到目前为止写进备份的条目，以及跳过的文件和一直没有复制稳定的数据库。
#[derive(Default)]
struct Written {
    entries: Vec<BackupEntry>,
    skipped: Vec<SkippedFile>,
    unsettled: Vec<String>,
}

impl Written {
    fn skip(&mut self, name: &str, err: &io::Error) {
        self.skipped.push(SkippedFile {
            path: name.to_string(),
            reason: err.to_string(),
        });
    }
}

/// 把 `account_dir` 中账号的备份写到 `out_path`：数据库，以及 `options` 加入的内容。`emoji_dir` 是 WeFlow 的表情缓存。
///
/// 数据库和媒体分块读写，大视频占用的内存不比小文件多。媒体本身已经压缩过，原样存放。
/// 压缩包先以另一个名字写在 `out_path` 旁边，完成后才替换 `out_path`：备份失败时，`out_path` 处原有的备份保持不变。
/// `out_path` 和临时文件位于被备份的文件夹中时，不会被收进备份。
///
/// 数据库与它的 WAL 作为一组复制：复制期间微信写入数据库（checkpoint）或让 WAL 从头开始时，两者重新复制，
/// 最多三次（`COPY_ATTEMPTS`；一直没有稳定下来的列在 `unsettled` 中）。WAL 整个读入内存。WAL 索引（`-shm`）不备份，
/// SQLite 会按 WAL 重建它。数据库中 SQLite 的锁被独占、读不出来时的做法见 [`DatabaseBytes`]。
///
/// 读取时已经不在的文件（微信在此期间会删掉一些）不写入备份。
/// 读不了的文件是媒体或表情时列在 `skipped` 中，是数据库时备份失败。
///
/// # Errors
/// 无法创建临时文件、写入压缩包失败、无法用它替换 `out_path`，或者有读不了的数据库文件（含 WAL）时。
pub fn create_backup(
    account_dir: &Path,
    options: &BackupOptions,
    emoji_dir: Option<&Path>,
    weflow_version: &str,
    out_path: &Path,
    progress_cb: &dyn Fn(usize, usize),
) -> Result<BackupManifest> {
    create_backup_watched(
        account_dir,
        options,
        emoji_dir,
        weflow_version,
        out_path,
        progress_cb,
        &|_| {},
    )
}

/// 同 [`create_backup`]，另在每个数据库刚复制完、读取它的 WAL 之前，用这个数据库调用 `copied`：
/// 测试在这里像微信那样写入它。
fn create_backup_watched(
    account_dir: &Path,
    options: &BackupOptions,
    emoji_dir: Option<&Path>,
    weflow_version: &str,
    out_path: &Path,
    progress_cb: &dyn Fn(usize, usize),
    copied: &dyn Fn(&Path),
) -> Result<BackupManifest> {
    let partial = Temporary::beside(out_path);
    // 报错中写要求的文件，而不是它旁边的临时文件
    let file = fs::File::create(partial.file())
        .with_context(|| format!("create {}", out_path.display()))?;
    let excluded: Vec<PathBuf> = [out_path, partial.file()]
        .into_iter()
        .filter_map(identity)
        .collect();
    let manifest = write_backup(
        ZipWriter::new(file),
        account_dir,
        options,
        emoji_dir,
        weflow_version,
        &excluded,
        progress_cb,
        copied,
    )?;
    partial
        .replace()
        .with_context(|| format!("move the backup to {}", out_path.display()))?;
    Ok(manifest)
}

#[expect(
    clippy::too_many_arguments,
    reason = "create_backup 的参数，原样传下去"
)]
fn write_backup(
    mut zip: ZipWriter<fs::File>,
    account_dir: &Path,
    options: &BackupOptions,
    emoji_dir: Option<&Path>,
    weflow_version: &str,
    excluded: &[PathBuf],
    progress_cb: &dyn Fn(usize, usize),
    copied: &dyn Fn(&Path),
) -> Result<BackupManifest> {
    let wxid = account_dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_string();

    let mut databases = Vec::new();
    collect_dir(
        &account_dir.join(DATABASE_FOLDER),
        DATABASE_FOLDER,
        CompressionMethod::Deflated,
        excluded,
        &mut databases,
    );
    let databases = with_their_wals(databases);
    let mut media = Vec::new();
    for (wanted, folder) in [
        (options.images, "msg/attach"),
        (options.videos, "msg/video"),
        (options.files, "msg/file"),
    ] {
        if wanted {
            collect_dir(
                &account_dir.join(folder),
                folder,
                CompressionMethod::Stored,
                excluded,
                &mut media,
            );
        }
    }
    if let Some(dir) = emoji_dir.filter(|_| options.emojis) {
        collect_dir(
            dir,
            EMOJI_FOLDER,
            CompressionMethod::Stored,
            excluded,
            &mut media,
        );
    }

    let files = |items: &[Collected]| -> usize {
        items.iter().map(|i| 1 + usize::from(i.wal.is_some())).sum()
    };
    let total = files(&databases) + media.len();
    let mut done = 0;
    let mut written = Written::default();
    for item in &databases {
        progress_cb(done, total);
        done += files(std::slice::from_ref(item));
        add_database(&mut zip, item, &mut written, copied)?;
    }
    if !written.skipped.is_empty() {
        let list: Vec<String> = written
            .skipped
            .iter()
            .map(|s| format!("{}: {}", s.path, s.reason))
            .collect();
        bail!(
            "cannot read {} of the account's database files, so no backup was written: {}",
            list.len(),
            list.join("; ")
        );
    }
    for item in &media {
        progress_cb(done, total);
        done += 1;
        if let Some(entry) = copy_file(&mut zip, item, &mut written)? {
            written.entries.push(entry);
        }
    }
    progress_cb(total, total);

    let created_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let manifest = BackupManifest {
        version: "1".to_string(),
        created_at,
        wxid,
        weflow_version: weflow_version.to_string(),
        entries: written.entries,
        skipped: written.skipped,
        unsettled: written.unsettled,
    };

    let manifest_bytes = serde_json::to_vec_pretty(&manifest).context("serialize manifest")?;
    zip.start_file(
        MANIFEST_NAME,
        SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .last_modified_time(local_zip_time(SystemTime::now())),
    )
    .context("zip manifest")?;
    zip.write_all(&manifest_bytes)
        .context("zip write manifest")?;
    zip.finish().context("zip finish")?;

    Ok(manifest)
}

/// 把数据库连同它的 WAL（有的话）复制进 `zip`；复制期间微信改动了其中任何一个时重新复制。
fn add_database(
    zip: &mut ZipWriter<fs::File>,
    item: &Collected,
    written: &mut Written,
    copied: &dyn Fn(&Path),
) -> Result<()> {
    let Some((wal_path, wal_name)) = &item.wal else {
        if let Some(entry) = copy_file(zip, item, written)? {
            written.entries.push(entry);
        }
        return Ok(());
    };
    for attempt in 1..=COPY_ATTEMPTS {
        let before = (stamp(&item.path), wal_header(wal_path));
        let Some(database) = copy_file(zip, item, written)? else {
            return Ok(());
        };
        copied(&item.path);
        // 在数据库的条目还没结束时把 WAL 整个读入内存，以便两者都能重新复制（WAL 不大：
        // SQLite 大约每一千页就做一次 checkpoint，把它写回数据库）
        let wal = match fs::read(wal_path) {
            Ok(bytes) => Some(bytes),
            Err(err) if err.kind() == io::ErrorKind::NotFound => None,
            Err(err) => {
                // WAL 属于数据库，读不了会让备份失败，不必再复制
                written.entries.push(database);
                written.skip(wal_name, &err);
                return Ok(());
            }
        };
        let after = (
            stamp(&item.path),
            wal.as_deref()
                .and_then(|bytes| bytes.get(..WAL_HEADER))
                .map(<[u8]>::to_vec),
        );
        let settled = before == after;
        if !settled && attempt < COPY_ATTEMPTS {
            zip.abort_file()
                .with_context(|| format!("zip abort {}", item.name))?;
            continue;
        }
        written.entries.push(database);
        if let Some(bytes) = wal {
            zip.start_file(
                wal_name.as_str(),
                SimpleFileOptions::default()
                    .compression_method(item.method)
                    .last_modified_time(file_zip_time(wal_path)),
            )
            .with_context(|| format!("zip start_file {wal_name}"))?;
            zip.write_all(&bytes)
                .with_context(|| format!("zip write {wal_name}"))?;
            written.entries.push(BackupEntry {
                path: wal_name.clone(),
                sha256: sha256_hex(&bytes),
                size: bytes.len() as u64,
            });
        }
        if !settled {
            written.unsettled.push(item.name.clone());
        }
        break;
    }
    Ok(())
}

/// 在 `zip` 中开始 `item` 的条目并把文件复制进去，条目保持未结束，以便还能撤销。
/// 文件已经不在，或者读不了（这时记入 `written.skipped`）时为 `None`。
fn copy_file(
    zip: &mut ZipWriter<fs::File>,
    item: &Collected,
    written: &mut Written,
) -> Result<Option<BackupEntry>> {
    let mut source = match fs::File::open(&item.path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            written.skip(&item.name, &err);
            return Ok(None);
        }
    };
    let metadata = source.metadata().ok();
    let size = metadata.as_ref().map_or(0, fs::Metadata::len);
    // 文件自己的修改时间，按 zip 的惯例写成本地时间（#1215）
    let time = metadata
        .and_then(|m| m.modified().ok())
        .unwrap_or_else(SystemTime::now);
    let zip_options = SimpleFileOptions::default()
        .compression_method(item.method)
        .large_file(size >= u64::from(u32::MAX))
        .last_modified_time(local_zip_time(time));
    zip.start_file(item.name.as_str(), zip_options)
        .with_context(|| format!("zip start_file {}", item.name))?;
    let copied = if is_database(&item.name) {
        copy_hashing(&mut DatabaseBytes::new(source), zip)
    } else {
        copy_hashing(&mut source, zip)
    };
    match copied.with_context(|| format!("zip write {}", item.name))? {
        Copied::Whole { sha256, size } => Ok(Some(BackupEntry {
            path: item.name.clone(),
            sha256,
            size,
        })),
        Copied::ReadFailed(err) => {
            zip.abort_file()
                .with_context(|| format!("zip abort {}", item.name))?;
            written.skip(&item.name, &err);
            Ok(None)
        }
    }
}

/// 备份中名为 `name` 的文件是不是数据库的主文件（不是 WAL、媒体或别的文件）。
fn is_database(name: &str) -> bool {
    name.starts_with(DATABASE_FOLDER) && name.ends_with(".db")
}

/// 文件的大小和最后修改时间，用来判断它是否被写入过。
#[derive(Debug, PartialEq, Eq)]
struct Stamp {
    len: u64,
    modified: Option<SystemTime>,
}

fn stamp(path: &Path) -> Option<Stamp> {
    let meta = fs::metadata(path).ok()?;
    Some(Stamp {
        len: meta.len(),
        modified: meta.modified().ok(),
    })
}

/// `path` 处 WAL 的文件头；没有完整的文件头时为 `None`。
fn wal_header(path: &Path) -> Option<Vec<u8>> {
    let mut header = vec![0; WAL_HEADER];
    fs::File::open(path).ok()?.read_exact(&mut header).ok()?;
    Some(header)
}

/// 把数据库和它的 WAL 配成一组：`<name>` 旁边的 `<name>-wal` 跟着它，WAL 索引（`<name>-shm`）不要，
/// 没有对应数据库的 WAL 仍作为单独的文件。
fn with_their_wals(files: Vec<Collected>) -> Vec<Collected> {
    let names: HashSet<String> = files.iter().map(|f| f.name.clone()).collect();
    let mut wals: HashMap<String, (PathBuf, String)> = HashMap::new();
    let mut out = Vec::new();
    for file in files {
        match file.name.strip_suffix("-wal") {
            Some(database) if names.contains(database) => {
                wals.insert(database.to_string(), (file.path, file.name));
            }
            _ if file.name.ends_with("-shm") => {}
            _ => out.push(file),
        }
    }
    for file in &mut out {
        file.wal = wals.remove(&file.name);
    }
    out
}

/// `dir` 下的文件，在备份中名为 `<prefix>/<在 dir 下的路径>`，不包括 `excluded` 列出的文件（按 [`identity`]
/// 给出的路径比较）；`dir` 不存在时什么也不加。
fn collect_dir(
    dir: &Path,
    prefix: &str,
    method: CompressionMethod,
    excluded: &[PathBuf],
    out: &mut Vec<Collected>,
) {
    for entry in WalkDir::new(dir).into_iter().filter_map(Result::ok) {
        if !entry.file_type().is_file() {
            continue;
        }
        let Ok(relative) = entry.path().strip_prefix(dir) else {
            continue;
        };
        if is_one_of(entry.path(), excluded) {
            continue;
        }
        let name = std::iter::once(prefix.to_string())
            .chain(
                relative
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned()),
            )
            .collect::<Vec<_>>()
            .join("/");
        out.push(Collected {
            path: entry.path().to_path_buf(),
            name,
            method,
            wal: None,
        });
    }
}

/// [`copy_hashing`] 复制的结果。
enum Copied {
    /// 全部复制完：内容的 SHA-256 和大小。
    Whole { sha256: String, size: u64 },
    /// 读到一半失败。
    ReadFailed(io::Error),
}

/// 把 `reader` 复制到 `out`，同时计算 SHA-256。读取失败时返回 [`Copied::ReadFailed`]，写入失败时返回错误。
fn copy_hashing(reader: &mut impl Read, out: &mut impl Write) -> io::Result<Copied> {
    let mut hasher = Sha256::new();
    let mut size = 0u64;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Ok(Copied::ReadFailed(err)),
        };
        hasher.update(&buf[..n]);
        out.write_all(&buf[..n])?;
        size += n as u64;
    }
    Ok(Copied::Whole {
        sha256: hex_digest(&hasher.finalize()),
        size,
    })
}

#[cfg(test)]
mod tests {
    use zip::ZipArchive;

    use super::*;
    use crate::backup::{inspect_backup, restore_backup};

    fn temp_dir(prefix: &str) -> weflow_native::fixture::TestDir {
        weflow_native::fixture::TestDir::new(prefix)
    }

    #[test]
    fn create_and_inspect_roundtrip() {
        let account_dir = temp_dir("weflow-backup-account");
        let db_dir = account_dir.join("db_storage/session");
        fs::create_dir_all(&db_dir).unwrap();
        fs::write(db_dir.join("session.db"), b"fake-database-content").unwrap();

        let out_dir = temp_dir("weflow-backup-out");
        let archive = out_dir.join("backup.zip");

        let options = BackupOptions::default();
        let manifest =
            create_backup(&account_dir, &options, None, "1.2.3", &archive, &|_, _| {}).unwrap();

        assert_eq!(manifest.entries.len(), 1);
        assert!(manifest.entries[0].path.ends_with("session.db"));
        assert_eq!(
            manifest.entries[0].size,
            b"fake-database-content".len() as u64
        );

        let inspected = inspect_backup(&archive).unwrap();
        assert_eq!(inspected.weflow_version, "1.2.3");
        assert_eq!(inspected.entries.len(), manifest.entries.len());
        assert_eq!(inspected.entries[0].sha256, manifest.entries[0].sha256);
    }

    /// 微信 4.x 的媒体（`msg/attach`、`msg/video`、`msg/file`）和 WeFlow 的表情缓存只在要求时加入（#643），
    /// 原样存放；恢复时表情放回表情缓存。
    #[test]
    fn media_and_stickers_come_in_when_asked() {
        let account_dir = temp_dir("weflow-backup-media");
        let emoji_dir = temp_dir("weflow-backup-emojis");
        for (path, data) in [
            ("db_storage/session/session.db", &b"db"[..]),
            ("msg/attach/0a1b/2024-01/Img/abc.dat", b"image"),
            ("msg/video/2024-01/abc.mp4", b"video"),
            ("msg/file/2024-01/report.pdf", b"file"),
            ("msg/migrate/left-out.bin", b"other"),
        ] {
            let file = account_dir.join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, data).unwrap();
        }
        fs::write(emoji_dir.join("0123.gif"), b"sticker").unwrap();
        let out_dir = temp_dir("weflow-backup-media-out");
        let backup = |options: BackupOptions, name: &str| {
            let archive = out_dir.join(name);
            let manifest = create_backup(
                &account_dir,
                &options,
                Some(&emoji_dir),
                "1.2.3",
                &archive,
                &|_, _| {},
            )
            .unwrap();
            let mut paths: Vec<String> = manifest.entries.into_iter().map(|e| e.path).collect();
            paths.sort();
            (archive, paths)
        };

        let (_, paths) = backup(BackupOptions::default(), "databases.zip");
        assert_eq!(paths, ["db_storage/session/session.db"]);

        let all = BackupOptions {
            images: true,
            videos: true,
            files: true,
            emojis: true,
        };
        let (archive, paths) = backup(all, "all.zip");
        assert_eq!(
            paths,
            [
                "db_storage/session/session.db",
                "emojis/0123.gif",
                "msg/attach/0a1b/2024-01/Img/abc.dat",
                "msg/file/2024-01/report.pdf",
                "msg/video/2024-01/abc.mp4",
            ]
        );
        let mut zip = ZipArchive::new(fs::File::open(&archive).unwrap()).unwrap();
        assert_eq!(
            zip.by_name("msg/video/2024-01/abc.mp4")
                .unwrap()
                .compression(),
            CompressionMethod::Stored
        );
        assert_eq!(
            zip.by_name("db_storage/session/session.db")
                .unwrap()
                .compression(),
            CompressionMethod::Deflated
        );

        let target = temp_dir("weflow-backup-media-target");
        let cache = temp_dir("weflow-backup-media-cache");
        assert!(restore_backup(&archive, &target, Some(&cache), &|_, _| {}).unwrap());
        assert_eq!(fs::read(cache.join("0123.gif")).unwrap(), b"sticker");
        assert!(!target.join("emojis").exists());
        assert_eq!(
            fs::read(target.join("msg/video/2024-01/abc.mp4")).unwrap(),
            b"video"
        );
    }

    /// SQLite 新开始的 WAL：文件头（checkpoint 序号和两个 salt 的每个字节都是 `salt`），后面接一帧。
    fn wal(salt: u8, frame: &[u8]) -> Vec<u8> {
        let mut bytes = vec![0x37, 0x7f, 0x06, 0x82, 0, 0x2d, 0xe2, 0x18, 0, 0, 0x10, 0];
        bytes.extend([salt; 12]);
        bytes.extend([0; 8]);
        bytes.extend(frame);
        bytes
    }

    fn account_with_wal(prefix: &str) -> weflow_native::fixture::TestDir {
        let account = temp_dir(prefix);
        let dir = account.join("db_storage/message");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("message_0.db"), b"main file").unwrap();
        fs::write(dir.join("message_0.db-wal"), wal(1, b"frames")).unwrap();
        fs::write(dir.join("message_0.db-shm"), b"index").unwrap();
        account
    }

    fn archived(archive: &Path, name: &str) -> Vec<u8> {
        let mut zip = ZipArchive::new(fs::File::open(archive).unwrap()).unwrap();
        let mut bytes = Vec::new();
        zip.by_name(name).unwrap().read_to_end(&mut bytes).unwrap();
        bytes
    }

    /// 数据库和它的 WAL 一起写入；WAL 索引不写入，因为 SQLite 会重建它（#817）。
    #[test]
    fn a_database_goes_with_its_wal_and_without_its_index() {
        let account = account_with_wal("weflow-backup-wal");
        let out = temp_dir("weflow-backup-wal-out");
        let archive = out.join("b.zip");
        let manifest = create_backup(
            &account,
            &BackupOptions::default(),
            None,
            "1",
            &archive,
            &|_, _| {},
        )
        .unwrap();
        let paths: Vec<&str> = manifest.entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "db_storage/message/message_0.db",
                "db_storage/message/message_0.db-wal"
            ]
        );
        assert!(manifest.unsettled.is_empty() && manifest.skipped.is_empty());
        assert_eq!(
            archived(&archive, "db_storage/message/message_0.db-wal"),
            wal(1, b"frames")
        );
        // 恢复时按清单检查压缩包，包括 WAL 的条目
        let target = temp_dir("weflow-backup-wal-target");
        restore_backup(&archive, &target, None, &|_, _| {}).unwrap();
        assert_eq!(
            fs::read_dir(&out).unwrap().count(),
            1,
            "only the backup is left beside it"
        );
    }

    /// 每个文件的条目带有文件自己的时间，清单带有备份的时间；不论电脑在哪个时区，都按 zip 的惯例写成本地时间（#1215）。
    #[test]
    fn the_entries_have_the_local_time_of_their_files() {
        use chrono::Timelike as _;
        let account = account_with_wal("weflow-backup-time");
        let out = temp_dir("weflow-backup-time-out");
        let archive = out.join("b.zip");
        create_backup(
            &account,
            &BackupOptions::default(),
            None,
            "1",
            &archive,
            &|_, _| {},
        )
        .unwrap();
        let mut zip = ZipArchive::new(fs::File::open(&archive).unwrap()).unwrap();
        let mut entry_time = |name: &str| {
            let t = zip.by_name(name).unwrap().last_modified().unwrap();
            chrono::NaiveDate::from_ymd_opt(t.year().into(), t.month().into(), t.day().into())
                .and_then(|d| d.and_hms_opt(t.hour().into(), t.minute().into(), t.second().into()))
                .unwrap()
        };
        let dir = account.join("db_storage/message");
        for name in ["message_0.db", "message_0.db-wal"] {
            let modified: chrono::DateTime<chrono::Local> = fs::metadata(dir.join(name))
                .unwrap()
                .modified()
                .unwrap()
                .into();
            let entry = entry_time(&format!("db_storage/message/{name}"));
            assert_eq!(
                (entry.date(), entry.hour(), entry.minute()),
                (modified.date_naive(), modified.hour(), modified.minute()),
                "{name}"
            );
        }
        let manifest = entry_time(MANIFEST_NAME);
        let now = chrono::Local::now().naive_local();
        assert!(
            (now - manifest).num_seconds().abs() <= 120,
            "{manifest} against {now}"
        );
    }

    /// 复制数据库期间微信做了 checkpoint 并让 WAL 从头开始：两者重新复制，备份中的数据库和 WAL 属于同一时刻（#817）。
    #[test]
    fn a_database_written_to_meanwhile_is_copied_again() {
        let account = account_with_wal("weflow-backup-again");
        let out = temp_dir("weflow-backup-again-out");
        let archive = out.join("b.zip");
        let copies = std::cell::Cell::new(0);
        let manifest = create_backup_watched(
            &account,
            &BackupOptions::default(),
            None,
            "1",
            &archive,
            &|_, _| {},
            &|database| {
                copies.set(copies.get() + 1);
                if copies.get() == 1 {
                    fs::write(database, b"main file, checkpointed").unwrap();
                    fs::write(database.with_extension("db-wal"), wal(2, b"new frames")).unwrap();
                }
            },
        )
        .unwrap();
        assert_eq!(copies.get(), 2);
        assert!(manifest.unsettled.is_empty());
        assert_eq!(
            archived(&archive, "db_storage/message/message_0.db"),
            b"main file, checkpointed"
        );
        assert_eq!(
            archived(&archive, "db_storage/message/message_0.db-wal"),
            wal(2, b"new frames")
        );
        assert_eq!(
            manifest.entries.len(),
            2,
            "no copy of the first attempt left"
        );
    }

    /// 微信一直在写入的数据库复制 [`COPY_ATTEMPTS`] 次后保留最后一次的结果，并列在 `unsettled` 中（#817）。
    #[test]
    fn a_database_that_never_holds_still_is_named() {
        let account = account_with_wal("weflow-backup-busy");
        let out = temp_dir("weflow-backup-busy-out");
        let archive = out.join("b.zip");
        let copies = std::cell::Cell::new(0u8);
        let manifest = create_backup_watched(
            &account,
            &BackupOptions::default(),
            None,
            "1",
            &archive,
            &|_, _| {},
            &|database| {
                copies.set(copies.get() + 1);
                fs::write(
                    database.with_extension("db-wal"),
                    wal(copies.get() + 1, b"x"),
                )
                .unwrap();
            },
        )
        .unwrap();
        assert_eq!(usize::from(copies.get()), COPY_ATTEMPTS);
        assert_eq!(manifest.unsettled, ["db_storage/message/message_0.db"]);
        assert_eq!(manifest.entries.len(), 2);
        assert_eq!(
            inspect_backup(&archive).unwrap().unsettled,
            manifest.unsettled
        );
    }

    /// 写到被备份的文件夹中的备份不收进它自己，也不收进正在写入的临时文件；完成后才替换那里原有的备份（#817）。
    #[test]
    fn the_backup_leaves_itself_out() {
        let account = temp_dir("weflow-backup-self");
        for (path, data) in [
            ("db_storage/session/session.db", &b"db"[..]),
            ("msg/file/2024-01/report.pdf", b"file"),
            ("msg/file/backup.zip", b"the backup before"),
        ] {
            let file = account.join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, data).unwrap();
        }
        let archive = account.join("msg/file/backup.zip");
        let options = BackupOptions {
            files: true,
            ..BackupOptions::default()
        };
        let manifest = create_backup(&account, &options, None, "1", &archive, &|_, _| {}).unwrap();
        let paths: Vec<&str> = manifest.entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "db_storage/session/session.db",
                "msg/file/2024-01/report.pdf"
            ]
        );
        assert_eq!(inspect_backup(&archive).unwrap().entries.len(), 2);
        assert_eq!(
            fs::read_dir(account.join("msg/file")).unwrap().count(),
            2,
            "no file being written is left"
        );
    }

    /// 在丢弃之前让其他人打不开 `path` 处的文件，就像微信有时那样。
    struct Unreadable {
        #[cfg(windows)]
        _held: fs::File,
        #[cfg(unix)]
        path: PathBuf,
    }

    impl Unreadable {
        fn new(path: &Path) -> Self {
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                let held = fs::OpenOptions::new()
                    .read(true)
                    .share_mode(0)
                    .open(path)
                    .unwrap();
                Self { _held: held }
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(path, fs::Permissions::from_mode(0o000)).unwrap();
                Self {
                    path: path.to_path_buf(),
                }
            }
        }
    }

    #[cfg(unix)]
    impl Drop for Unreadable {
        fn drop(&mut self) {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&self.path, fs::Permissions::from_mode(0o644));
        }
    }

    /// 没有对应数据库的 WAL 单独备份，没有对应数据库的 WAL 索引（`-shm`）不备份。
    #[test]
    fn a_wal_without_its_database_is_kept_and_a_lone_index_left_out() {
        let account = account_with_wal("weflow-backup-lone-wal");
        let dir = account.join("db_storage/sns");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("sns.db-wal"), wal(3, b"left behind")).unwrap();
        fs::write(dir.join("gone.db-shm"), b"index").unwrap();
        let out = temp_dir("weflow-backup-lone-wal-out");
        let manifest = create_backup(
            &account,
            &BackupOptions::default(),
            None,
            "1",
            &out.join("b.zip"),
            &|_, _| {},
        )
        .unwrap();
        let mut paths: Vec<&str> = manifest.entries.iter().map(|e| e.path.as_str()).collect();
        paths.sort_unstable();
        assert_eq!(
            paths,
            [
                "db_storage/message/message_0.db",
                "db_storage/message/message_0.db-wal",
                "db_storage/sns/sns.db-wal"
            ]
        );
        assert_eq!(
            archived(&out.join("b.zip"), "db_storage/sns/sns.db-wal"),
            wal(3, b"left behind")
        );
    }

    /// 数据库的 WAL 属于数据库：WAL 读不了时与数据库读不了一样，备份失败并写明是哪个文件。
    #[test]
    fn a_wal_that_cannot_be_read_fails_the_backup() {
        let account = account_with_wal("weflow-backup-held-wal");
        let out = temp_dir("weflow-backup-held-wal-out");
        let held = Unreadable::new(&account.join("db_storage/message/message_0.db-wal"));
        let err = create_backup(
            &account,
            &BackupOptions::default(),
            None,
            "1",
            &out.join("b.zip"),
            &|_, _| {},
        )
        .unwrap_err();
        drop(held);
        let message = format!("{err:#}");
        assert!(
            message.contains("db_storage/message/message_0.db-wal"),
            "{message}"
        );
        assert_eq!(fs::read_dir(&out).unwrap().count(), 0, "nothing is left");
    }

    /// Windows 上，另一个程序锁住的文件能打开却读不出：已经开始写的条目撤销，压缩包中没有半个文件，
    /// 媒体列在 `skipped` 中，数据库使备份失败。
    #[cfg(windows)]
    #[test]
    fn a_file_locked_while_read_is_left_out_whole() {
        let account = temp_dir("weflow-backup-locked");
        for (path, data) in [
            ("db_storage/session/session.db", &b"db"[..]),
            ("msg/attach/a.dat", b"readable"),
            ("msg/attach/b.dat", b"locked by another program"),
        ] {
            let file = account.join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, data).unwrap();
        }
        let out = temp_dir("weflow-backup-locked-out");
        let archive = out.join("b.zip");
        let options = BackupOptions {
            images: true,
            ..BackupOptions::default()
        };
        let lock = |path: &str| {
            let file = fs::File::open(account.join(path)).unwrap();
            file.lock().unwrap();
            file
        };
        let held = lock("msg/attach/b.dat");
        let manifest = create_backup(&account, &options, None, "1", &archive, &|_, _| {}).unwrap();
        drop(held);
        assert_eq!(manifest.skipped.len(), 1);
        assert_eq!(manifest.skipped[0].path, "msg/attach/b.dat");
        let mut names: Vec<String> = ZipArchive::new(fs::File::open(&archive).unwrap())
            .unwrap()
            .file_names()
            .map(str::to_string)
            .collect();
        names.sort();
        let mut want = [
            MANIFEST_NAME,
            "db_storage/session/session.db",
            "msg/attach/a.dat",
        ];
        want.sort_unstable();
        assert_eq!(names, want);
        let target = temp_dir("weflow-backup-locked-target");
        restore_backup(&archive, &target, None, &|_, _| {}).unwrap();

        let held = lock("db_storage/session/session.db");
        let err = create_backup(
            &account,
            &options,
            None,
            "1",
            &out.join("c.zip"),
            &|_, _| {},
        )
        .unwrap_err();
        drop(held);
        assert!(
            format!("{err:#}").contains("db_storage/session/session.db"),
            "{err:#}"
        );
    }

    /// 只有数据库的主文件里有 SQLite 的锁：媒体和别的文件读不出来时不把锁住的字节当作 0。
    #[test]
    fn only_the_main_files_of_databases_have_locks() {
        assert!(is_database("db_storage/message/message_0.db"));
        for name in [
            "db_storage/message/message_0.db-wal",
            "db_storage/key_info.dat",
            "msg/file/2024-01/copy.db",
            "msg/video/2024-01/abc.mp4",
            "emojis/a.db",
        ] {
            assert!(!is_database(name), "{name}");
        }
    }

    /// 大于 1 GiB 的数据库被独占着（如最后一个连接关闭时）：SQLite 的锁所在的字节在 Windows 上读不出来，
    /// 备份照样写出，内容与解锁之后的文件相同（#1654）。
    #[cfg(windows)]
    #[test]
    fn a_large_database_is_backed_up_while_its_lock_is_held() {
        use std::io::{Seek, SeekFrom};
        let account = temp_dir("weflow-backup-large");
        let folder = account.join("db_storage/message");
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join("message_0.db");
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch("create table t(v); begin exclusive")
            .unwrap();
        // 没有写的部分不占磁盘
        let _ = std::process::Command::new("fsutil")
            .args(["sparse", "setflag"])
            .arg(&path)
            .output();
        let mut file = fs::File::options()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        file.seek(SeekFrom::Start((1 << 30) + 4096)).unwrap();
        file.write_all(&[7; 4096]).unwrap();
        let out = temp_dir("weflow-backup-large-out");
        let backup = |name: &str| {
            let options = BackupOptions::default();
            create_backup(&account, &options, None, "1", &out.join(name), &|_, _| {})
        };
        let manifest = backup("b.zip").unwrap();
        conn.execute_batch("rollback").unwrap();
        file.seek(SeekFrom::Start(0)).unwrap();
        let Copied::Whole { sha256, size } = copy_hashing(&mut file, &mut io::sink()).unwrap()
        else {
            panic!("the unlocked file is read whole");
        };
        let [entry] = &manifest.entries[..] else {
            panic!("{:?}", manifest.entries);
        };
        assert_eq!((&entry.sha256, entry.size), (&sha256, size));
    }

    /// 读不了的媒体不写入备份并列出来；读不了的数据库使备份失败，输出位置原有的备份保持不变（#817）。
    #[test]
    fn files_that_cannot_be_read_are_reported() {
        let account = temp_dir("weflow-backup-unreadable");
        for (path, data) in [
            ("db_storage/session/session.db", &b"db"[..]),
            ("msg/attach/a.dat", b"readable"),
            ("msg/attach/b.dat", b"held"),
        ] {
            let file = account.join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, data).unwrap();
        }
        let out = temp_dir("weflow-backup-unreadable-out");
        let archive = out.join("b.zip");
        let options = BackupOptions {
            images: true,
            ..BackupOptions::default()
        };
        let held = Unreadable::new(&account.join("msg/attach/b.dat"));
        let manifest = create_backup(&account, &options, None, "1", &archive, &|_, _| {}).unwrap();
        drop(held);
        assert_eq!(manifest.entries.len(), 2);
        assert_eq!(manifest.skipped.len(), 1);
        assert_eq!(manifest.skipped[0].path, "msg/attach/b.dat");
        assert!(!manifest.skipped[0].reason.is_empty());
        assert_eq!(inspect_backup(&archive).unwrap().skipped, manifest.skipped);

        let before = fs::read(&archive).unwrap();
        let held = Unreadable::new(&account.join("db_storage/session/session.db"));
        let err = create_backup(&account, &options, None, "1", &archive, &|_, _| {}).unwrap_err();
        drop(held);
        let message = format!("{err:#}");
        assert!(
            message.contains("db_storage/session/session.db"),
            "{message}"
        );
        assert_eq!(
            fs::read(&archive).unwrap(),
            before,
            "the backup before stays"
        );
        assert_eq!(
            fs::read_dir(&out).unwrap().count(),
            1,
            "nothing half written left"
        );
    }
}
