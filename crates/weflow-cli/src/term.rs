//! 终端：便于阅读的大小、对齐的列和是否的回答。颜色由 `weflow_core::colour` 处理。

use weflow_core::error::{AppError, AppResult};

/// 对一个是否的提问的回答。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reply {
    /// `y` 或 `yes`。
    Yes,
    /// 其他的文字，或者没有回答（输入已经结束）。
    No,
    /// 直接按 Enter。
    Enter,
}

impl Reply {
    /// 读到的一行 `answer`（读到结尾、一个字符也没有时为空字符串）表示的回答：不分大小写，前后的空白不算。
    fn of(answer: &str) -> Self {
        match answer.trim().to_ascii_lowercase().as_str() {
            "y" | "yes" => Self::Yes,
            // 空行才是按了 Enter，什么也没读到是输入已经结束
            "" if !answer.is_empty() => Self::Enter,
            _ => Self::No,
        }
    }
}

/// 能否向用户提问：stdin 和 stderr 都是终端时才能。
pub(crate) fn can_ask() -> bool {
    use std::io::IsTerminal;
    std::io::stdin().is_terminal() && std::io::stderr().is_terminal()
}

/// 在 stderr 上写出 `question`，从 stdin 读取回答：只有 `y` 或 `yes` 算同意，其他回答（包括直接按 Enter）都算不同意。
/// 读不到回答时返回运行时错误。
pub(crate) fn ask_yes(question: &str) -> AppResult<bool> {
    Ok(ask(question)? == Reply::Yes)
}

/// 在 stderr 上写出 `question`，从 stdin 读取回答。读不到回答时返回运行时错误。
pub(crate) fn ask(question: &str) -> AppResult<Reply> {
    ask_on(
        question,
        &mut std::io::stderr(),
        &mut std::io::stdin().lock(),
    )
}

/// [`ask`]：在 `out` 上写出 `question`，从 `answers` 读一行回答。
fn ask_on(
    question: &str,
    out: &mut impl std::io::Write,
    answers: &mut impl std::io::BufRead,
) -> AppResult<Reply> {
    let _ = out.write_all(question.as_bytes());
    let _ = out.flush();
    let mut answer = String::new();
    answers
        .read_line(&mut answer)
        .map_err(|e| AppError::runtime(format!("failed to read the answer: {e}")))?;
    Ok(Reply::of(&answer))
}

/// `1536` → `1.5 KB`：按 1024 进位，小于 10 时保留一位小数。
pub(crate) fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    #[expect(
        clippy::cast_precision_loss,
        reason = "最多显示到单位的十分之一，取最接近的 `f64` 不影响结果"
    )]
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else if value < 10.0 {
        format!("{value:.1} {}", UNITS[unit])
    } else {
        format!("{value:.0} {}", UNITS[unit])
    }
}

/// 把 `rows` 的单元格补齐成相隔两个空格的列（汉字等全角字符算两列宽），省去空的列。
/// 有几个值的单元格（每行一个，以 `\n` 分隔）占同样多的行，每行都从这一列的表头下方开始（#258）。
pub(crate) fn align_columns(rows: &[Vec<String>]) -> Vec<String> {
    use weflow_core::render::display_width;
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    let widths: Vec<usize> = (0..columns)
        .map(|i| {
            rows.iter()
                .filter_map(|r| r.get(i))
                .flat_map(|c| c.lines())
                .map(display_width)
                .max()
                .unwrap_or(0)
        })
        .collect();
    let mut out = Vec::new();
    for row in rows {
        let cells: Vec<Vec<&str>> = row.iter().map(|c| c.lines().collect()).collect();
        let height = cells.iter().map(Vec::len).max().unwrap_or(0).max(1);
        for line in 0..height {
            let text = cells
                .iter()
                .zip(&widths)
                .filter(|&(_, &w)| w > 0)
                .map(|(cell, &w)| {
                    let part = cell.get(line).copied().unwrap_or("");
                    format!("{part}{}", " ".repeat(w - display_width(part)))
                })
                .collect::<Vec<_>>()
                .join("  ");
            out.push(text.trim_end().to_string());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_y_or_yes_confirms_and_a_blank_line_is_told_apart() {
        for answer in ["y\n", "Y\n", "yes\r\n", " YES "] {
            assert_eq!(Reply::of(answer), Reply::Yes, "{answer:?}");
        }
        for answer in ["\n", "\r\n", "  \n"] {
            assert_eq!(Reply::of(answer), Reply::Enter, "{answer:?}");
        }
        for answer in ["", "n\n", "N", "no", "ye", "yy", "是"] {
            assert_eq!(Reply::of(answer), Reply::No, "{answer:?}");
        }
    }

    /// 提问写在一处、回答从另一处读一行：只有那一行是 `y` 或 `yes` 才算同意，没有回答（输入已经结束）算不同意，
    /// 读不了回答时报错。
    #[test]
    fn the_question_is_written_and_one_line_of_answer_read() {
        let ask = |input: &[u8]| {
            let mut out = Vec::new();
            let mut answers = input;
            let reply = ask_on("Remove them? ", &mut out, &mut answers).unwrap();
            (String::from_utf8(out).unwrap(), reply, answers.len())
        };
        assert_eq!(
            ask(b"y\nmore\n"),
            ("Remove them? ".to_string(), Reply::Yes, 5)
        );
        assert_eq!(ask(b"Yes\r\n").1, Reply::Yes);
        assert_eq!(ask(b"\n").1, Reply::Enter);
        for refused in [&b"no\ny\n"[..], b""] {
            assert_eq!(ask(refused).1, Reply::No, "{refused:?}");
        }

        /// 读取总是失败的输入。
        struct Broken;
        impl std::io::Read for Broken {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("the terminal went away"))
            }
        }
        let err = ask_on("?", &mut Vec::new(), &mut std::io::BufReader::new(Broken)).unwrap_err();
        assert_eq!(err.code, "runtime_error");
        assert!(
            err.message.contains("the terminal went away"),
            "{}",
            err.message
        );
    }

    #[test]
    fn sizes_are_readable() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(1023), "1023 B");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(85 << 20), "85 MB");
        assert_eq!(format_bytes((12 << 30) / 10), "1.2 GB");
    }

    #[test]
    fn columns_line_up_and_skip_empty_ones() {
        let rows = vec![
            vec![String::new(), "图片".to_string(), "1 KB".to_string()],
            vec![String::new(), "keys".to_string(), "20 MB".to_string()],
        ];
        assert_eq!(align_columns(&rows), ["图片  1 KB", "keys  20 MB"]);
    }

    #[test]
    fn a_cell_of_several_values_takes_a_line_each_under_its_column() {
        let row = |cells: &[&str]| cells.iter().map(|c| c.to_string()).collect::<Vec<_>>();
        let rows = vec![
            row(&["部分", "大小", "路径"]),
            row(&["网页版本", "3 MB", "/a/web/1\n/a/web/longer/2"]),
            row(&["图片", "1 KB", "/a/images"]),
        ];
        assert_eq!(
            align_columns(&rows),
            [
                "部分      大小  路径",
                "网页版本  3 MB  /a/web/1",
                "                /a/web/longer/2",
                "图片      1 KB  /a/images",
            ]
        );
    }
}
