//! `backup restore`：先按清单检查整个压缩包，再写进文件夹。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};

use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};
use zip::ZipArchive;

use super::{hex_digest, BackupEntry, BackupManifest, EMOJI_FOLDER, MANIFEST_NAME};

/// 把清单中的每个条目恢复到 `target_dir` 下，但给了表情缓存 `emoji_dir` 时，WeFlow 的表情（`emojis/…`）
/// 放回那里。返回是否有表情放回了表情缓存。
///
/// 写入任何文件之前先检查整个压缩包：每个条目都必须是普通的相对路径，
/// 压缩包中的每个文件都必须列在清单中（反过来也一样），大小和 SHA-256 必须一致。之后每个文件先写到临时文件再替换目标，
/// 不会穿过目标文件夹中的符号链接或 junction。
///
/// # Errors
/// 压缩包无法打开、不是 zip 或没有能解析的清单，清单与压缩包不符（路径不安全、条目重复、多出或缺少文件、
/// 大小或 SHA-256 不一致），要穿过符号链接写入，或者写入失败时。
pub fn restore_backup(
    archive_path: &Path,
    target_dir: &Path,
    emoji_dir: Option<&Path>,
    progress_cb: &dyn Fn(usize, usize),
) -> Result<bool> {
    let file =
        fs::File::open(archive_path).with_context(|| format!("open {}", archive_path.display()))?;
    let mut zip = ZipArchive::new(file)
        .with_context(|| format!("{} is not a zip archive", archive_path.display()))?;

    let manifest: BackupManifest = {
        let mut entry = zip.by_name(MANIFEST_NAME).context("manifest not found")?;
        let mut buf = Vec::new();
        entry.read_to_end(&mut buf).context("read manifest")?;
        serde_json::from_slice(&buf).context("parse manifest")?
    };
    let mut listed: HashMap<&str, (&BackupEntry, PathBuf)> = HashMap::new();
    for entry in &manifest.entries {
        let relative = safe_relative_path(&entry.path)?;
        if listed
            .insert(entry.path.as_str(), (entry, relative))
            .is_some()
        {
            bail!("{} is listed twice in the backup manifest", entry.path);
        }
    }

    let total = manifest.entries.len() * 2;
    let mut done = 0;

    // 第一遍：按清单检查压缩包，不碰目标文件夹。
    let mut seen = HashSet::new();
    for idx in 0..zip.len() {
        let mut entry = zip.by_index(idx).context("zip by_index")?;
        let name = entry.name().to_string();
        if name == MANIFEST_NAME || entry.is_dir() {
            continue;
        }
        let Some((expected, _)) = listed.get(name.as_str()) else {
            bail!("{name} is in the archive but not in the backup manifest");
        };
        if !seen.insert(name.clone()) {
            bail!("{name} appears twice in the archive");
        }
        progress_cb(done, total);
        done += 1;
        verify_copy(&mut entry, &mut io::sink(), expected)?;
    }
    if let Some(missing) = manifest.entries.iter().find(|e| !seen.contains(&e.path)) {
        bail!(
            "{} is listed in the backup manifest but missing from the archive",
            missing.path
        );
    }

    // 第二遍：每个文件先写到目标旁边的临时文件，再改名替换目标。
    let mut stickers = false;
    for entry in &manifest.entries {
        progress_cb(done, total);
        done += 1;
        let (_, relative) = &listed[entry.path.as_str()];
        let (base, relative) = match (emoji_dir, relative.strip_prefix(EMOJI_FOLDER)) {
            (Some(dir), Ok(sticker)) if !sticker.as_os_str().is_empty() => {
                stickers = true;
                (dir, sticker)
            }
            _ => (target_dir, relative.as_path()),
        };
        let out_path = base.join(relative);
        create_parent_dirs(base, relative)?;

        let tmp = out_path.with_file_name(format!(
            "{}.weflow-restore",
            out_path.file_name().unwrap_or_default().to_string_lossy()
        ));
        let written = (|| -> Result<()> {
            let mut zipped = zip
                .by_name(&entry.path)
                .with_context(|| format!("read {}", entry.path))?;
            let mut out = create_fresh(&tmp)?;
            // 再检查一次：第一遍之后压缩包可能被改过
            verify_copy(&mut zipped, &mut out, entry)?;
            out.sync_all()
                .with_context(|| format!("write {}", tmp.display()))?;
            drop(out);
            fs::rename(&tmp, &out_path).with_context(|| format!("write {}", out_path.display()))
        })();
        if written.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        written?;
    }
    progress_cb(total, total);
    Ok(stickers)
}

/// 把清单中的路径（与 `create_backup` 写的一样以 `/` 分隔）转换成不可能离开恢复目录的相对路径：
/// 拒绝 `..`、`.`、空的路径段、根路径、盘符和 `\` 分隔符。
fn safe_relative_path(name: &str) -> Result<PathBuf> {
    let mut out = PathBuf::new();
    for part in name.split('/') {
        let mut components = Path::new(part).components();
        match (components.next(), components.next()) {
            (Some(Component::Normal(c)), None) if c == part => out.push(part),
            _ => bail!("unsafe path in backup: {name}"),
        }
    }
    Ok(out)
}

/// 逐层创建 `target_dir` 与恢复的文件之间的文件夹，遇到符号链接（Windows 上还有 junction）就失败：
/// 穿过它写入可能落到 `target_dir` 之外。
fn create_parent_dirs(target_dir: &Path, relative: &Path) -> Result<()> {
    fs::create_dir_all(target_dir).with_context(|| format!("create {}", target_dir.display()))?;
    let mut path = target_dir.to_path_buf();
    for part in relative.parent().into_iter().flat_map(Path::components) {
        path.push(part);
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_symlink() => bail!(
                "refusing to restore through the link {}: it may point outside {}",
                path.display(),
                target_dir.display()
            ),
            Ok(_) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => fs::create_dir(&path)
                .or_else(|err| match err.kind() {
                    io::ErrorKind::AlreadyExists => Ok(()),
                    _ => Err(err),
                })
                .with_context(|| format!("create {}", path.display()))?,
            Err(err) => return Err(err).with_context(|| format!("inspect {}", path.display())),
        }
    }
    Ok(())
}

/// 把 `path` 创建为新文件。先删掉已经占用这个名字的东西（包括符号链接），再用 `create_new` 打开：
/// 路径上仍有东西时失败而不是跟随它，所以写入不会落到链接所指的地方。
fn create_fresh(path: &Path) -> Result<fs::File> {
    match fs::remove_file(path) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => {
            return Err(err).with_context(|| format!("remove {}", path.display()));
        }
        _ => {}
    }
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .with_context(|| format!("create {}", path.display()))
}

/// 把 `reader` 复制到 `out`；大小或 SHA-256 与 `expected` 不一致时失败。
fn verify_copy(reader: &mut impl Read, out: &mut impl Write, expected: &BackupEntry) -> Result<()> {
    let mut hasher = Sha256::new();
    let mut size = 0u64;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = reader
            .read(&mut buf)
            .with_context(|| format!("read {}", expected.path))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        out.write_all(&buf[..n])
            .with_context(|| format!("write {}", expected.path))?;
        size += n as u64;
    }
    let actual = hex_digest(&hasher.finalize());
    if actual != expected.sha256 {
        bail!(
            "sha256 mismatch for {}: expected {}, got {actual}",
            expected.path,
            expected.sha256
        );
    }
    if size != expected.size {
        bail!(
            "size mismatch for {}: expected {}, got {size}",
            expected.path,
            expected.size
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use zip::write::SimpleFileOptions;
    use zip::ZipWriter;

    use super::*;
    use crate::backup::{create_backup, sha256_hex, BackupOptions};

    fn temp_dir(prefix: &str) -> weflow_native::fixture::TestDir {
        weflow_native::fixture::TestDir::new(prefix)
    }

    #[test]
    fn restore_roundtrip() {
        let account_dir = temp_dir("weflow-restore-account");
        let db_dir = account_dir.join("db_storage");
        fs::create_dir_all(&db_dir).unwrap();
        fs::write(db_dir.join("data.db"), b"restore-me").unwrap();

        let out_dir = temp_dir("weflow-restore-out");
        let archive = out_dir.join("backup.zip");

        create_backup(
            &account_dir,
            &BackupOptions::default(),
            None,
            "1.2.3",
            &archive,
            &|_, _| {},
        )
        .unwrap();

        let restore_dir = temp_dir("weflow-restore-target");
        assert!(!restore_backup(&archive, &restore_dir, None, &|_, _| {}).unwrap());

        let restored = fs::read(restore_dir.join("db_storage/data.db")).unwrap();
        assert_eq!(restored, b"restore-me");
        assert_eq!(
            fs::read_dir(restore_dir.join("db_storage"))
                .unwrap()
                .count(),
            1,
            "no temporary file left behind"
        );
    }

    /// 写一个含 `files` 的压缩包，其清单列出 `listed`；两者都是（路径，内容）对，清单中的哈希按内容计算。
    fn hand_made_archive(dir: &Path, files: &[(&str, &[u8])], listed: &[(&str, &[u8])]) -> PathBuf {
        let path = dir.join("hand-made.zip");
        let mut zip = ZipWriter::new(fs::File::create(&path).unwrap());
        let options = SimpleFileOptions::default();
        let manifest = BackupManifest {
            version: "1".to_string(),
            created_at: 0,
            wxid: "test".to_string(),
            weflow_version: "test".to_string(),
            entries: listed
                .iter()
                .map(|(p, data)| BackupEntry {
                    path: p.to_string(),
                    sha256: sha256_hex(data),
                    size: data.len() as u64,
                })
                .collect(),
            skipped: Vec::new(),
            unsettled: Vec::new(),
        };
        zip.start_file(MANIFEST_NAME, options).unwrap();
        zip.write_all(&serde_json::to_vec(&manifest).unwrap())
            .unwrap();
        for (name, data) in files {
            zip.start_file(*name, options).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap();
        path
    }

    fn restore_err(archive: &Path, target: &Path) -> String {
        restore_backup(archive, target, None, &|_, _| {})
            .unwrap_err()
            .to_string()
    }

    #[test]
    fn restore_refuses_paths_that_leave_the_target() {
        let dir = temp_dir("weflow-restore-escape");
        let target = dir.join("target");
        fs::create_dir_all(&target).unwrap();
        let outside = dir.join("outside.txt");
        let absolute = outside.to_string_lossy().replace('\\', "/");
        for name in [
            "../outside.txt",
            "db_storage/../../outside.txt",
            absolute.as_str(),
            "./a.txt",
            "a//b.txt",
            "a\\..\\..\\outside.txt",
        ] {
            let archive = hand_made_archive(&dir, &[(name, b"x")], &[(name, b"x")]);
            // 反斜杠在 Unix 上是普通的文件名字符：那里这个名字是目标文件夹中的一个文件
            if cfg!(windows) || !name.contains('\\') {
                let err = restore_err(&archive, &target);
                assert!(err.contains("unsafe path"), "{name}: {err}");
            } else {
                restore_backup(&archive, &target, None, &|_, _| {}).unwrap();
                assert!(target.join(name).is_file());
            }
            assert!(!outside.exists(), "{name} escaped the target folder");
        }
    }

    #[test]
    fn restore_requires_archive_and_manifest_to_match() {
        let dir = temp_dir("weflow-restore-unlisted");
        let target = dir.join("target");
        fs::create_dir_all(&target).unwrap();

        let unlisted = hand_made_archive(&dir, &[("unlisted.txt", b"x")], &[]);
        assert!(restore_err(&unlisted, &target).contains("not in the backup manifest"));
        let missing = hand_made_archive(&dir, &[], &[("gone.txt", b"x")]);
        assert!(restore_err(&missing, &target).contains("missing from the archive"));
        assert_eq!(fs::read_dir(&target).unwrap().count(), 0);
    }

    /// 清单中同一个路径列了两次的备份不可信：在写入任何文件之前拒绝。
    #[test]
    fn a_path_listed_twice_in_the_manifest_is_refused() {
        let dir = temp_dir("weflow-restore-twice");
        let target = dir.join("target");
        let archive = hand_made_archive(
            &dir,
            &[("db_storage/a.db", b"x")],
            &[("db_storage/a.db", b"x"), ("db_storage/a.db", b"x")],
        );
        let err = restore_err(&archive, &target);
        assert!(err.contains("listed twice"), "{err}");
        assert!(!target.exists());
    }

    /// 没有给表情缓存时，备份中的表情（`emojis/…`）与其他文件一样恢复到目标文件夹中，回答说没有表情放回缓存。
    #[test]
    fn without_a_sticker_cache_the_stickers_go_to_the_target() {
        let dir = temp_dir("weflow-restore-stickers");
        let target = dir.join("target");
        let archive = hand_made_archive(
            &dir,
            &[("emojis/0123.gif", b"GIF89a"), ("db_storage/a.db", b"db")],
            &[("emojis/0123.gif", b"GIF89a"), ("db_storage/a.db", b"db")],
        );
        assert!(!restore_backup(&archive, &target, None, &|_, _| {}).unwrap());
        assert_eq!(fs::read(target.join("emojis/0123.gif")).unwrap(), b"GIF89a");
        assert_eq!(fs::read(target.join("db_storage/a.db")).unwrap(), b"db");
    }

    /// Windows 上目标文件夹中的 junction 与符号链接一样不穿过：穿过它会写到目标文件夹之外。
    #[cfg(windows)]
    #[test]
    fn restore_refuses_to_write_through_a_junction() {
        let dir = temp_dir("weflow-restore-junction");
        let target = dir.join("target");
        let elsewhere = dir.join("elsewhere");
        fs::create_dir_all(&target).unwrap();
        fs::create_dir_all(&elsewhere).unwrap();
        let made = std::process::Command::new("cmd")
            .arg("/C")
            .arg("mklink")
            .arg("/J")
            .arg(target.join("db_storage"))
            .arg(&elsewhere)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(made.success(), "mklink /J failed: {made}");
        let archive = hand_made_archive(
            &dir,
            &[("db_storage/session/a.db", b"x")],
            &[("db_storage/session/a.db", b"x")],
        );
        assert!(restore_err(&archive, &target).contains("refusing to restore through the link"));
        assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
    }

    #[test]
    fn failed_restore_leaves_existing_files_alone() {
        let dir = temp_dir("weflow-restore-partial");
        let target = dir.join("target");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("first.txt"), b"old first").unwrap();

        let archive = hand_made_archive(
            &dir,
            &[("first.txt", b"new first"), ("second.txt", b"tampered")],
            &[("first.txt", b"new first"), ("second.txt", b"original")],
        );
        assert!(restore_err(&archive, &target).contains("sha256 mismatch for second.txt"));
        assert_eq!(fs::read(target.join("first.txt")).unwrap(), b"old first");
        assert!(!target.join("second.txt").exists());
    }

    #[cfg(unix)]
    #[test]
    fn restore_refuses_to_write_through_a_symlink() {
        let dir = temp_dir("weflow-restore-symlink");
        let target = dir.join("target");
        let elsewhere = dir.join("elsewhere");
        fs::create_dir_all(&target).unwrap();
        fs::create_dir_all(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, target.join("db_storage")).unwrap();

        let archive = hand_made_archive(
            &dir,
            &[("db_storage/session/a.db", b"x")],
            &[("db_storage/session/a.db", b"x")],
        );
        assert!(restore_err(&archive, &target).contains("refusing to restore through the link"));
        assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn restore_does_not_follow_a_link_named_like_the_temporary_file() {
        let dir = temp_dir("weflow-restore-tmp-link");
        let target = dir.join("target");
        fs::create_dir_all(&target).unwrap();
        let outside = dir.join("outside.txt");
        fs::write(&outside, b"keep me").unwrap();
        std::os::unix::fs::symlink(&outside, target.join("a.txt.weflow-restore")).unwrap();

        let archive = hand_made_archive(&dir, &[("a.txt", b"restored")], &[("a.txt", b"restored")]);
        restore_backup(&archive, &target, None, &|_, _| {}).unwrap();
        assert_eq!(fs::read(&outside).unwrap(), b"keep me");
        assert_eq!(fs::read(target.join("a.txt")).unwrap(), b"restored");
        assert!(fs::symlink_metadata(target.join("a.txt.weflow-restore")).is_err());
    }
}
