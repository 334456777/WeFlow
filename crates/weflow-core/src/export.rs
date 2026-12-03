//! 聊天记录以外的导出用到的表格和压缩包：SQL 或 Excel 格式的表格、列表页面、打包成 zip 的文件夹。

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};

use crate::contract::Footprint;
use crate::export_msg::sql_escape;
use crate::fs_atomic::{identity, is_one_of, Temporary};
use crate::locale::{self, Lang};

/// 把足迹（`export footprint`）排成时间线，用于 CSV 和 Excel（#315）。
///
/// 返回列名，以及每个私聊片段、每条 @ 账号所有者的消息各一行，从早到晚排列。`names` 按用户名给出会话和发送者的名字。
pub fn footprint_timeline(
    data: &Footprint,
    names: &std::collections::HashMap<String, String>,
) -> (Vec<&'static str>, Vec<Vec<Value>>) {
    let zh = locale::current() == Lang::Zh;
    let columns: [&'static str; 9] = if zh {
        [
            "时间",
            "类型",
            "会话",
            "发送者",
            "收到",
            "发出",
            "已回复",
            "内容",
            "会话 ID",
        ]
    } else {
        [
            "Time",
            "Kind",
            "Conversation",
            "Sender",
            "Received",
            "Sent",
            "Replied",
            "Content",
            "Conversation ID",
        ]
    };
    let name = |id: &str| {
        names
            .get(id)
            .filter(|n| !n.is_empty())
            .cloned()
            .unwrap_or_else(|| id.to_string())
    };
    let row = |values: [Value; 9]| -> Vec<Value> { values.into() };
    let mut rows: Vec<(i64, Vec<Value>)> = Vec::new();
    for s in &data.private_segments {
        let yes = match (zh, s.replied) {
            (true, true) => "是",
            (true, false) => "否",
            (false, true) => "yes",
            (false, false) => "no",
        };
        rows.push((
            s.start_ts,
            row([
                json!(format_timestamp(s.start_ts)),
                json!(if zh { "私聊" } else { "private chat" }),
                json!(name(&s.session_id)),
                json!(""),
                json!(s.incoming_count),
                json!(s.outgoing_count),
                json!(yes),
                json!(""),
                json!(s.session_id),
            ]),
        ));
    }
    for m in &data.mentions {
        // 群消息存储为 `<sender>:\n<text>`，这里去掉发送者的前缀
        let body = m
            .message_content
            .strip_prefix(&format!("{}:\n", m.sender_username))
            .unwrap_or(&m.message_content);
        rows.push((
            m.create_time,
            row([
                json!(format_timestamp(m.create_time)),
                json!(if zh { "@我" } else { "mention" }),
                json!(name(&m.session_id)),
                json!(name(&m.sender_username)),
                json!(""),
                json!(""),
                json!(""),
                json!(body),
                json!(m.session_id),
            ]),
        ));
    }
    rows.sort_by_key(|(at, _)| *at);
    (
        columns.to_vec(),
        rows.into_iter().map(|(_, row)| row).collect(),
    )
}

/// 把对象的列表（`export sessions`、`export contacts`）转成表格（#659）。
///
/// 列是各行的键，按第一次出现的顺序排列；一行没有某个键时，那一列为 `Null`。`list` 不是数组时没有列也没有行，
/// 数组中不是对象的元素跳过。
pub fn list_table(list: &Value) -> (Vec<String>, Vec<Vec<Value>>) {
    let objects: Vec<&serde_json::Map<String, Value>> = list
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .collect();
    let mut columns: Vec<String> = Vec::new();
    for object in &objects {
        for key in object.keys() {
            if !columns.contains(key) {
                columns.push(key.clone());
            }
        }
    }
    let rows = objects
        .iter()
        .map(|object| {
            columns
                .iter()
                .map(|column| object.get(column).cloned().unwrap_or(Value::Null))
                .collect()
        })
        .collect();
    (columns, rows)
}

/// 单元格的文字：字符串原样，`Null` 为空，其他值写成 JSON。
fn cell_text(value: &Value) -> std::borrow::Cow<'_, str> {
    match value {
        Value::String(text) => text.into(),
        Value::Null => "".into(),
        other => other.to_string().into(),
    }
}

/// 把列表写成 HTML 页面（见 [`crate::export_msg::ListPage`]）。
///
/// # Errors
///
/// 无法创建 `out` 所在的目录或写入文件时返回错误。
pub fn export_list_html(page: &crate::export_msg::ListPage<'_>, out: &Path) -> Result<()> {
    let mut html = Vec::new();
    page.write(&mut html)?;
    write_file(out, html)
}

/// 把表格以 SQLite 方言的 SQL 写到 `out`。
///
/// 文件先是 `CREATE TABLE`，每个表头一列，然后每行一条 `INSERT`。只含整数和布尔值的列为 `INTEGER`（布尔值写成
/// 1 或 0），只含数字和布尔值的列为 `REAL`，其他列为 `TEXT`；`Null` 写成 `NULL`。没有列的表格只写一行注释说明这一点。
///
/// # Errors
///
/// 无法创建 `out` 所在的目录或写入文件时返回错误。
pub fn export_table_sql(
    table: &str,
    headers: &[impl AsRef<str>],
    rows: &[Vec<Value>],
    out: &Path,
) -> Result<()> {
    write_file(out, table_sql(table, headers, rows))
}

fn table_sql(table: &str, headers: &[impl AsRef<str>], rows: &[Vec<Value>]) -> String {
    let quoted = |name: &str| format!("\"{}\"", name.replace('"', "\"\""));
    let table = quoted(table);
    if headers.is_empty() {
        return format!("-- {table}: nothing to export\n");
    }
    let types: Vec<SqlType> = (0..headers.len())
        .map(|column| SqlType::of(rows.iter().filter_map(|row| row.get(column))))
        .collect();
    let names: Vec<String> = headers.iter().map(|h| quoted(h.as_ref())).collect();
    let columns = names
        .iter()
        .zip(&types)
        .map(|(name, kind)| format!("\t{name} {}", kind.name()))
        .collect::<Vec<_>>()
        .join(",\n");
    let mut sql = format!("CREATE TABLE IF NOT EXISTS {table} (\n{columns}\n);\n\n");
    let names = names.join(", ");
    for row in rows {
        let values = row
            .iter()
            .zip(&types)
            .map(|(value, kind)| kind.literal(value))
            .collect::<Vec<_>>()
            .join(", ");
        sql.push_str(&format!(
            "INSERT INTO {table} ({names}) VALUES ({values});\n"
        ));
    }
    sql
}

/// [`table_sql`] 中一列的类型。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SqlType {
    Integer,
    Real,
    Text,
}

impl SqlType {
    /// 能容纳 `values` 中每一个值的类型；除了 `Null` 没有别的值时为 `Text`。
    fn of<'a>(values: impl Iterator<Item = &'a Value>) -> Self {
        let mut found = None;
        for value in values {
            match value {
                Value::Null => {}
                Value::Bool(_) => found = found.or(Some(Self::Integer)),
                Value::Number(n) if n.is_i64() || n.is_u64() => {
                    found = found.or(Some(Self::Integer));
                }
                Value::Number(_) => found = Some(Self::Real),
                _ => return Self::Text,
            }
        }
        found.unwrap_or(Self::Text)
    }

    fn name(self) -> &'static str {
        match self {
            Self::Integer => "INTEGER",
            Self::Real => "REAL",
            Self::Text => "TEXT",
        }
    }

    /// 把 `value` 写成这种类型的列中的字面量。
    fn literal(self, value: &Value) -> String {
        match (value, self) {
            (Value::Null, _) => "NULL".into(),
            (Value::Bool(yes), Self::Integer | Self::Real) => u8::from(*yes).to_string(),
            (Value::Number(n), Self::Integer | Self::Real) => n.to_string(),
            (other, _) => format!("'{}'", sql_escape(&cell_text(other))),
        }
    }
}

/// WeFlow 在工作簿的一个单元格里最多写入的字符数。Excel 的一个单元格最多容纳 32767 个字符，
/// 写入库遇到更长的字符串时报错，整个工作簿都会失败，所以更长的文字（例如转发的聊天记录的 XML）截断到这么多个字符。
pub(crate) const CELL_CHARS: usize = 32_000;

/// 写进工作簿单元格的 `text`：它的前 [`CELL_CHARS`] 个字符。
pub(crate) fn fit_cell(text: &str) -> std::borrow::Cow<'_, str> {
    match text.char_indices().nth(CELL_CHARS) {
        Some((end, _)) => std::borrow::Cow::Owned(text[..end].to_string()),
        None => std::borrow::Cow::Borrowed(text),
    }
}

/// `text` 是否完整地放得进工作簿的一个单元格（[`fit_cell`] 不截断它）。
pub(crate) fn fits_cell(text: &str) -> bool {
    text.char_indices().nth(CELL_CHARS).is_none()
}

/// 把表格写成工作表：先是加粗的表头，然后每行数据一行。返回文字放不进单元格、只写了开头的单元格数。
///
/// # Errors
///
/// 行数或列数超出工作表的上限，或者无法保存到 `out` 时返回错误。
pub fn export_table_excel(
    headers: &[impl AsRef<str>],
    rows: &[Vec<Value>],
    out: &Path,
) -> Result<usize> {
    let mut workbook = rust_xlsxwriter::Workbook::new();
    let worksheet = workbook.add_worksheet();
    let mut cut = 0usize;
    let bold = rust_xlsxwriter::Format::new().set_bold();
    for (col, header) in headers.iter().enumerate() {
        worksheet.write_string_with_format(0, u16::try_from(col)?, header.as_ref(), &bold)?;
    }
    for (r, row) in rows.iter().enumerate() {
        for (col, value) in row.iter().enumerate() {
            let (r, col) = (u32::try_from(r + 1)?, u16::try_from(col)?);
            let mut write = |text: &str| -> Result<()> {
                cut += usize::from(!fits_cell(text));
                worksheet.write_string(r, col, fit_cell(text))?;
                Ok(())
            };
            match value {
                Value::Number(n) => {
                    worksheet.write_number(r, col, n.as_f64().unwrap_or(0.0))?;
                }
                Value::String(s) => write(s)?,
                Value::Null => {}
                other => write(&other.to_string())?,
            }
        }
    }
    workbook.save(out)?;
    Ok(cut)
}

/// 按本机时区写成 `YYYY-MM-DD HH:MM:SS`，与桌面版一致；时间戳不是正数时为空。
fn format_timestamp(ts: i64) -> String {
    if ts <= 0 {
        String::new()
    } else {
        crate::message::time::format_timestamp(ts)
    }
}

/// 把 `content` 写到 `path`，需要时先创建所在的目录。
fn write_file(path: &Path, content: impl AsRef<[u8]>) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    }
    fs::write(path, content).with_context(|| format!("write {}", path.display()))
}

/// [`zip_folder`] 把 `dir` 打包成 zip 时 `path` 的条目名：`path` 相对 `dir` 的路径，在各平台上都用 `/` 连接各部分。
/// 不在 `dir` 下的路径用它的完整路径命名。
pub fn zip_entry_name(dir: &Path, path: &Path) -> String {
    path.strip_prefix(dir)
        .unwrap_or(path)
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// 把 `dir` 下的全部文件打包成 zip 文件 `out`（#342），条目名是相对 `dir`、以 `/` 分隔的路径；
/// 图片、视频等已经压缩过的文件不再压缩，原样存入。
///
/// zip 先以另一个名字写在 `out` 旁边，完成后才替换 `out`（`out` 是符号链接时替换链接本身）：打包失败时，
/// `out` 处原有的文件保持不变（#1583）。`out` 位于 `dir` 中时不收进 zip。
///
/// # Errors
///
/// `out` 是文件夹，无法读取 `dir`、读取其中的文件、写入 zip，或者无法用它替换 `out` 时返回错误。
pub fn zip_folder(dir: &Path, out: &Path) -> Result<()> {
    ensure!(!out.is_dir(), "{} is a folder", out.display());
    let files = files_to_zip(dir, out)?;
    let partial = Temporary::beside(out);
    // 报错中写要求的文件，而不是它旁边的临时文件
    let file =
        fs::File::create(partial.file()).with_context(|| format!("create {}", out.display()))?;
    write_zip(zip::ZipWriter::new(file), dir, &files)?;
    partial
        .replace()
        .with_context(|| format!("move the zip to {}", out.display()))
}

/// `dir` 下的全部文件，按路径排列，不包括 `out`（位于 `dir` 中时）。
fn files_to_zip(dir: &Path, out: &Path) -> Result<Vec<PathBuf>> {
    let excluded: Vec<PathBuf> = identity(out).into_iter().collect();
    let mut files = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(folder) = stack.pop() {
        for entry in fs::read_dir(&folder).with_context(|| format!("read {}", folder.display()))? {
            let path = entry?.path();
            if path.is_dir() {
                stack.push(path);
            } else if !is_one_of(&path, &excluded) {
                files.push(path);
            }
        }
    }
    files.sort();
    Ok(files)
}

/// 把 `dir` 下的 `files` 写进 `zip` 并完成它。
fn write_zip(mut zip: zip::ZipWriter<fs::File>, dir: &Path, files: &[PathBuf]) -> Result<()> {
    use std::io::Write;
    use zip::write::SimpleFileOptions;
    const STORED: &[&str] = &[
        "jpg", "jpeg", "png", "gif", "webp", "heic", "mp4", "mov", "mp3", "silk", "amr", "zip",
        "xlsx",
    ];
    for path in files {
        let name = zip_entry_name(dir, path);
        let stored = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| STORED.contains(&e.to_ascii_lowercase().as_str()));
        let options = SimpleFileOptions::default()
            .compression_method(if stored {
                zip::CompressionMethod::Stored
            } else {
                zip::CompressionMethod::Deflated
            })
            .large_file(
                fs::metadata(path)
                    .map(|m| m.len() >= u64::from(u32::MAX))
                    .unwrap_or(false),
            )
            // 文件自己的修改时间，按 zip 的保存方式写成本地时间（#1215）
            .last_modified_time(crate::zip_time::file_zip_time(path));
        zip.start_file(&name, options)
            .with_context(|| format!("zip {name}"))?;
        let mut file = fs::File::open(path).with_context(|| format!("open {}", path.display()))?;
        std::io::copy(&mut file, &mut zip).with_context(|| format!("zip {name}"))?;
    }
    zip.finish()?.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 单元格放得下的文字原样保留；更长的截断到前 [`CELL_CHARS`] 个字符，按字符而不是字节计数（#1136）。
    #[test]
    fn a_text_longer_than_a_cell_is_cut() {
        assert!(matches!(
            fit_cell("short"),
            std::borrow::Cow::Borrowed("short")
        ));
        let full = "字".repeat(CELL_CHARS);
        assert_eq!(fit_cell(&full), full.as_str());
        let long = format!("{full}多出来的");
        let cut = fit_cell(&long);
        assert_eq!(cut.chars().count(), CELL_CHARS);
        assert_eq!(cut, full.as_str());
        // 含这样的文字的表格仍能写出
        let dir = weflow_native::fixture::TestDir::new("weflow-table-long-cell");
        let out = dir.join("t.xlsx");
        let rows = [
            vec![Value::String(long.clone()), json!([long])],
            vec![Value::String(full.clone()), json!(1)],
        ];
        // 截断的单元格数：太长的文字和太长的 JSON
        assert_eq!(export_table_excel(&["a", "b"], &rows, &out).unwrap(), 2);
        assert!(out.is_file());
        assert!(fits_cell(&full) && !fits_cell(&long));
    }

    #[test]
    fn a_zip_entry_is_named_from_the_folder_with_slashes() {
        let dir = Path::new("out").join(".chat.zip.parts");
        let image = dir.join("media").join("chat").join("images").join("1.jpg");
        assert_eq!(zip_entry_name(&dir, &image), "media/chat/images/1.jpg");
        assert_eq!(zip_entry_name(&dir, &dir.join("chat.txt")), "chat.txt");
        assert_eq!(
            zip_entry_name(&dir, &dir.join("media").join("chat")),
            "media/chat"
        );
        // 不在文件夹下：用完整路径命名
        let elsewhere = Path::new("elsewhere").join("chat.txt");
        assert_eq!(zip_entry_name(&dir, &elsewhere), "elsewhere/chat.txt");
    }

    /// 不论电脑在哪个时区，打包进 zip 的文件都保留自己的时间，按 zip 的保存方式写成本地时间（#1215）。
    #[test]
    fn a_zipped_file_keeps_its_local_time() {
        use chrono::Timelike as _;
        let dir = weflow_native::fixture::TestDir::new("weflow-zip-time");
        let parts = dir.join("parts");
        fs::create_dir_all(parts.join("media")).unwrap();
        fs::write(parts.join("chat.txt"), "hi").unwrap();
        fs::write(parts.join("media").join("1.jpg"), [0xFF, 0xD8]).unwrap();
        let out = dir.join("chat.zip");
        zip_folder(&parts, &out).unwrap();
        let mut zip = zip::ZipArchive::new(fs::File::open(&out).unwrap()).unwrap();
        for (name, path) in [
            ("chat.txt", parts.join("chat.txt")),
            ("media/1.jpg", parts.join("media").join("1.jpg")),
        ] {
            let modified: chrono::DateTime<chrono::Local> =
                fs::metadata(&path).unwrap().modified().unwrap().into();
            let t = zip.by_name(name).unwrap().last_modified().unwrap();
            assert_eq!(
                (
                    u32::from(t.day()),
                    u32::from(t.hour()),
                    u32::from(t.minute())
                ),
                (
                    chrono::Datelike::day(&modified),
                    modified.hour(),
                    modified.minute()
                ),
                "{name}"
            );
        }
    }

    /// 文件夹 `dir` 里各条目的名字，按名字排列。
    fn names_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// 建一个打不开的文件 `path`：Windows 上由返回的文件独占打开，Unix 上是断开的符号链接。
    fn create_unopenable(path: &Path) -> Option<fs::File> {
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let held = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .share_mode(0)
                .open(path)
                .unwrap();
            Some(held)
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("missing", path).unwrap();
            None
        }
    }

    /// 打包到一半失败时，`out` 处没有只装了一部分文件的 zip：原来没有文件时仍然没有，原来的 zip 保持不变，
    /// 也不留下临时文件（#1583）。
    #[test]
    fn a_folder_that_cannot_be_packed_whole_leaves_the_zip_as_it_was() {
        let dir = weflow_native::fixture::TestDir::new("weflow-zip-failed");
        let parts = dir.join("parts");
        fs::create_dir(&parts).unwrap();
        // 按名字的先后打包：第一个文件已经写进 zip 之后，才发现第二个打不开
        fs::write(parts.join("1.txt"), "first").unwrap();
        let _held = create_unopenable(&parts.join("2.txt"));
        let out = dir.join("chat.zip");

        let err = zip_folder(&parts, &out).unwrap_err();
        assert!(format!("{err:#}").contains("2.txt"), "{err:#}");
        assert_eq!(names_in(&dir), ["parts"]);

        fs::write(&out, b"the zip of an earlier export").unwrap();
        zip_folder(&parts, &out).unwrap_err();
        assert_eq!(fs::read(&out).unwrap(), b"the zip of an earlier export");
        assert_eq!(names_in(&dir), ["chat.zip", "parts"]);
    }

    /// zip 写在被打包的文件夹里时，不把自己、自己的临时文件和要替换的旧 zip 收进去。
    #[test]
    fn a_zip_inside_the_folder_it_packs_does_not_contain_itself() {
        let dir = weflow_native::fixture::TestDir::new("weflow-zip-itself");
        fs::write(dir.join("chat.txt"), "hi").unwrap();
        fs::create_dir(dir.join("media")).unwrap();
        // 同名、在别的文件夹里的 zip 照样收进去
        fs::write(dir.join("media").join("chat.zip"), "another zip").unwrap();
        let out = dir.join("chat.zip");
        for _ in 0..2 {
            zip_folder(&dir, &out).unwrap();
            let zip = zip::ZipArchive::new(fs::File::open(&out).unwrap()).unwrap();
            let mut names: Vec<&str> = zip.file_names().collect();
            names.sort_unstable();
            assert_eq!(names, ["chat.txt", "media/chat.zip"]);
            assert_eq!(names_in(&dir), ["chat.txt", "chat.zip", "media"]);
        }
    }

    /// `out` 是文件夹时不打包，文件夹保持不变。
    #[test]
    fn a_folder_at_the_place_of_the_zip_is_refused() {
        let dir = weflow_native::fixture::TestDir::new("weflow-zip-folder");
        let parts = dir.join("parts");
        fs::create_dir(&parts).unwrap();
        fs::write(parts.join("1.txt"), "first").unwrap();
        let out = dir.join("chat.zip");
        fs::create_dir(&out).unwrap();
        let err = zip_folder(&parts, &out).unwrap_err();
        assert!(format!("{err:#}").contains("is a folder"), "{err:#}");
        assert!(out.is_dir());
        assert_eq!(names_in(&dir), ["chat.zip", "parts"]);
    }

    /// Windows 上，旧 zip 正被别人打开着或者是只读的，就不能替换：报告 `out` 的路径，旧 zip 保持不变，不留下临时文件。
    #[cfg(windows)]
    #[test]
    fn a_zip_that_cannot_be_replaced_is_left_as_it_was() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = weflow_native::fixture::TestDir::new("weflow-zip-busy");
        let parts = dir.join("parts");
        fs::create_dir(&parts).unwrap();
        fs::write(parts.join("1.txt"), "first").unwrap();
        let out = dir.join("chat.zip");
        fs::write(&out, b"earlier").unwrap();
        let refused = || {
            let err = zip_folder(&parts, &out).unwrap_err();
            assert!(format!("{err:#}").contains("chat.zip"), "{err:#}");
            assert!(!format!("{err:#}").contains(".tmp"), "{err:#}");
            assert_eq!(fs::read(&out).unwrap(), b"earlier");
            assert_eq!(names_in(&dir), ["chat.zip", "parts"]);
        };
        // 只允许别人读：别人既不能写它，也不能把它换掉
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&out)
            .unwrap();
        refused();
        drop(held);
        let writable = fs::metadata(&out).unwrap().permissions();
        let mut read_only = writable.clone();
        read_only.set_readonly(true);
        fs::set_permissions(&out, read_only).unwrap();
        refused();
        fs::set_permissions(&out, writable).unwrap();
        zip_folder(&parts, &out).unwrap();
        assert!(zip::ZipArchive::new(fs::File::open(&out).unwrap()).is_ok());
    }

    /// Unix 上，符号链接由 zip 替换，它指向的文件保持不变；只读的旧 zip 照样替换，因为改名只看文件夹的权限。
    #[cfg(unix)]
    #[test]
    fn a_link_or_a_read_only_zip_is_replaced() {
        use std::os::unix::fs::PermissionsExt;
        let dir = weflow_native::fixture::TestDir::new("weflow-zip-link");
        let parts = dir.join("parts");
        fs::create_dir(&parts).unwrap();
        fs::write(parts.join("1.txt"), "first").unwrap();
        let elsewhere = dir.join("elsewhere.zip");
        fs::write(&elsewhere, b"earlier").unwrap();
        let out = dir.join("chat.zip");
        std::os::unix::fs::symlink(&elsewhere, &out).unwrap();
        zip_folder(&parts, &out).unwrap();
        assert!(fs::symlink_metadata(&out).unwrap().is_file());
        assert_eq!(fs::read(&elsewhere).unwrap(), b"earlier");

        fs::write(&out, b"earlier").unwrap();
        fs::set_permissions(&out, fs::Permissions::from_mode(0o444)).unwrap();
        zip_folder(&parts, &out).unwrap();
        assert!(zip::ZipArchive::new(fs::File::open(&out).unwrap()).is_ok());
        assert_eq!(names_in(&dir), ["chat.zip", "elsewhere.zip", "parts"]);
    }

    #[test]
    fn the_footprint_timeline_has_a_row_per_segment_and_mention_oldest_first() {
        use weflow_native::report;
        let segment = |start, incoming, outgoing| report::FootprintSegment {
            username: "wxid_bob".into(),
            index: 1,
            start,
            end: start,
            exchange: report::Exchange {
                incoming,
                outgoing,
                ..report::Exchange::default()
            },
            first_local_id: 1,
        };
        let data = Footprint::from(report::Footprint {
            people: report::FootprintPeople::default(),
            private_sessions: Vec::new(),
            private_segments: vec![segment(1_700_000_300, 2, 0), segment(1_700_000_000, 1, 1)],
            mentions: vec![report::FootprintMention {
                room: "room@chatroom".into(),
                local_id: 1,
                create_time: 1_700_000_100,
                sender: "wxid_amy".into(),
                content: "wxid_amy:\n@me look".into(),
                source: String::new(),
            }],
            mention_groups: Vec::new(),
            diagnostics: report::FootprintDiagnostics::default(),
        });
        let names = std::collections::HashMap::from([
            ("wxid_bob".to_string(), "Bob".to_string()),
            ("room@chatroom".to_string(), "The room".to_string()),
        ]);
        let (columns, rows) = footprint_timeline(&data, &names);
        assert_eq!(columns.len(), 9);
        assert!(rows.iter().all(|r| r.len() == columns.len()));
        // 从早到晚：回复过的片段、@ 消息、较晚的片段
        let at: Vec<&str> = rows.iter().map(|r| r[8].as_str().unwrap()).collect();
        assert_eq!(at, ["wxid_bob", "room@chatroom", "wxid_bob"]);
        assert_eq!(
            (&rows[0][2], &rows[0][4], &rows[0][5]),
            (&json!("Bob"), &json!(1), &json!(1))
        );
        assert!(["是", "yes"].contains(&rows[0][6].as_str().unwrap()));
        assert!(["否", "no"].contains(&rows[2][6].as_str().unwrap()));
        // @ 消息：群名和发送者的名字（这里不知道发送者的名字，用用户名），以及去掉前缀的文字
        assert_eq!(
            (&rows[1][2], &rows[1][3], &rows[1][7]),
            (&json!("The room"), &json!("wxid_amy"), &json!("@me look"))
        );
        assert_eq!(rows[1][4], json!(""));
    }

    #[test]
    fn a_list_becomes_a_table_of_its_rows_keys() {
        let list = json!([
            { "username": "wxid_bob", "unread": 2 },
            { "username": "room@chatroom", "name": "The room" },
            "not an object",
        ]);
        let (columns, rows) = list_table(&list);
        // serde_json 的对象按键排序，开启 `preserve_order` 时按写入的顺序，所以按列名找位置
        let at = |name: &str| columns.iter().position(|c| c == name).unwrap();
        assert_eq!(columns.len(), 3);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0][at("username")], json!("wxid_bob"));
        assert_eq!(rows[0][at("unread")], json!(2));
        assert_eq!(rows[0][at("name")], Value::Null);
        assert_eq!(rows[1][at("name")], json!("The room"));
        assert_eq!(rows[1][at("unread")], Value::Null);
        for not_a_list in [json!({ "a": 1 }), json!("text"), json!([])] {
            assert_eq!(list_table(&not_a_list), (Vec::new(), Vec::new()));
        }
    }

    #[test]
    fn a_table_as_sql_types_its_columns_and_quotes_its_text() {
        let sql = table_sql(
            "the \"list\"",
            &["name", "count", "pinned", "ratio", "mixed", "empty"],
            &[
                vec![
                    json!("it's"),
                    json!(3),
                    json!(true),
                    json!(1),
                    json!(1),
                    Value::Null,
                ],
                vec![
                    Value::Null,
                    json!(4),
                    json!(false),
                    json!(0.5),
                    json!("x"),
                    Value::Null,
                ],
            ],
        );
        assert!(
            sql.starts_with("CREATE TABLE IF NOT EXISTS \"the \"\"list\"\"\" (\n"),
            "{sql}"
        );
        for column in [
            "\t\"name\" TEXT",
            "\t\"count\" INTEGER",
            "\t\"pinned\" INTEGER",
            "\t\"ratio\" REAL",
            "\t\"mixed\" TEXT",
            "\t\"empty\" TEXT",
        ] {
            assert!(sql.contains(column), "{column} in {sql}");
        }
        assert!(
            sql.contains("VALUES ('it''s', 3, 1, 1, '1', NULL);\n"),
            "{sql}"
        );
        assert!(
            sql.contains("VALUES (NULL, 4, 0, 0.5, 'x', NULL);\n"),
            "{sql}"
        );
        assert_eq!(
            table_sql("t", &[] as &[&str], &[]),
            "-- \"t\": nothing to export\n"
        );
    }

    #[test]
    fn format_timestamp_works() {
        let ts = 1700000000i64;
        let s = format_timestamp(ts);
        assert!(s.contains("2023"));
        assert!(s.contains(':'));
    }
}
