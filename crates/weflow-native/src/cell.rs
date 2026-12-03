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

/// 一格中的文字；字节先还原 WCDB 的压缩，不是 UTF-8 时为十六进制。`NULL` 和数为 `None`。
pub(crate) fn opt_text_of(cell: ValueRef<'_>) -> Option<String> {
    match cell {
        ValueRef::Text(t) => Some(String::from_utf8_lossy(t).into_owned()),
        ValueRef::Blob(b) => Some(blob_to_string(b)),
        ValueRef::Null | ValueRef::Integer(_) | ValueRef::Real(_) => None,
    }
}

/// 一格中的文字（[`opt_text_of`]）；`NULL` 和数为空。
pub(crate) fn text_of(cell: ValueRef<'_>) -> String {
    opt_text_of(cell).unwrap_or_default()
}

/// 一格中的文字（[`text_of`]），数写成十进制。
fn text_or_number_of(cell: ValueRef<'_>) -> String {
    match cell {
        ValueRef::Integer(i) => i.to_string(),
        ValueRef::Real(f) => serde_json::Number::from_f64(f)
            .map(|n| n.to_string())
            .unwrap_or_default(),
        ValueRef::Null | ValueRef::Text(_) | ValueRef::Blob(_) => text_of(cell),
    }
}

/// 一格中的整数；其他值为 `None`。
pub(crate) fn int_of(cell: ValueRef<'_>) -> Option<i64> {
    match cell {
        ValueRef::Integer(i) => Some(i),
        ValueRef::Null | ValueRef::Real(_) | ValueRef::Text(_) | ValueRef::Blob(_) => None,
    }
}

/// 一格中的数：小数取整数部分（超出 `i64` 时为它的边界），文字读作它写的整数；其他内容为 `None`。
fn number_of(cell: ValueRef<'_>) -> Option<i64> {
    match cell {
        ValueRef::Integer(i) => Some(i),
        #[expect(
            clippy::cast_possible_truncation,
            reason = "浮点数转整数的 `as` 会饱和，正是要的转换"
        )]
        ValueRef::Real(f) => f.is_finite().then_some(f as i64),
        ValueRef::Text(t) => std::str::from_utf8(t).ok()?.trim().parse().ok(),
        ValueRef::Null | ValueRef::Blob(_) => None,
    }
}

/// `row` 的第 `column` 列的文字（[`text_of`]）；没有这一列时为空。
pub(crate) fn text_at(row: &Row<'_>, column: Option<usize>) -> rusqlite::Result<String> {
    column.map_or(Ok(String::new()), |c| Ok(text_of(row.get_ref(c)?)))
}

/// `row` 的第 `column` 列的文字（[`opt_text_of`]）；没有这一列时为 `None`。
pub(crate) fn opt_text_at(
    row: &Row<'_>,
    column: Option<usize>,
) -> rusqlite::Result<Option<String>> {
    column.map_or(Ok(None), |c| Ok(opt_text_of(row.get_ref(c)?)))
}

/// `row` 的第 `column` 列的文字，数写成十进制；没有这一列时为空。
pub(crate) fn text_or_number_at(row: &Row<'_>, column: Option<usize>) -> rusqlite::Result<String> {
    column.map_or(Ok(String::new()), |c| {
        Ok(text_or_number_of(row.get_ref(c)?))
    })
}

/// `row` 的第 `column` 列的整数（[`int_of`]）；没有这一列时为 `None`。
pub(crate) fn int_at(row: &Row<'_>, column: Option<usize>) -> rusqlite::Result<Option<i64>> {
    column.map_or(Ok(None), |c| Ok(int_of(row.get_ref(c)?)))
}

/// `row` 的第 `column` 列的数，小数取整数部分，文字读作它写的整数；没有这一列时为 `None`。
pub(crate) fn number_at(row: &Row<'_>, column: Option<usize>) -> rusqlite::Result<Option<i64>> {
    column.map_or(Ok(None), |c| Ok(number_of(row.get_ref(c)?)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 一行中各种存法的格：整数、小数、文字、字节、`NULL`，以及没有的列。
    #[test]
    fn a_cell_reads_by_how_it_is_stored() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        let sql = "select 7, -1.9, 1e30, 9e999, ' 12 ', '12a', '', x'3132', x'28b52ffd20021100006869', x'ff00', null";
        let mut stmt = conn.prepare(sql).unwrap();
        let columns = stmt.column_count();
        let mut rows = stmt.query([]).unwrap();
        let row = rows.next().unwrap().unwrap();
        let cells: Vec<Option<usize>> = (0..columns).map(Some).chain([None]).collect();
        let numbers: Vec<Option<i64>> = cells.iter().map(|c| number_at(row, *c).unwrap()).collect();
        assert_eq!(
            numbers,
            [
                Some(7),
                Some(-1),
                Some(i64::MAX),
                None,
                Some(12),
                None,
                None,
                None,
                None,
                None,
                None,
                None
            ]
        );
        let ints: Vec<Option<i64>> = cells.iter().map(|c| int_at(row, *c).unwrap()).collect();
        assert_eq!(ints[0], Some(7));
        assert!(ints[1..].iter().all(Option::is_none), "{ints:?}");
        let texts: Vec<Option<String>> = cells
            .iter()
            .map(|c| opt_text_at(row, *c).unwrap())
            .collect();
        let text = |s: &str| Some(s.to_string());
        assert_eq!(texts[..4], [None, None, None, None]);
        assert_eq!(
            texts[4..],
            [
                text(" 12 "),
                text("12a"),
                text(""),
                text("12"),
                text("hi"),
                text("ff00"),
                None,
                None
            ]
        );
        for (cell, text) in cells.iter().zip(&texts) {
            assert_eq!(
                text_at(row, *cell).unwrap(),
                text.clone().unwrap_or_default()
            );
        }
        let written: Vec<String> = cells
            .iter()
            .map(|c| text_or_number_at(row, *c).unwrap())
            .collect();
        assert_eq!(written[..4], ["7", "-1.9", "1e+30", ""]);
        assert_eq!(written[4..7], [" 12 ", "12a", ""]);
        assert_eq!(written[10..], ["", ""]);
    }
}
