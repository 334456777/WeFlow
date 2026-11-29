//! 写出命令的文件：JSON、文本和 CSV，以及存放它们的文件夹。

use std::path::{Path, PathBuf};

use serde_json::Value;
use weflow_core::error::{AppError, AppResult};
use weflow_core::export_msg::{csv_cell, csv_text_cell, write_csv};

/// 把 `value` 写成带缩进的 JSON 文件 `path`，需要时先创建所在的文件夹。
pub(crate) fn write_json_file(path: &Path, value: &Value) -> AppResult<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|err| {
            AppError::runtime(format!("failed to create {}: {err}", parent.display()))
        })?;
    }
    let bytes = serde_json::to_vec_pretty(value)
        .map_err(|err| AppError::runtime(format!("failed to serialize JSON: {err}")))?;
    std::fs::write(path, bytes)
        .map_err(|err| AppError::runtime(format!("failed to write {}: {err}", path.display())))
}

/// 导出的文件：`out` 有扩展名时就是 `out`，否则是文件夹 `out` 里的 `default_name`。
pub(crate) fn export_path(out: &Path, default_name: &str) -> PathBuf {
    if out.extension().is_some() {
        out.to_path_buf()
    } else {
        out.join(default_name)
    }
}

/// `--zip` 写出的 zip 文件（#1040）：`out` 是 `.zip` 文件名时就是 `out`，否则是文件夹 `out` 里的 `default_name`。
///
/// # Errors
///
/// `out` 带别的扩展名时返回用法错误：zip 不以文本、网页或表格的文件名写出。
pub(crate) fn zip_target(out: &Path, default_name: &str) -> AppResult<PathBuf> {
    zip_in(out, default_name)
        .ok_or_else(|| AppError::usage("--zip writes a zip: give --out a folder or a .zip file"))
}

/// `backup create` 写出的文件（#1134）：`out` 是已有的文件夹或不带扩展名的名字时，是其中的 `default_name`；
/// `out` 是 `.zip` 文件名时就是 `out`。
///
/// # Errors
///
/// `out` 是带别的扩展名的文件名时返回用法错误：备份是 zip 文件。
pub(crate) fn backup_target(out: &Path, default_name: &str) -> AppResult<PathBuf> {
    if out.is_dir() {
        return Ok(out.join(default_name));
    }
    zip_in(out, default_name)
        .ok_or_else(|| AppError::usage("a backup is a zip: give --out a folder or a .zip file"))
}

/// `out` 是 `.zip` 文件名时为 `out`，没有扩展名时为文件夹 `out` 里的 `default_name`；带别的扩展名时为 `None`。
fn zip_in(out: &Path, default_name: &str) -> Option<PathBuf> {
    let other = out
        .extension()
        .is_some_and(|ext| !ext.eq_ignore_ascii_case("zip"));
    (!other).then(|| export_path(out, default_name))
}

/// 创建 `path` 所在的文件夹（不存在时）：xlsx、HTML 和 SQL 的写出函数不会创建它。
pub(crate) fn make_parent(path: &Path) -> AppResult<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|err| {
            AppError::runtime(format!("failed to create {}: {err}", parent.display()))
        })?;
    }
    Ok(())
}

/// 把 `text` 写进 `path`，需要时先创建所在的文件夹。
pub(crate) fn write_text_file(path: &Path, text: &str) -> AppResult<()> {
    make_parent(path)?;
    std::fs::write(path, text)
        .map_err(|err| AppError::runtime(format!("failed to write {}: {err}", path.display())))
}

/// 把 CSV 文件的各行 `text` 按所有 CSV 的写法写进 `path`：字节顺序标记（BOM）之后是 UTF-8，
/// Excel 才会按 UTF-8 读取（见 [`write_csv`]）。
pub(crate) fn write_csv_text(path: &Path, text: &str) -> AppResult<()> {
    write_csv(path, text).map_err(|err| AppError::runtime(format!("{err:#}")))
}

/// 把列表 `value` 写成 CSV 文件 `path`：表头是各个对象出现过的全部键，按首次出现的顺序排列，不是对象的元素略过；
/// 列表里没有对象时写成 `index,value` 两列。字符串由 [`csv_text_cell`] 写出，以免被当成公式。
/// `value` 不是列表时返回运行时错误。
pub(crate) fn write_csv_file(path: &Path, value: &Value) -> AppResult<()> {
    let rows = value.as_array().ok_or_else(|| {
        AppError::runtime("CSV export expects an array; use --format json for nested data")
    })?;
    let mut headers = Vec::<String>::new();
    for row in rows {
        if let Some(object) = row.as_object() {
            for key in object.keys() {
                if !headers.contains(key) {
                    headers.push(key.clone());
                }
            }
        }
    }

    let mut out = String::new();
    if headers.is_empty() {
        out.push_str("index,value\n");
        for (idx, row) in rows.iter().enumerate() {
            out.push_str(&format!("{idx},{}\n", csv_cell(&row.to_string())));
        }
    } else {
        out.push_str(
            &headers
                .iter()
                .map(|header| csv_cell(header))
                .collect::<Vec<_>>()
                .join(","),
        );
        out.push('\n');
        for row in rows {
            let Some(object) = row.as_object() else {
                continue;
            };
            out.push_str(
                &headers
                    .iter()
                    .map(|header| {
                        object
                            .get(header)
                            .map(|value| {
                                value
                                    .as_str()
                                    .map_or_else(|| csv_cell(&value.to_string()), csv_text_cell)
                            })
                            .unwrap_or_default()
                    })
                    .collect::<Vec<_>>()
                    .join(","),
            );
            out.push('\n');
        }
    }
    write_csv_text(path, &out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// 列表的 CSV 先是字节顺序标记，然后是由各元素的键组成的表头，每个元素占一行（#1075）。
    #[test]
    fn a_list_csv_starts_with_the_byte_order_mark() {
        let dir = weflow_native::fixture::TestDir::new("weflow-list-csv");
        let out = dir.join("contacts.csv");
        let list = json!([
            { "username": "wxid_bob", "remark": "老鲍" },
            { "username": "room@chatroom", "remark": "a, b" },
        ]);
        write_csv_file(&out, &list).unwrap();
        let bytes = std::fs::read(&out).unwrap();
        assert_eq!(bytes[..3], [0xEF, 0xBB, 0xBF]);
        let text = std::str::from_utf8(&bytes[3..]).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3, "{text}");
        let header: Vec<&str> = lines[0].split(',').collect();
        assert!(
            header.contains(&"username") && header.contains(&"remark"),
            "{text}"
        );
        assert!(
            lines[1].contains("老鲍") && lines[2].contains("\"a, b\""),
            "{text}"
        );
    }

    /// 开头像公式的字符串前面加上 `'`；数字保留正负号（#1219）。
    #[test]
    fn a_list_csv_writes_formula_like_text_as_text() {
        let dir = weflow_native::fixture::TestDir::new("weflow-list-csv-formula");
        let out = dir.join("sessions.csv");
        let list = json!([{ "name": "-_-", "count": -1, "pinned": true }]);
        write_csv_file(&out, &list).unwrap();
        let text = std::fs::read_to_string(&out).unwrap();
        let lines: Vec<Vec<&str>> = text
            .trim_start_matches('\u{feff}')
            .lines()
            .map(|line| line.split(',').collect())
            .collect();
        let cell = |key: &str| {
            let at = lines[0].iter().position(|h| *h == key).unwrap();
            lines[1][at]
        };
        assert_eq!(
            [cell("name"), cell("count"), cell("pinned")],
            ["'-_-", "-1", "true"],
            "{text}"
        );
    }

    /// 列表里没有对象时写成 `index,value` 两列，每个元素一行，值是元素的 JSON；空的列表只有表头。
    /// 不是列表时报错，不写出文件。
    #[test]
    fn a_list_without_objects_is_written_as_index_and_value() {
        let dir = weflow_native::fixture::TestDir::new("weflow-list-csv-values");
        let out = dir.join("values.csv");
        write_csv_file(&out, &json!(["wxid_bob", 3, true, null])).unwrap();
        let text = std::fs::read_to_string(&out).unwrap();
        assert_eq!(
            text.trim_start_matches('\u{feff}'),
            "index,value\n0,\"\"\"wxid_bob\"\"\"\n1,3\n2,true\n3,null\n"
        );
        write_csv_file(&out, &json!([])).unwrap();
        let text = std::fs::read_to_string(&out).unwrap();
        assert_eq!(text.trim_start_matches('\u{feff}'), "index,value\n");

        let nested = dir.join("nested.csv");
        let err = write_csv_file(&nested, &json!({ "rows": [] })).unwrap_err();
        assert_eq!(err.code, "runtime_error");
        assert!(err.message.contains("--format json"), "{}", err.message);
        assert!(!nested.exists());
    }

    #[test]
    fn a_zip_goes_to_a_zip_file_or_into_a_folder() {
        let zip = |out: &str| zip_target(Path::new(out), "chat.zip");
        assert_eq!(zip("out/a.zip").unwrap(), Path::new("out/a.zip"));
        assert_eq!(zip("out/A.ZIP").unwrap(), Path::new("out/A.ZIP"));
        assert_eq!(zip("out").unwrap(), Path::new("out/chat.zip"));
        assert_eq!(
            zip("out/folder/").unwrap(),
            Path::new("out/folder/chat.zip")
        );
    }

    #[test]
    fn a_zip_is_not_named_like_another_kind_of_file() {
        for out in [
            "chat.txt",
            "out/chat.html",
            "out/chat.json",
            "out/a.zip.txt",
        ] {
            let err = zip_target(Path::new(out), "chat.zip").unwrap_err();
            assert_eq!((err.code.as_str(), err.exit_code), ("invalid_arguments", 2));
        }
    }

    /// 备份写进已有的文件夹，不论文件夹叫什么名字，与写进不带扩展名的名字一样（#1134）。
    #[test]
    fn a_backup_goes_to_a_zip_file_or_into_a_folder() {
        let dir = weflow_native::fixture::TestDir::new("weflow-backup-target");
        let dotted = dir.join("backups.2025");
        std::fs::create_dir(&dotted).unwrap();
        let named = dir.join("old.zip");
        std::fs::create_dir(&named).unwrap();
        for (out, want) in [
            (dir.to_path_buf(), dir.join("b.zip")),
            (dotted.clone(), dotted.join("b.zip")),
            (named.clone(), named.join("b.zip")),
            (dir.join("new"), dir.join("new").join("b.zip")),
            (dir.join("a.zip"), dir.join("a.zip")),
            (dir.join("A.ZIP"), dir.join("A.ZIP")),
        ] {
            assert_eq!(backup_target(&out, "b.zip").unwrap(), want, "{out:?}");
        }
        for out in ["backup.txt", "out/backup.json", "out/b.zip.bak"] {
            let err = backup_target(&dir.join(out), "b.zip").unwrap_err();
            assert_eq!(
                (err.code.as_str(), err.exit_code),
                ("invalid_arguments", 2),
                "{out}"
            );
        }
    }
}
