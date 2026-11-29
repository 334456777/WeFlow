//! 按文件类型找出源文件里的注释。字符串、正则表达式、heredoc 和 YAML 的块标量里的 `//`、`#`、`<!--`
//! 不是注释的开头；工作流里 `run:` 的块按 shell 脚本找注释。
//!
//! 这里只为检查注释的写法而分析，不是完整的词法分析器。认不出的少见写法（如 JSX 的文字里的引号），
//! 至多让那一行剩下的部分被当成代码。

use std::ops::Range;
use std::sync::OnceLock;

use regex::Regex;

/// 注释里的一行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// 行号，从 1 起
    pub number: usize,
    /// 去掉注释标记（`//`、`#`、块注释开头的 `*` 等）以后的文字
    pub text: String,
    /// 这一行除了这段注释只有空白
    pub whole: bool,
    /// `text` 从这一行的第几个字符开始，从 0 起
    pub column: usize,
}

/// 一段注释：一个块注释，或者连续几行用同一种标记的整行注释。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comment {
    /// 按顺序排列的各行
    pub lines: Vec<Line>,
}

/// 注释的写法，由文件名决定。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Syntax {
    /// Rust：`//`、`///`、`//!` 和可以嵌套的 `/* */`
    Rust,
    /// TypeScript 和 JavaScript：`//` 和 `/* */`
    Script,
    /// CSS：只有 `/* */`
    Css,
    /// HTML 和 SVG：`<!-- -->`，以及 `<script>`、`<style>` 里的注释
    Markup,
    /// Python：`#` 和文档字符串（docstring）
    Python,
    /// shell 脚本：词的开头的 `#`
    Shell,
    /// PowerShell：词的开头的 `#` 和 `<# #>`
    PowerShell,
    /// YAML：行首或空白之后的 `#`
    Yaml,
    /// TOML：字符串以外的 `#`
    Toml,
    /// Makefile：与 shell 相同，`define` 定义的变量的内容不算
    Make,
    /// `.gitignore` 和 `.gitattributes`：以 `#` 开头的行
    GitPatterns,
    /// `.npmrc`：以 `#` 或 `;` 开头的行
    Npmrc,
}

impl Syntax {
    /// `path`（以 `/` 分隔）的注释写法；不是要检查的文件类型时为 `None`。
    pub fn of(path: &str) -> Option<Self> {
        let name = path.rsplit('/').next()?;
        Some(match name {
            "Makefile" => Self::Make,
            ".gitignore" | ".gitattributes" => Self::GitPatterns,
            ".npmrc" => Self::Npmrc,
            _ => match name.rsplit_once('.')?.1 {
                "rs" => Self::Rust,
                "ts" | "tsx" | "js" | "mjs" => Self::Script,
                "css" => Self::Css,
                "html" | "svg" => Self::Markup,
                "py" => Self::Python,
                "sh" => Self::Shell,
                "ps1" => Self::PowerShell,
                "yml" | "yaml" => Self::Yaml,
                "toml" => Self::Toml,
                _ => return None,
            },
        })
    }
}

/// `text` 里的注释，按出现的顺序。`text` 的换行符是 `\n`。
pub fn comments(syntax: Syntax, text: &str) -> Vec<Comment> {
    let s = Source::new(text);
    let mut spans = Vec::new();
    let all = 0..s.len();
    match syntax {
        Syntax::Rust => rust(&s, &mut spans),
        Syntax::Script => {
            script(&s, all, false, &mut spans);
        }
        Syntax::Css => css(&s, all, &mut spans),
        Syntax::Markup => markup(&s, &mut spans),
        Syntax::Python => python(&s, &mut spans),
        Syntax::Shell => shell(&s, all, &mut spans),
        Syntax::PowerShell => powershell(&s, &mut spans),
        Syntax::Yaml => yaml(&s, &mut spans),
        Syntax::Toml => toml(&s, &mut spans),
        Syntax::Make => make(&s, &mut spans),
        Syntax::GitPatterns => whole_lines(&s, &["#"], &mut spans),
        Syntax::Npmrc => whole_lines(&s, &["#", ";"], &mut spans),
    }
    spans.sort_by_key(|span| span.open);
    assemble(&s, &spans)
}

/// 一个文件的文字，按字符编号，记下每一行开始的位置。
struct Source {
    chars: Vec<char>,
    starts: Vec<usize>,
}

impl Source {
    fn new(text: &str) -> Self {
        let chars: Vec<char> = text.chars().collect();
        let starts = std::iter::once(0)
            .chain(
                chars
                    .iter()
                    .enumerate()
                    .filter(|(_, c)| **c == '\n')
                    .map(|(i, _)| i + 1),
            )
            .collect();
        Self { chars, starts }
    }

    fn len(&self) -> usize {
        self.chars.len()
    }

    fn at(&self, i: usize) -> Option<char> {
        self.chars.get(i).copied()
    }

    fn starts_with(&self, i: usize, pattern: &str) -> bool {
        pattern
            .chars()
            .enumerate()
            .all(|(k, c)| self.at(i + k) == Some(c))
    }

    /// 从 `from` 起、在 `to` 之前第一次出现 `pattern` 的位置。
    fn find(&self, from: usize, to: usize, pattern: &str) -> Option<usize> {
        (from..to).find(|&j| self.starts_with(j, pattern))
    }

    /// 第 `i` 个字符所在的行，从 0 起。
    fn line_of(&self, i: usize) -> usize {
        self.starts.partition_point(|&start| start <= i) - 1
    }

    fn line_start(&self, i: usize) -> usize {
        self.starts[self.line_of(i)]
    }

    /// `i` 所在的行的换行符的位置；最后一行没有换行符时是文件的末尾。
    fn line_end(&self, i: usize) -> usize {
        self.chars[i..]
            .iter()
            .position(|&c| c == '\n')
            .map_or(self.len(), |p| i + p)
    }

    fn text(&self, range: Range<usize>) -> String {
        self.chars[range].iter().collect()
    }

    fn blank(&self, range: Range<usize>) -> bool {
        self.chars[range].iter().all(|c| c.is_whitespace())
    }
}

/// 一段注释在文件里的位置。
struct Span {
    /// 注释标记开始的位置，用来判断它前面同一行里有没有代码
    open: usize,
    /// 正文：开始标记之后、结束标记之前
    body: Range<usize>,
    /// 结束标记之后的位置
    close: usize,
    kind: Kind,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// 到行尾为止的注释，带着它的标记：连续几行用同一种标记的整行注释是同一段
    Line(&'static str),
    /// 块注释；`gutter` 时第二行起开头的 `*` 不算正文（`/** … */` 的写法）
    Block { gutter: bool },
}

/// 把各段注释的位置换成按行排列的文字，并把连续的整行注释合成一段。
fn assemble(s: &Source, spans: &[Span]) -> Vec<Comment> {
    let mut comments: Vec<Comment> = Vec::new();
    // 上一段还能接下去的整行注释：它的标记和最后一行的行号
    let mut open: Option<(&str, usize)> = None;
    for span in spans {
        let first = s.line_of(span.open);
        let before_blank = s.blank(s.starts[first]..span.open);
        match span.kind {
            Kind::Line(marker) => {
                let line = Line {
                    number: first + 1,
                    text: s.text(span.body.clone()),
                    whole: before_blank,
                    column: span.body.start - s.starts[first],
                };
                match (open, comments.last_mut()) {
                    (Some((m, last)), Some(comment))
                        if line.whole && m == marker && last == first =>
                    {
                        comment.lines.push(line);
                    }
                    _ => comments.push(Comment { lines: vec![line] }),
                }
                open = before_blank.then_some((marker, first + 1));
            }
            Kind::Block { gutter } => {
                let last = s.line_of(span.close.saturating_sub(1).max(span.open));
                let after_blank = s.blank(span.close..s.line_end(span.close));
                let lines = (first..=last)
                    .map(|l| {
                        let start = s.starts[l].max(span.body.start);
                        let end = s.line_end(s.starts[l]).min(span.body.end).max(start);
                        let mut text = s.text(start..end);
                        let mut column = start - s.starts[l];
                        if gutter && l > first {
                            let trimmed = text.trim_start();
                            let body = trimmed.strip_prefix('*').unwrap_or(trimmed).to_string();
                            column += text.chars().count() - body.chars().count();
                            text = body;
                        }
                        Line {
                            number: l + 1,
                            text,
                            whole: (l > first || before_blank) && (l < last || after_blank),
                            column,
                        }
                    })
                    .collect();
                comments.push(Comment { lines });
                open = None;
            }
        }
    }
    comments
}

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// 从 `open` 处的标记到行尾的注释：返回行尾的位置。
fn line_comment(s: &Source, open: usize, marker: &'static str, spans: &mut Vec<Span>) -> usize {
    let end = s.line_end(open);
    spans.push(Span {
        open,
        body: open + marker.chars().count()..end,
        close: end,
        kind: Kind::Line(marker),
    });
    end
}

/// 从 `open` 处的 `opener` 到 `closer` 的块注释，最远到 `to`：返回它之后的位置。`nested` 时里面的 `opener`
/// 要再配一个 `closer`（Rust 的写法）。
fn block_comment(
    s: &Source,
    open: usize,
    (opener, closer): (&str, &str),
    nested: bool,
    to: usize,
    spans: &mut Vec<Span>,
) -> usize {
    let mut depth = 1;
    let mut j = open + opener.len();
    let (end, close) = loop {
        if j >= to {
            break (to, to);
        }
        if s.starts_with(j, closer) {
            depth -= 1;
            if depth == 0 {
                break (j, j + closer.len());
            }
            j += closer.len();
        } else if nested && s.starts_with(j, opener) {
            depth += 1;
            j += opener.len();
        } else {
            j += 1;
        }
    };
    // `/**` 和 `/*!` 是文档注释，第三个字符也是标记
    let mut start = open + opener.len();
    if opener == "/*" && matches!(s.at(start), Some('*' | '!')) && start < end {
        start += 1;
    }
    spans.push(Span {
        open,
        body: start..end,
        close,
        kind: Kind::Block {
            gutter: opener == "/*",
        },
    });
    close
}

/// 从 `j` 开始的、以 `quote` 结尾的字符串的正文，反斜杠转义下一个字符，可以跨行：返回它之后的位置。
fn quoted(s: &Source, mut j: usize, quote: char, to: usize) -> usize {
    while j < to {
        match s.chars[j] {
            '\\' => j += 2,
            c if c == quote => return j + 1,
            _ => j += 1,
        }
    }
    to
}

/// 同 [`quoted`]，但字符串不能跨行：到了行尾还没结束时停在换行符上。
fn quoted_line(s: &Source, mut j: usize, quote: char, to: usize) -> usize {
    while j < to {
        match s.chars[j] {
            '\\' => j += 2,
            '\n' => return j,
            c if c == quote => return j + 1,
            _ => j += 1,
        }
    }
    to
}

/// 从 `j` 开始、以 `quote` 结尾、没有转义的字符串：返回它之后的位置。`twice` 时连写两个 `quote` 表示它本身
/// （YAML 和 PowerShell 的单引号字符串）。
fn verbatim(s: &Source, mut j: usize, quote: char, twice: bool, to: usize) -> usize {
    while j < to {
        if s.chars[j] == quote {
            if twice && s.at(j + 1) == Some(quote) {
                j += 2;
                continue;
            }
            return j + 1;
        }
        j += 1;
    }
    to
}

fn rust(s: &Source, spans: &mut Vec<Span>) {
    let mut i = 0;
    while i < s.len() {
        let c = s.chars[i];
        i = if s.starts_with(i, "//") {
            // `///` 和 `//!` 是文档注释，`////` 起是普通注释
            let marker = if s.starts_with(i, "///") && !s.starts_with(i, "////") {
                "///"
            } else if s.starts_with(i, "//!") {
                "//!"
            } else {
                "//"
            };
            line_comment(s, i, marker, spans)
        } else if s.starts_with(i, "/*") {
            block_comment(s, i, ("/*", "*/"), true, s.len(), spans)
        } else if c == '"' {
            quoted(s, i + 1, '"', s.len())
        } else if c == '\'' {
            char_or_lifetime(s, i)
        } else if let Some(end) = raw_string(s, i) {
            end
        } else {
            i + 1
        };
    }
}

/// `i` 处的 `'` 开始的字符字面量（`'a'`、`'\''`、`'\u{1F600}'`）之后的位置；生命周期和标签（`'a`、`'static`）
/// 只跳过 `'`。
fn char_or_lifetime(s: &Source, i: usize) -> usize {
    match (s.at(i + 1), s.at(i + 2)) {
        (Some('\\'), _) => {
            let end = (i + 3..s.len())
                .find(|&j| matches!(s.chars[j], '\'' | '\n'))
                .unwrap_or(s.len());
            end + 1
        }
        (Some(_), Some('\'')) => i + 3,
        _ => i + 1,
    }
}

/// `i` 处开始的原始字符串（`r"…"`、`r#"…"#`、`br"…"`、`cr"…"`）之后的位置；不是原始字符串时为 `None`。
fn raw_string(s: &Source, i: usize) -> Option<usize> {
    if i > 0 && is_ident(s.chars[i - 1]) {
        return None;
    }
    let r = match s.at(i)? {
        'r' => i,
        'b' | 'c' if s.at(i + 1) == Some('r') => i + 1,
        _ => return None,
    };
    let hashes = s.chars[r + 1..].iter().take_while(|&&c| c == '#').count();
    let quote = r + 1 + hashes;
    if s.at(quote) != Some('"') {
        return None;
    }
    let closer: String = std::iter::once('"')
        .chain(std::iter::repeat_n('#', hashes))
        .collect();
    Some(
        s.find(quote + 1, s.len(), &closer)
            .map_or(s.len(), |p| p + closer.len()),
    )
}

/// TypeScript 和 JavaScript 的代码，从 `range` 的开头起。`in_template` 时这是模板字符串里的 `${…}`：
/// 遇到不配对的 `}` 时返回它之后的位置。
fn script(s: &Source, range: Range<usize>, in_template: bool, spans: &mut Vec<Span>) -> usize {
    let to = range.end;
    let mut i = range.start;
    let mut depth = 0usize;
    // 上一个不是空白的字符的位置，和以它结尾的词：判断 `/` 是除号还是正则表达式的开头
    let mut prev: Option<usize> = None;
    let mut word = String::new();
    while i < to {
        let c = s.chars[i];
        if s.starts_with(i, "//") {
            i = line_comment(s, i, "//", spans);
            continue;
        }
        if s.starts_with(i, "/*") {
            i = block_comment(s, i, ("/*", "*/"), false, to, spans);
            continue;
        }
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        let start = i;
        i = match c {
            '"' | '\'' => quoted_line(s, i + 1, c, to),
            '`' => template(s, i + 1, to, spans),
            '/' if regex_may_start(s, prev, &word) => regex(s, i + 1, to),
            '{' => {
                depth += 1;
                i + 1
            }
            '}' if depth == 0 && in_template => return i + 1,
            '}' => {
                depth = depth.saturating_sub(1);
                i + 1
            }
            _ => i + 1,
        };
        if is_ident(c) {
            if start == 0 || !is_ident(s.chars[start - 1]) {
                word.clear();
            }
            word.push(c);
        } else {
            word.clear();
        }
        prev = Some(start);
    }
    to
}

/// `/` 前面是这样的字符或词时，它开始一个正则表达式；`)`、`]`、标识符和数字之后是除号。`<` 之后不算，
/// 那是 JSX 的结束标签（`</p>`）。
fn regex_may_start(s: &Source, prev: Option<usize>, word: &str) -> bool {
    let Some(p) = prev else { return true };
    match s.chars[p] {
        c if is_ident(c) => matches!(
            word,
            "return"
                | "typeof"
                | "case"
                | "do"
                | "else"
                | "in"
                | "of"
                | "new"
                | "delete"
                | "void"
                | "throw"
                | "instanceof"
                | "yield"
                | "await"
        ),
        // 箭头函数的 `=>`
        '>' => p > 0 && s.chars[p - 1] == '=',
        c => "(,=:[!&|?{};+-*%~^".contains(c),
    }
}

/// 正则表达式字面量 `/…/flags` 的正文从 `j` 开始：返回它之后的位置。到行尾也没有结束的 `/` 时，
/// 它不是正则表达式，返回 `j`，按除号接着分析。
fn regex(s: &Source, j: usize, to: usize) -> usize {
    let mut k = j;
    let mut class = false;
    while k < to {
        match s.chars[k] {
            '\\' => k += 2,
            '\n' => return j,
            '[' => {
                class = true;
                k += 1;
            }
            ']' => {
                class = false;
                k += 1;
            }
            '/' if !class => {
                k += 1;
                while k < to && is_ident(s.chars[k]) {
                    k += 1;
                }
                return k;
            }
            _ => k += 1,
        }
    }
    j
}

/// 模板字符串的正文从 `j` 开始，`${…}` 里是代码：返回结束的反引号之后的位置。
fn template(s: &Source, mut j: usize, to: usize, spans: &mut Vec<Span>) -> usize {
    while j < to {
        match s.chars[j] {
            '\\' => j += 2,
            '`' => return j + 1,
            '$' if s.at(j + 1) == Some('{') => j = script(s, j + 2..to, true, spans),
            _ => j += 1,
        }
    }
    to
}

fn css(s: &Source, range: Range<usize>, spans: &mut Vec<Span>) {
    let to = range.end;
    let mut i = range.start;
    while i < to {
        let c = s.chars[i];
        i = if s.starts_with(i, "/*") {
            block_comment(s, i, ("/*", "*/"), false, to, spans)
        } else if c == '"' || c == '\'' {
            quoted_line(s, i + 1, c, to)
        } else {
            i + 1
        };
    }
}

/// HTML 和 SVG：标签外的 `<!-- -->`；`<script>` 的内容按 JavaScript（JSON 数据不算），`<style>` 的按 CSS。
fn markup(s: &Source, spans: &mut Vec<Span>) {
    let mut i = 0;
    while i < s.len() {
        i = if s.starts_with(i, "<!--") {
            block_comment(s, i, ("<!--", "-->"), false, s.len(), spans)
        } else if let Some((tag, content)) = element(s, i, "script") {
            if !s.text(tag).contains("json") {
                script(s, content.clone(), false, spans);
            }
            content.end
        } else if let Some((_, content)) = element(s, i, "style") {
            css(s, content.clone(), spans);
            content.end
        } else {
            i + 1
        };
    }
}

/// `i` 处是 `<name …>` 时，它的开始标签和内容（到 `</name` 之前）的位置。
fn element(s: &Source, i: usize, name: &str) -> Option<(Range<usize>, Range<usize>)> {
    if !s.starts_with(i, &format!("<{name}")) {
        return None;
    }
    let after = s.at(i + 1 + name.len())?;
    if after != '>' && !after.is_whitespace() {
        return None;
    }
    let content = s.find(i, s.len(), ">")? + 1;
    let end = s
        .find(content, s.len(), &format!("</{name}"))
        .unwrap_or(s.len());
    Some((i..content, content..end))
}

/// Python：`#` 注释，以及单独成为一条语句的字符串（文档字符串）。
fn python(s: &Source, spans: &mut Vec<Span>) {
    let mut i = shebang(s);
    let mut depth = 0usize;
    while i < s.len() {
        let c = s.chars[i];
        if c == '#' {
            i = line_comment(s, i, "#", spans);
            continue;
        }
        if let Some((quote_at, quote, triple)) = python_string(s, i) {
            let opener = if triple { 3 } else { 1 };
            let (body_end, end) = python_string_end(s, quote_at + opener, quote, triple);
            let rest = s.text(end..s.line_end(end));
            let rest = rest.trim_start();
            let line_start = s.line_start(i);
            let continued = line_start >= 2 && s.chars[line_start - 2] == '\\';
            if depth == 0
                && s.blank(line_start..i)
                && !continued
                && (rest.is_empty() || rest.starts_with('#'))
            {
                spans.push(Span {
                    open: i,
                    body: quote_at + opener..body_end,
                    close: end,
                    kind: Kind::Block { gutter: false },
                });
            }
            i = end;
            continue;
        }
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            _ => {}
        }
        i += 1;
    }
}

/// `i` 处开始的字符串字面量（可以带 `r`、`b`、`f` 等前缀）：引号的位置、引号和它是不是三引号。
fn python_string(s: &Source, i: usize) -> Option<(usize, char, bool)> {
    if i > 0 && is_ident(s.chars[i - 1]) && !matches!(s.chars[i], '"' | '\'') {
        return None;
    }
    let prefix = s.chars[i..]
        .iter()
        .take(2)
        .take_while(|c| "rRbBuUfF".contains(**c))
        .count();
    let quote_at = i + prefix;
    let quote = s.at(quote_at).filter(|c| matches!(c, '"' | '\''))?;
    let triple = s.at(quote_at + 1) == Some(quote) && s.at(quote_at + 2) == Some(quote);
    Some((quote_at, quote, triple))
}

/// 正文从 `j` 开始的字符串：正文结束的位置和结束的引号之后的位置。单引号的字符串到行尾为止。
fn python_string_end(s: &Source, mut j: usize, quote: char, triple: bool) -> (usize, usize) {
    while j < s.len() {
        match s.chars[j] {
            '\\' => j += 2,
            '\n' if !triple => return (j, j),
            c if c == quote
                && (!triple || (s.at(j + 1) == Some(quote) && s.at(j + 2) == Some(quote))) =>
            {
                let width = if triple { 3 } else { 1 };
                return (j, j + width);
            }
            _ => j += 1,
        }
    }
    (s.len(), s.len())
}

/// 文件开头的 `#!` 一行（shebang）之后的位置；没有这一行时为 0。它不是注释。
fn shebang(s: &Source) -> usize {
    if s.starts_with(0, "#!") {
        s.line_end(0)
    } else {
        0
    }
}

/// `#` 在词的开头时开始注释：在行首、空白或这些字符之后。
fn word_start(s: &Source, i: usize, separators: &str) -> bool {
    i == 0 || {
        let prev = s.chars[i - 1];
        prev.is_whitespace() || separators.contains(prev)
    }
}

/// shell 脚本：词的开头的 `#` 是注释；引号里、命令替换的 `$( )` 里和 heredoc 的内容不算。
fn shell(s: &Source, range: Range<usize>, spans: &mut Vec<Span>) {
    let to = range.end;
    let mut i = range.start.max(shebang(s));
    // 这一行里开始、下一行起是内容的 heredoc 的结束词
    let mut heredocs: Vec<String> = Vec::new();
    while i < to {
        let c = s.chars[i];
        i = match c {
            '\n' => {
                let mut j = i + 1;
                for end in heredocs.drain(..) {
                    while j < to {
                        let line_end = s.line_end(j).min(to);
                        let line = s.text(j..line_end);
                        j = (line_end + 1).min(to);
                        if line.trim() == end {
                            break;
                        }
                    }
                }
                j
            }
            '\\' => i + 2,
            '\'' => shell_single(s, i + 1, to, spans),
            '"' => shell_double(s, i + 1, to),
            '`' => quoted(s, i + 1, '`', to),
            '$' if s.at(i + 1) == Some('\'') => quoted(s, i + 2, '\'', to),
            '#' if word_start(s, i, ";&|()") => line_comment(s, i, "#", spans),
            '<' if s.starts_with(i, "<<")
                && !s.starts_with(i, "<<<")
                && (i == 0 || s.chars[i - 1] != '<') =>
            {
                let (end, next) = heredoc_end(s, i + 2, to);
                heredocs.extend(end);
                next
            }
            _ => i + 1,
        };
    }
}

/// `<<` 之后的 heredoc 的结束词（`EOF`、`'EOF'`、`"EOF"`、`-EOF`）和它之后的位置；不像结束词时为 `None`。
fn heredoc_end(s: &Source, mut j: usize, to: usize) -> (Option<String>, usize) {
    if s.at(j) == Some('-') {
        j += 1;
    }
    while j < to && matches!(s.chars[j], ' ' | '\t') {
        j += 1;
    }
    if let Some(quote) = s.at(j).filter(|c| matches!(c, '\'' | '"')) {
        let end = verbatim(s, j + 1, quote, false, to);
        return (Some(s.text(j + 1..end.saturating_sub(1).max(j + 1))), end);
    }
    if s.at(j) == Some('\\') {
        j += 1;
    }
    let word_end = (j..to).find(|&k| !is_ident(s.chars[k])).unwrap_or(to);
    let word = s.text(j..word_end);
    // 结束词以字母或下划线开头；`$(( a << 2 ))` 这样的移位不是 heredoc
    let is_word = word.starts_with(|c: char| c.is_alphabetic() || c == '_');
    (is_word.then_some(word), word_end.max(j))
}

/// shell 单引号字符串的正文从 `j` 开始：返回它之后的位置。跨行的单引号字符串多是交给 jq、awk 这类程序的代码，
/// 其中以 `#` 开头的行是那个程序的注释。
fn shell_single(s: &Source, j: usize, to: usize, spans: &mut Vec<Span>) -> usize {
    let close = s.find(j, to, "'").unwrap_or(to);
    for &start in s.starts.iter().skip(s.line_of(j) + 1) {
        if start >= close {
            break;
        }
        let end = s.line_end(start).min(close);
        let first = (start..end).find(|&k| !s.chars[k].is_whitespace());
        if let Some(open) = first.filter(|&k| s.chars[k] == '#') {
            spans.push(Span {
                open,
                body: open + 1..end,
                close: end,
                kind: Kind::Line("#"),
            });
        }
    }
    (close + 1).min(to)
}

/// shell 双引号字符串的正文从 `j` 开始，其中的 `$( )` 里可以再有引号：返回它之后的位置。
fn shell_double(s: &Source, mut j: usize, to: usize) -> usize {
    while j < to {
        match s.chars[j] {
            '\\' => j += 2,
            '"' => return j + 1,
            '`' => j = quoted(s, j + 1, '`', to),
            '$' if s.at(j + 1) == Some('(') => j = shell_substitution(s, j + 2, to),
            _ => j += 1,
        }
    }
    to
}

/// 命令替换 `$( … )` 的内容从 `j` 开始：返回配对的 `)` 之后的位置。
fn shell_substitution(s: &Source, mut j: usize, to: usize) -> usize {
    let mut depth = 1;
    while j < to {
        match s.chars[j] {
            '\\' => j += 2,
            '\'' => j = verbatim(s, j + 1, '\'', false, to),
            '"' => j = shell_double(s, j + 1, to),
            '(' => {
                depth += 1;
                j += 1;
            }
            ')' => {
                depth -= 1;
                j += 1;
                if depth == 0 {
                    return j;
                }
            }
            _ => j += 1,
        }
    }
    to
}

fn powershell(s: &Source, spans: &mut Vec<Span>) {
    let mut i = 0;
    while i < s.len() {
        let c = s.chars[i];
        i = match c {
            '<' if s.at(i + 1) == Some('#') => {
                block_comment(s, i, ("<#", "#>"), false, s.len(), spans)
            }
            '#' if word_start(s, i, ";&|(){}") => line_comment(s, i, "#", spans),
            '@' if matches!(s.at(i + 1), Some('\'' | '"')) && s.blank(i + 2..s.line_end(i)) => {
                here_string(s, i)
            }
            '\'' => verbatim(s, i + 1, '\'', true, s.len()),
            '"' => powershell_double(s, i + 1),
            '`' => i + 2,
            _ => i + 1,
        };
    }
}

/// `i` 处的 `@'` 或 `@"` 开始的 here-string：返回行首的 `'@` 或 `"@` 之后的位置。
fn here_string(s: &Source, i: usize) -> usize {
    let closer = format!("{}@", s.chars[i + 1]);
    let first = s.line_of(i) + 1;
    s.starts
        .get(first..)
        .unwrap_or_default()
        .iter()
        .find(|&&start| s.starts_with(start, &closer))
        .map_or(s.len(), |&start| start + 2)
}

/// PowerShell 双引号字符串的正文从 `j` 开始，反引号转义下一个字符，`""` 表示一个引号。
fn powershell_double(s: &Source, mut j: usize) -> usize {
    while j < s.len() {
        match s.chars[j] {
            '`' => j += 2,
            '"' if s.at(j + 1) == Some('"') => j += 2,
            '"' => return j + 1,
            _ => j += 1,
        }
    }
    s.len()
}

/// YAML：行首或空白之后的 `#` 是注释；引号里和块标量（`|`、`>`）里的不算，`run:` 的块按 shell 脚本。
fn yaml(s: &Source, spans: &mut Vec<Span>) {
    let mut i = 0;
    while i < s.len() {
        let c = s.chars[i];
        i = match c {
            '\n' => {
                let next = i + 1;
                match block_scalar(&s.text(s.line_start(i)..i)) {
                    Some((parent, run)) => {
                        let end = block_end(s, next, parent);
                        if run {
                            shell(s, next..end, spans);
                        }
                        end
                    }
                    None => next,
                }
            }
            '#' if i == 0 || s.chars[i - 1].is_whitespace() => line_comment(s, i, "#", spans),
            '"' if scalar_start(s, i) => quoted(s, i + 1, '"', s.len()),
            '\'' if scalar_start(s, i) => verbatim(s, i + 1, '\'', true, s.len()),
            _ => i + 1,
        };
    }
}

/// 以块标量的标记结尾的一行（`key: |`、`- >-`、`run: |`）：块的内容要比哪一列缩进得更多，以及它是不是 `run:`。
fn block_scalar(line: &str) -> Option<(usize, bool)> {
    static HEADER: OnceLock<Regex> = OnceLock::new();
    let header = HEADER.get_or_init(|| {
        Regex::new(r#"^(\s*(?:-\s+)*)(?:([^\s#'"][^#'"]*?):\s+)?[|>][-+0-9]*\s*(?:#.*)?$"#).unwrap()
    });
    let c = header.captures(line)?;
    Some(match c.get(2) {
        Some(key) => (key.start(), key.as_str() == "run"),
        None => (c[1].rfind('-').unwrap_or(0), false),
    })
}

/// 块标量的内容从 `j` 开始：空行和缩进超过 `parent` 列的行；返回其后第一行开始的位置。
fn block_end(s: &Source, mut j: usize, parent: usize) -> usize {
    while j < s.len() {
        let end = s.line_end(j);
        let line = s.text(j..end);
        let indent = line.chars().take_while(|c| *c == ' ').count();
        if !line.trim().is_empty() && indent <= parent {
            return j;
        }
        j = end + 1;
    }
    s.len()
}

/// `i` 处的引号在一个标量的开头：同一行里它前面只有空白，或者是 `:`、`-`、`[`、`{`、`,`、`?`。
/// `if: x == 'a'` 这样写在纯量中间的引号只是普通的字符。
fn scalar_start(s: &Source, i: usize) -> bool {
    let start = s.line_start(i);
    s.chars[start..i]
        .iter()
        .rev()
        .find(|c| !c.is_whitespace())
        .is_none_or(|c| ":-[{,?".contains(*c))
}

fn toml(s: &Source, spans: &mut Vec<Span>) {
    let mut i = 0;
    while i < s.len() {
        let c = s.chars[i];
        i = if c == '#' {
            line_comment(s, i, "#", spans)
        } else if s.starts_with(i, "\"\"\"") {
            toml_multiline(s, i + 3)
        } else if s.starts_with(i, "'''") {
            s.find(i + 3, s.len(), "'''").map_or(s.len(), |p| p + 3)
        } else if c == '"' {
            quoted_line(s, i + 1, '"', s.len())
        } else if c == '\'' {
            verbatim(s, i + 1, '\'', false, s.line_end(i))
        } else {
            i + 1
        };
    }
}

/// TOML 的 `"""` 字符串的正文从 `j` 开始：返回结束的 `"""` 之后的位置。
fn toml_multiline(s: &Source, mut j: usize) -> usize {
    while j < s.len() {
        if s.chars[j] == '\\' {
            j += 2;
        } else if s.starts_with(j, "\"\"\"") {
            return j + 3;
        } else {
            j += 1;
        }
    }
    s.len()
}

/// Makefile：逐行按 shell 脚本找注释，引号不跨行（`make` 不按引号读规则以外的行）；
/// `define` 到 `endef` 之间是变量的内容（如帮助的文字），跳过。
fn make(s: &Source, spans: &mut Vec<Span>) {
    let mut defining = false;
    for &start in &s.starts {
        let end = s.line_end(start);
        let line = s.text(start..end);
        if defining {
            defining = line.trim() != "endef";
        } else if line.starts_with("define ") {
            defining = true;
        } else {
            shell(s, start..end, spans);
        }
    }
}

/// 第一个不是空白的字符是 `markers` 之一的行是注释，其余的行不含注释。
fn whole_lines(s: &Source, markers: &[&'static str], spans: &mut Vec<Span>) {
    for &start in &s.starts {
        let end = s.line_end(start);
        let Some(first) = (start..end).find(|&j| !s.chars[j].is_whitespace()) else {
            continue;
        };
        if let Some(&marker) = markers.iter().find(|m| s.starts_with(first, m)) {
            line_comment(s, first, marker, spans);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 每段注释的文字：各行去掉首尾的空白，用空格连起来。
    fn found(syntax: Syntax, text: &str) -> Vec<String> {
        comments(syntax, text)
            .iter()
            .map(|c| {
                let lines: Vec<&str> = c.lines.iter().map(|l| l.text.trim()).collect();
                lines.join(" ").trim().to_string()
            })
            .collect()
    }

    #[test]
    fn rust_strings_chars_and_lifetimes_are_not_comments() {
        let text = r##"let a = "https://x"; // 一
let b = r#"// 不是"#;
let c = '"'; let d: &'static str = "/* 也不是 */";
/// 文档，
/// 第二行
// 普通
/* 外 /* 里 */ 外 */
"##;
        assert_eq!(
            found(Syntax::Rust, text),
            ["一", "文档， 第二行", "普通", "外 /* 里 */ 外"]
        );
    }

    #[test]
    fn script_strings_templates_and_regexes_are_not_comments() {
        let text = "const a = 'http://x'; // 一\n\
                    const b = `${'//'} // 不是 `;\n\
                    const c = /\\/\\//.test(s); /* 二 */\n\
                    return <p>{t('x')}</p>; // 三\n";
        assert_eq!(found(Syntax::Script, text), ["一", "二", "三"]);
    }

    #[test]
    fn markup_comments_and_the_comments_of_embedded_code() {
        let text = "<!-- 一 -->\n<a href=\"https://x\">//</a>\n<style>/* 二 */ a {}</style>\n\
                    <script>// 三\n</script>\n<script type=\"application/json\">{\"a\": \"// 不是\"}</script>\n";
        assert_eq!(found(Syntax::Markup, text), ["一", "二", "三"]);
    }

    #[test]
    fn yaml_strings_and_block_scalars_are_not_comments_but_run_scripts_have_them() {
        let text = "on:\n  inputs:\n    commits:\n      description: \"写成 名字=提交，如 #424前=c054035f^\"\n\
                    # 一\nsteps:\n  - run: |\n      echo \"# 不是\" # 二\n      # 三\n\
                    \x20 - with:\n      path: |\n        # 不是\n      # 四\n";
        assert_eq!(found(Syntax::Yaml, text), ["一", "二", "三", "四"]);
    }

    #[test]
    fn shell_quotes_expansions_and_heredocs_are_not_comments() {
        let text =
            "#!/usr/bin/env bash\n# 一\necho \"a # b\" ${x#y} $# # 二\ncat <<'EOF'\n# 不是\nEOF\n\
                    jq '\n  # 三\n  .a' <<< \"$x\"\n";
        assert_eq!(found(Syntax::Shell, text), ["一", "二", "三"]);
    }

    #[test]
    fn python_docstrings_are_comments_but_string_arguments_are_not() {
        let text = "#!/usr/bin/env python3\n\"\"\"模块的说明\n第二行\n\"\"\"\nx = f(\n    \"\"\"不是\"\"\",\n)\n\
                    def g():\n    \"\"\"函数的说明\"\"\"  # 一\n    return '# 不是'\n";
        assert_eq!(
            found(Syntax::Python, text),
            ["模块的说明 第二行", "函数的说明", "一"]
        );
    }

    #[test]
    fn powershell_block_comments_but_not_here_strings() {
        let text = "<#\n.SYNOPSIS\n一\n#>\n$a = 'it''s # 不是' # 二\n$b = @'\n# 不是\n'@\n";
        assert_eq!(found(Syntax::PowerShell, text), [".SYNOPSIS 一", "二"]);
    }

    #[test]
    fn toml_makefile_and_pattern_files() {
        let toml = "a = \"# 不是\" # 一\nb = '''\n# 不是\n'''\n";
        assert_eq!(found(Syntax::Toml, toml), ["一"]);
        let make = "# 一\ndefine HELP\n# 不是\nendef\nall:\n\t@printf \"a # b\" # 二\n";
        assert_eq!(found(Syntax::Make, make), ["一", "二"]);
        assert_eq!(found(Syntax::GitPatterns, "# 一\na#b\n"), ["一"]);
        assert_eq!(found(Syntax::Npmrc, "; 一\n# 二\nkey=a#b\n"), ["一", "二"]);
    }

    #[test]
    fn consecutive_whole_line_comments_with_the_same_marker_are_one_comment() {
        let text = "/// 一\n/// 二\n// 三\nlet x = 1; // 四\n// 五\n\n// 六\n";
        let shape: Vec<Vec<(usize, bool)>> = comments(Syntax::Rust, text)
            .iter()
            .map(|c| c.lines.iter().map(|l| (l.number, l.whole)).collect())
            .collect();
        assert_eq!(
            shape,
            [
                vec![(1, true), (2, true)],
                vec![(3, true)],
                vec![(4, false)],
                vec![(5, true)],
                vec![(7, true)]
            ]
        );
    }

    #[test]
    fn block_comments_drop_the_gutter() {
        let lines: Vec<(String, usize)> = comments(Syntax::Script, "/**\n * 一\n * 二\n */\n")[0]
            .lines
            .iter()
            .map(|l| (l.text.clone(), l.column))
            .collect();
        let expected = [("", 3), (" 一", 2), (" 二", 2), ("", 1)].map(|(t, c)| (t.to_string(), c));
        assert_eq!(lines, expected);
    }
}
