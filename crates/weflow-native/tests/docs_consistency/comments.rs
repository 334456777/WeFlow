//! 代码注释的写法（#1311），规则见 Wiki「开发指南」的「注释与文档」一节：
//!
//! - 汉字旁的逗号、句号、冒号、分号和括号用全角；
//! - 不在两个汉字之间断行：rustdoc 和 JSDoc 把一段里相邻的两行连起来时插入一个空格，
//!   断在两个汉字之间，它们中间就多出一个空格；
//! - 一行不超过 120 列（汉字和全角标点算 2 列）；在前 120 列里找不到能断开的地方的行（如很长的网址）除外。
//!
//! 只报告，不自动改写。检查的文件类型与 weflow-trim-prose 的 `list_comments.py` 相同，跳过第三方和生成的文件；
//! 字符串里的文字（如 `help_zh.rs` 的中文帮助）不是注释，不检查。

mod syntax;

use std::process::Command;
use std::sync::OnceLock;

use regex::Regex;
use unicode_width::UnicodeWidthChar;

use crate::root;
use syntax::{Comment, Line, Syntax};

/// 不检查的文件：第三方的代码和生成的文件，与 `list_comments.py` 跳过的相同。
const SKIPPED: [&str; 5] = [
    "/vendor/",
    "contract.gen.ts",
    ".zh.html",
    ".en.html",
    "web/contract/",
];

/// 汉字，与 README 的逗号检查的范围相同。
const HAN: &str = r"[\u{4e00}-\u{9fff}]";

/// 一行最多的列数。
const COLUMNS: usize = 120;

/// 一个文件的各行和其中的注释。
struct Scanned {
    path: String,
    lines: Vec<String>,
    comments: Vec<Comment>,
}

impl Scanned {
    /// 第 `number` 行（从 1 起）的文字。
    fn line(&self, number: usize) -> &str {
        self.lines.get(number - 1).map_or("", String::as_str)
    }

    /// `文件:行: 原因: 那一行的内容`
    fn report(&self, number: usize, reason: &str) -> String {
        format!(
            "{}:{number}: {reason}: {}",
            self.path,
            self.line(number).trim()
        )
    }
}

/// 要检查注释的文件，按路径排序：受版本控制的，以及还没加入版本控制、也没有被忽略的。
fn scanned() -> &'static [Scanned] {
    static FILES: OnceLock<Vec<Scanned>> = OnceLock::new();
    FILES.get_or_init(|| {
        let out = Command::new("git")
            .args([
                "ls-files",
                "-z",
                "--cached",
                "--others",
                "--exclude-standard",
            ])
            .current_dir(root())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git ls-files failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let mut paths: Vec<String> = String::from_utf8(out.stdout)
            .unwrap()
            .split('\0')
            .filter(|p| !p.is_empty() && !SKIPPED.iter().any(|s| p.contains(s)))
            .map(str::to_string)
            .collect();
        paths.sort();
        paths.dedup();
        paths
            .into_iter()
            .filter_map(|path| {
                let syntax = Syntax::of(&path)?;
                let text = match std::fs::read_to_string(root().join(&path)) {
                    Ok(text) => text,
                    // 已从工作区删除、还没提交删除的文件
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
                    Err(e) => panic!("{path}: {e}"),
                };
                // 带 BOM 的 `.ps1`；Windows 上开着 `core.autocrlf` 检出的 CRLF
                let text = text
                    .strip_prefix('\u{feff}')
                    .unwrap_or(&text)
                    .replace("\r\n", "\n");
                Some(Scanned {
                    comments: syntax::comments(syntax, &text),
                    lines: text.lines().map(str::to_string).collect(),
                    path,
                })
            })
            .collect()
    })
}

/// 一段注释的各行，其中代码块（```` ``` ```` 之间）的行是 `None`：代码不按中文的写法检查。
fn prose_lines(comment: &Comment) -> Vec<Option<&Line>> {
    let mut fenced = false;
    comment
        .lines
        .iter()
        .map(|line| {
            if line.text.trim_start().starts_with("```") {
                fenced = !fenced;
                None
            } else {
                (!fenced).then_some(line)
            }
        })
        .collect()
}

/// 行内代码、链接的目标和网址换成一个不是汉字的字符：它们不按中文的写法检查。
fn prose(text: &str) -> String {
    static MASKS: OnceLock<[(Regex, &str); 3]> = OnceLock::new();
    let masks = MASKS.get_or_init(|| {
        [
            (Regex::new(r"``.*?``|`[^`]*`").unwrap(), "\u{1}"),
            (Regex::new(r"\]\([^)\s]*\)").unwrap(), "]"),
            (
                Regex::new(r"[a-z]+://[^\s，。；：、（）「」]*").unwrap(),
                "\u{1}",
            ),
        ]
    });
    masks.iter().fold(text.to_string(), |text, (re, with)| {
        re.replace_all(&text, *with).into_owned()
    })
}

/// 汉字旁的半角标点，按出现的顺序、不重复。逗号与 README 的检查相同，中间可以隔着右括号或左括号、
/// 强调标记或空格；其他的要紧挨着汉字，句号和冒号只看汉字之后（`1. 第一步`、`SAFETY: …` 不算）。
fn half_width(text: &str) -> String {
    static PATTERNS: OnceLock<[Regex; 4]> = OnceLock::new();
    let patterns = PATTERNS.get_or_init(|| {
        [
            Regex::new(&format!(r"{HAN}[)\]」”’*_ ]*,")).unwrap(),
            Regex::new(&format!(r",[(\[「“‘*_ ]*{HAN}")).unwrap(),
            Regex::new(&format!(r"{HAN}[.:;()]")).unwrap(),
            Regex::new(&format!(r"[;()]{HAN}")).unwrap(),
        ]
    });
    let mut found = String::new();
    for m in patterns.iter().flat_map(|p| p.find_iter(text)) {
        for c in m.as_str().chars().filter(|c| ",.:;()".contains(*c)) {
            if !found.contains(c) {
                found.push(c);
            }
        }
    }
    found
}

fn is_han(c: char) -> bool {
    ('\u{4e00}'..='\u{9fff}').contains(&c)
}

/// 前一行以汉字结尾、后一行以汉字开头。前一行是标题（`# 示例`）或以分节线开头的小标题（`==== 消息`）时不算：
/// 标题不与下一行连起来。
fn breaks_between_han(this: &str, next: &str) -> bool {
    let this = this.trim();
    let heading = this.starts_with("# ") || this.starts_with("===") || this.starts_with("---");
    !heading
        && this.chars().next_back().is_some_and(is_han)
        && next.trim_start().chars().next().is_some_and(is_han)
}

/// 显示宽度：汉字和全角标点算 2 列，制表符算 4 列。
fn width(text: &str) -> usize {
    text.chars().map(char_width).sum()
}

fn char_width(c: char) -> usize {
    if c == '\t' {
        4
    } else {
        c.width().unwrap_or(0)
    }
}

/// 超过 120 列、又能在前 120 列里断开的一行注释的宽度。只在空格处或中文标点之后断开，前一行要留下注释的文字；
/// 很长的网址这样断不开的行不算。
fn too_wide(source: &str, line: &Line) -> Option<usize> {
    let columns = width(source);
    if columns <= COLUMNS {
        return None;
    }
    let mut used = width(&source.chars().take(line.column).collect::<String>());
    let mut text_seen = false;
    for c in line.text.chars() {
        if used > COLUMNS {
            break;
        }
        if c == ' ' && text_seen {
            return Some(columns);
        }
        text_seen |= !c.is_whitespace();
        used += char_width(c);
        if used <= COLUMNS && "，。：；？！、）」』".contains(c) {
            return Some(columns);
        }
    }
    None
}

#[test]
fn punctuation_next_to_chinese_in_comments_is_full_width() {
    let mut problems = Vec::new();
    for file in scanned() {
        for comment in &file.comments {
            for line in prose_lines(comment).into_iter().flatten() {
                let found = half_width(&prose(&line.text));
                if !found.is_empty() {
                    let reason = format!("half-width `{found}` next to Chinese text");
                    problems.push(file.report(line.number, &reason));
                }
            }
        }
    }
    assert!(
        problems.is_empty(),
        "in comments, use the full-width ，。：；（） next to Chinese text (not fixed automatically):\n{}",
        problems.join("\n")
    );
}

#[test]
fn comments_do_not_break_lines_between_chinese_characters() {
    let mut problems = Vec::new();
    for file in scanned() {
        for comment in &file.comments {
            for pair in prose_lines(comment).windows(2) {
                if let [Some(this), Some(next)] = pair {
                    if breaks_between_han(&this.text, &next.text) {
                        problems.push(
                            file.report(this.number, "line break between two Chinese characters"),
                        );
                    }
                }
            }
        }
    }
    assert!(
        problems.is_empty(),
        "rustdoc and JSDoc join the lines of a comment with a space, so break a line at a space between Chinese \
         and English or after Chinese punctuation, not between two Chinese characters (not fixed automatically):\n{}",
        problems.join("\n")
    );
}

#[test]
fn comment_lines_fit_in_120_columns() {
    let mut problems = Vec::new();
    for file in scanned() {
        for line in file
            .comments
            .iter()
            .flat_map(|c| &c.lines)
            .filter(|l| l.whole)
        {
            if let Some(columns) = too_wide(file.line(line.number), line) {
                problems.push(file.report(line.number, &format!("{columns} columns")));
            }
        }
    }
    assert!(
        problems.is_empty(),
        "comment lines wider than {COLUMNS} columns, a Chinese character counting as 2; break them at a space \
         or after Chinese punctuation (not fixed automatically):\n{}",
        problems.join("\n")
    );
}

#[test]
fn half_width_punctuation_is_found_only_next_to_chinese() {
    assert_eq!(half_width("中文, 下一句"), ",");
    assert_eq!(half_width("（见 #12)后"), ")");
    assert_eq!(half_width("完成.下一步:"), ".:");
    assert_eq!(half_width("函数(参数)"), "()");
    assert_eq!(half_width("1. 第一步"), "");
    assert_eq!(half_width("SAFETY: 指针有效"), "");
    assert_eq!(half_width("用 import() 加载"), "");
    assert_eq!(half_width("English (and more), fine"), "");
    assert_eq!(
        half_width(&prose(
            "见 `a, 中` 和 [指南](https://x/开发指南#注释与文档)，以及 https://y/中,文"
        )),
        ""
    );
}

#[test]
fn line_breaks_are_checked_between_chinese_characters_only() {
    assert!(breaks_between_han(" 前一行的中文", " 后一行"));
    assert!(!breaks_between_han(" 前一行，", " 后一行"));
    assert!(!breaks_between_han(" 前一行的 `code`", " 后一行"));
    assert!(!breaks_between_han(" 前一行", " `code` 开头"));
    assert!(!breaks_between_han(" # 示例", " 正文"));
    assert!(!breaks_between_han(" ==================== 消息", " 正文"));
}

#[test]
fn only_lines_that_can_be_broken_are_too_wide() {
    let line = |text: &str, column: usize| Line {
        number: 1,
        text: text.to_string(),
        whole: true,
        column,
    };
    let prose = format!("/// {}", "中文，".repeat(30));
    assert_eq!(too_wide(&prose, &line(&prose[3..], 3)), Some(184));
    let english = format!("    // {}", "word ".repeat(30));
    assert!(too_wide(&english, &line(&english[6..], 6)).is_some());
    let url = format!("// https://example.com/{}", "a".repeat(120));
    assert_eq!(too_wide(&url, &line(&url[2..], 2)), None);
    assert_eq!(too_wide("// 短的一行", &line(" 短的一行", 2)), None);
}
