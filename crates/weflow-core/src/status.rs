//! 在 stderr 上说明命令正在做什么的行：正在进行的事和它的结果（[`Pending`]，下面称为进行中的行），
//! 以及不会混进它里面的普通行（[`say`]）。
//!
//! 在终端上，进行中的行保持打开：先写出开头（`Downloading WebUI 0.3.0…`），其间后面可能显示倒计时，
//! 结果（`done`）写在同一行的末尾。在此之前输出的其他行会先结束这一行，结果之后写在重复开头的一行上。
//! 在其他地方（管道、日志），开头单独占一行，结果写在重复开头的另一行上，每一行都能单独读懂。
//! 带 `--json` 时这里什么也不输出：命令用事件报告。

use std::io::{IsTerminal, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use crate::colour::{Paint, Role, Stream};
use crate::render::display_width;

/// [`Pending`] 在终端末尾保持打开的那一行。
#[derive(Debug)]
struct Open {
    id: u64,
    head: String,
    /// 开头之后写过的列数（倒计时，以及盖住更长的旧倒计时的空格）
    after: usize,
}

/// 当前打开着的行。
static OPEN: Mutex<Option<Open>> = Mutex::new(None);
/// 下一个 [`Pending`] 的编号。
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// 在 stderr 上说明的一件正在进行的事，见模块文档。没有调用 [`finish`](Self::finish) 就丢弃时，只结束它的那一行。
#[derive(Debug)]
#[must_use = "the line ends when this is dropped"]
pub struct Pending {
    id: u64,
    head: String,
    shown: bool,
}

/// 开始显示进行中的行，开头为 `head`，如 `Downloading WebUI 0.3.0…`。
pub fn begin(head: impl Into<String>) -> Pending {
    let head = head.into();
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let shown = !crate::output::json_output();
    if shown {
        write_with(|open, terminal| begin_text(open, id, &head, terminal));
    }
    Pending { id, head, shown }
}

impl Pending {
    /// 在开头后面用灰色显示 `tail`（倒计时），替换上一个；只在终端上显示。
    pub fn tick(&self, tail: &str) {
        if !self.shown {
            return;
        }
        let shown = Paint::of(Stream::Stderr).paint(Role::Muted, tail);
        write_with(|open, terminal| {
            if terminal {
                tick_text(open, self.id, &self.head, &shown, display_width(tail))
            } else {
                String::new()
            }
        });
    }

    /// 用 `outcome`（如 `done`）结束这一行，按 `role` 显示。
    pub fn finish(mut self, outcome: &str, role: Role) {
        if !self.shown {
            return;
        }
        self.shown = false;
        let shown = Paint::of(Stream::Stderr).paint(role, outcome);
        write_with(|open, _| {
            finish_text(open, self.id, &self.head, &shown, display_width(outcome))
        });
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if !self.shown {
            return;
        }
        // 尽力而为：锁中毒时保持这一行不变
        let Ok(mut open) = OPEN.lock() else {
            return;
        };
        if open.as_ref().is_some_and(|line| line.id == self.id) {
            let _ = std::io::stderr().write_all(break_text(&mut open).as_bytes());
        }
    }
}

/// 结束打开着的进行中的行（如果有），让后面的内容从新的一行开始。
pub fn break_line() {
    write_with(|open, _| break_text(open));
}

/// 在 stderr 上把 `text` 输出为单独的一行（`text` 有几行就输出几行）。
pub fn say(text: &str) {
    write_with(|open, _| {
        let mut out = break_text(open);
        out.push_str(text);
        if !text.ends_with('\n') {
            out.push('\n');
        }
        out
    });
}

/// 在保证各行完整的锁内，把 `text` 根据打开的行生成的内容写到 stderr。
fn write_with(text: impl FnOnce(&mut Option<Open>, bool) -> String) {
    let terminal = std::io::stderr().is_terminal();
    let mut open = OPEN.lock().unwrap_or_else(|poisoned| {
        // 写到一半 panic 的线程最多留下一行不完整的内容
        poisoned.into_inner()
    });
    let out = text(&mut open, terminal);
    if !out.is_empty() {
        let mut err = std::io::stderr().lock();
        let _ = err.write_all(out.as_bytes());
        let _ = err.flush();
    }
}

/// 结束打开的行：只留下开头，因为后面的倒计时很快就会过时。
fn break_text(open: &mut Option<Open>) -> String {
    match open.take() {
        Some(line) if line.after > 0 => format!("\r{}{}\n", line.head, " ".repeat(line.after)),
        Some(_) => "\n".to_string(),
        None => String::new(),
    }
}

/// 开始显示进行中的行时要写的内容：先结束打开的行；在终端上让这一行保持打开，其他地方直接换行。
fn begin_text(open: &mut Option<Open>, id: u64, head: &str, terminal: bool) -> String {
    let mut out = break_text(open);
    out.push_str(head);
    if terminal {
        *open = Some(Open {
            id,
            head: head.to_string(),
            after: 0,
        });
    } else {
        out.push('\n');
    }
    out
}

/// 显示倒计时 `tail` 时要写的内容：回到行首重写开头和倒计时，用空格盖住更长的旧倒计时。
fn tick_text(open: &mut Option<Open>, id: u64, head: &str, tail: &str, width: usize) -> String {
    let (mut out, after) = match open.as_ref() {
        Some(line) if line.id == id => ("\r".to_string(), line.after),
        // 中间插进了别的行：在它下面重新开始这一行
        _ => (break_text(open), 0),
    };
    let blank = after.saturating_sub(width + 1);
    out.push_str(&format!("{head} {tail}{}", " ".repeat(blank)));
    *open = Some(Open {
        id,
        head: head.to_string(),
        after: after.max(width + 1),
    });
    out
}

/// 写出结果 `outcome` 时要写的内容：这一行还打开着时写在它的末尾，否则另起一行，重复开头再写结果。
fn finish_text(
    open: &mut Option<Open>,
    id: u64,
    head: &str,
    outcome: &str,
    width: usize,
) -> String {
    match open.as_ref() {
        Some(line) if line.id == id => {
            let blank = line.after.saturating_sub(width + 1);
            *open = None;
            format!("\r{head} {outcome}{}\n", " ".repeat(blank))
        }
        _ => {
            let mut out = break_text(open);
            out.push_str(&format!("{head} {outcome}\n"));
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 终端在 `writes` 之后显示的内容：`\r` 回到行首，之后的字符覆盖原来的内容。
    fn screen(writes: &[String]) -> Vec<String> {
        let mut lines = vec![String::new()];
        let mut column = 0;
        for c in writes.concat().chars() {
            let line = lines.last_mut().expect("one line at least");
            match c {
                '\n' => {
                    lines.push(String::new());
                    column = 0;
                }
                '\r' => column = 0,
                c => {
                    let mut chars: Vec<char> = line.chars().collect();
                    if column < chars.len() {
                        chars[column] = c;
                    } else {
                        chars.push(c);
                    }
                    *line = chars.into_iter().collect();
                    column += 1;
                }
            }
        }
        lines.iter().map(|l| l.trim_end().to_string()).collect()
    }

    #[test]
    fn on_a_terminal_the_outcome_ends_the_line_of_the_head() {
        let mut open = None;
        let writes = vec![
            begin_text(&mut open, 1, "Downloading…", true),
            tick_text(&mut open, 1, "Downloading…", "120 s left", 10),
            tick_text(&mut open, 1, "Downloading…", "9 s left", 8),
            finish_text(&mut open, 1, "Downloading…", "done", 4),
        ];
        assert_eq!(screen(&writes), ["Downloading… done", ""]);
        assert!(open.is_none());
    }

    #[test]
    fn a_line_in_between_ends_the_open_line_and_the_outcome_repeats_the_head() {
        let mut open = None;
        let writes = vec![
            begin_text(&mut open, 1, "Downloading…", true),
            break_text(&mut open),
            "GET /api 200\n".to_string(),
            finish_text(&mut open, 1, "Downloading…", "done", 4),
        ];
        assert_eq!(
            screen(&writes),
            ["Downloading…", "GET /api 200", "Downloading… done", ""]
        );
    }

    #[test]
    fn a_countdown_after_a_line_in_between_starts_again_below_it() {
        let mut open = None;
        let writes = vec![
            begin_text(&mut open, 1, "Waiting…", true),
            tick_text(&mut open, 1, "Waiting…", "120 s left", 10),
            // 离开这一行后倒计时就过时了：只留下开头
            break_text(&mut open),
            "a warning\n".to_string(),
            tick_text(&mut open, 1, "Waiting…", "5 s left", 8),
            finish_text(&mut open, 1, "Waiting…", "done", 4),
        ];
        assert_eq!(
            screen(&writes),
            ["Waiting…", "a warning", "Waiting… done", ""]
        );
    }

    #[test]
    fn elsewhere_each_line_reads_alone() {
        let mut open = None;
        let writes = [
            begin_text(&mut open, 1, "Downloading…", false),
            finish_text(&mut open, 1, "Downloading…", "done", 4),
        ];
        assert_eq!(writes.concat(), "Downloading…\nDownloading… done\n");
    }
}
