//! 把查询结果中的一格读成 Rust 的值，供各领域按列名把行读成结构体。
//!
//! 名字以 `_of` 结尾的读一格；以 `_at` 结尾的读一行的某一列，结果没有这一列时当作没有。

use rusqlite::types::ValueRef;
use rusqlite::Row;

use crate::db::blob_to_string;

/// 名为 `name` 的列在列名为 `names` 的结果中的位置；结果没有这一列时为 `None`。
pub(crate) fn position(names: &[&str], name: &str) -> Option<usize> {
    names.iter().position(|n| *n == name)
}

/// 一格中的文字；字节先还原 WCDB 的压缩，不是 UTF-8 时为十六进制。`NULL` 和数为空。
pub(crate) fn text_of(cell: ValueRef<'_>) -> String {
    match cell {
        ValueRef::Text(t) => String::from_utf8_lossy(t).into_owned(),
        ValueRef::Blob(b) => blob_to_string(b),
        ValueRef::Null | ValueRef::Integer(_) | ValueRef::Real(_) => String::new(),
    }
}

/// 一格中的整数；其他值为 `None`。
pub(crate) fn int_of(cell: ValueRef<'_>) -> Option<i64> {
    match cell {
        ValueRef::Integer(i) => Some(i),
        ValueRef::Null | ValueRef::Real(_) | ValueRef::Text(_) | ValueRef::Blob(_) => None,
    }
}

/// `row` 的第 `column` 列的文字（[`text_of`]）；没有这一列时为空。
pub(crate) fn text_at(row: &Row<'_>, column: Option<usize>) -> rusqlite::Result<String> {
    column.map_or(Ok(String::new()), |c| Ok(text_of(row.get_ref(c)?)))
}

/// `row` 的第 `column` 列的整数（[`int_of`]）；没有这一列时为 `None`。
pub(crate) fn int_at(row: &Row<'_>, column: Option<usize>) -> rusqlite::Result<Option<i64>> {
    column.map_or(Ok(None), |c| Ok(int_of(row.get_ref(c)?)))
}
