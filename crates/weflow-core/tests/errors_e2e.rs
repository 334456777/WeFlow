//! 命令写不了指定的位置时说明在哪里、为什么（#816）：给出路径和系统的回答。
#![expect(clippy::unwrap_used, reason = "辅助函数用 panic 让测试失败")]

mod common;

use std::path::{Path, PathBuf};

use weflow_core::error::AppError;
use weflow_core::export_msg::names::DisplayPref;
use weflow_core::services::MessageExportRequest;

/// 建不了的文件夹（它的上一级所在的位置是一个文件），以及建它时系统的回答。
fn blocked(root: &Path) -> (PathBuf, String) {
    let file = root.join("a-file");
    std::fs::write(&file, b"in the way").unwrap();
    let folder = file.join("sub");
    let why = std::fs::create_dir_all(&folder).unwrap_err().to_string();
    (folder, why)
}

fn assert_says(err: &AppError, path: &Path, why: &str, what: &str) {
    let path = path.display().to_string();
    assert!(
        err.message.contains(&path) && err.message.contains(why),
        "{what}: `{}` should name {path} and say `{why}`",
        err.message
    );
}

#[test]
fn a_message_export_that_cannot_write_says_where_and_why() {
    let (root, hub) = common::mock_hub("errors-export");
    let (folder, why) = blocked(&root);
    for format in [
        "txt",
        "json",
        "arkme-json",
        "chatlab",
        "chatlab-jsonl",
        "excel",
        "weclone",
        "html",
        "sql",
    ] {
        let request = MessageExportRequest {
            session_id: "wxid_bob".into(),
            format: format.into(),
            start: None,
            end: None,
            sender: None,
            display_pref: DisplayPref::Remark,
            excel_compact: false,
        };
        let err = hub
            .export_messages(&request, &folder.join(format!("out.{format}")))
            .unwrap_err();
        assert_says(&err, &folder, &why, format);
    }
}

#[test]
fn a_backup_that_cannot_be_written_or_read_says_where_and_why() {
    let (root, hub) = common::mock_hub("errors-backup");
    let (folder, _) = blocked(&root);
    let options = weflow_core::backup::BackupOptions::default();
    let out = folder.join("b.zip");
    // 备份不建文件夹：文件要么建在指定的位置，要么不建
    let why = std::fs::File::create(&out).unwrap_err().to_string();
    let err = hub.backup_create(&out, &options).unwrap_err();
    assert_says(&err, &out, &why, "backup create");
    let err = hub
        .backup_restore(&root.join("a-file"), &folder)
        .unwrap_err();
    assert!(
        err.message
            .contains(&root.join("a-file").display().to_string())
            && err.message.contains("is not a zip archive: "),
        "backup restore of a file that is no zip: {}",
        err.message
    );

    let missing = root.join("missing.zip");
    let why = std::fs::File::open(&missing).unwrap_err().to_string();
    let err = hub.backup_inspect(&missing).unwrap_err();
    assert_says(&err, &missing, &why, "backup inspect");
}

#[test]
fn a_group_export_that_cannot_write_says_where_and_why() {
    let (root, hub) = common::mock_hub("errors-group");
    let (folder, why) = blocked(&root);
    for name in ["members.csv", "members.xlsx"] {
        let err = hub
            .group_export_members("room1@chatroom", &folder.join(name))
            .unwrap_err();
        assert_says(&err, &folder, &why, name);
    }
}
