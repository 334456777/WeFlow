//! 视图的绘制工具：一次运行的 [`Style`]、带颜色的文字片段、适合终端宽度的行、表格、卡片、条形图和其中的数字。

use chrono::{DateTime, Local};
use weflow_core::colour::{Paint, Role, Stream};
use weflow_core::locale::Lang;
use weflow_core::render::display_width;

/// stdout 不是终端、`COLUMNS` 也没有给出时，视图的行宽（列数）。
const DEFAULT_WIDTH: usize = 100;
/// 视图的最小行宽，不论终端报告的宽度有多窄。
const MIN_WIDTH: usize = 40;
/// 表格的两列之间、卡片的标签和值之间相隔的列数。
const GAP: usize = 2;
/// 表格把一列文字压缩到的最小宽度，再窄就让这一行超出行宽。
const MIN_COLUMN: usize = 8;
/// 截断的文字末尾加上的符号。
const ELLIPSIS: &str = "…";

/// 画条形图和分隔线所用的字符。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Glyphs {
    /// 方块字符和框线字符。
    Unicode,
    /// 只用 ASCII（`--ascii`），用于没有其他字符的字体。
    Ascii,
}

impl Glyphs {
    /// 条形图中填满的一格。
    fn full(self) -> &'static str {
        match self {
            Self::Unicode => "█",
            Self::Ascii => "#",
        }
    }

    /// 条形图中空的一格。
    fn empty(self) -> &'static str {
        match self {
            Self::Unicode => "░",
            Self::Ascii => ".",
        }
    }

    /// 水平分隔线的一段。
    pub(crate) fn rule(self) -> &'static str {
        match self {
            Self::Unicode => "─",
            Self::Ascii => "-",
        }
    }

    /// 行首表示这一行从属于上一行的符号（如回复下面的引用）。
    pub(crate) fn branch(self) -> &'static str {
        match self {
            Self::Unicode => "└ ",
            Self::Ascii => "> ",
        }
    }

    /// 迷你图（sparkline）的各级高度，从低到高。
    fn levels(self) -> [&'static str; 8] {
        match self {
            Self::Unicode => ["▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"],
            Self::Ascii => ["_", ".", "-", "~", "=", "+", "*", "#"],
        }
    }
}

/// 一次运行中视图的绘制方式：颜色、字符、宽度、语言，以及计算「今天」所依据的时间。
#[derive(Clone, Copy, Debug)]
pub(crate) struct Style {
    /// stdout 的颜色，视图的各行写到这里。
    pub(crate) paint: Paint,
    /// stderr 的颜色，视图的附注写到这里。
    pub(crate) note_paint: Paint,
    /// 条形图和分隔线的字符。
    pub(crate) glyphs: Glyphs,
    /// 一行最多占的列数。
    pub(crate) width: usize,
    /// 文字的语言。
    pub(crate) lang: Lang,
    /// 现在的时间，据此判断「今天」和「昨天」。
    pub(crate) now: DateTime<Local>,
}

impl Style {
    /// 这次运行的样式：两个输出流的颜色、终端的宽度、运行的语言和现在的时间。
    pub(crate) fn of_run(glyphs: Glyphs) -> Self {
        Self {
            paint: Paint::of(Stream::Stdout),
            note_paint: Paint::of(Stream::Stderr),
            glyphs,
            width: terminal_width(),
            lang: weflow_core::locale::current(),
            now: Local::now(),
        }
    }

    /// 按样式的语言取 `en` 或 `zh`。
    pub(crate) fn tr(&self, en: &'static str, zh: &'static str) -> &'static str {
        match self.lang {
            Lang::En => en,
            Lang::Zh => zh,
        }
    }

    /// 带单位的计数：`123,456 条`、`1 message`、`2 messages`。
    pub(crate) fn count(&self, n: i64, one: &str, many: &str, zh_unit: &str) -> String {
        match self.lang {
            Lang::Zh => format!("{} {zh_unit}", digits(n)),
            Lang::En => format!("{} {}", digits(n), if n == 1 { one } else { many }),
        }
    }

    /// 名字和所说内容之间的符号：中文为 `：`，英文为 `: `。
    pub(crate) fn colon(&self) -> &'static str {
        self.tr(": ", "：")
    }
}

/// stdout 是终端时为终端的列数，否则为 `COLUMNS`，都没有时为 [`DEFAULT_WIDTH`]；至少为 [`MIN_WIDTH`]。
fn terminal_width() -> usize {
    terminal_size::terminal_size_of(std::io::stdout())
        .map(|(w, _)| usize::from(w.0))
        .or_else(|| std::env::var("COLUMNS").ok()?.trim().parse().ok())
        .unwrap_or(DEFAULT_WIDTH)
        .max(MIN_WIDTH)
}

/// 一行中的一段文字，以及显示它所用的角色（`None` 表示终端自己的颜色）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Span {
    text: String,
    role: Option<Role>,
}

/// 依次显示的几段文字：一行，或表格的一个单元格。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Text {
    spans: Vec<Span>,
}

impl Text {
    /// 用终端自己的颜色显示的文字。
    pub(crate) fn plain(text: impl Into<String>) -> Self {
        Self::default().then(text)
    }

    /// 按 `role` 显示的文字。
    pub(crate) fn styled(role: Role, text: impl Into<String>) -> Self {
        Self::default().then_as(role, text)
    }

    /// 在后面接上用终端自己的颜色显示的 `text`。
    pub(crate) fn then(mut self, text: impl Into<String>) -> Self {
        self.push(None, text.into());
        self
    }

    /// 在后面接上按 `role` 显示的 `text`。
    pub(crate) fn then_as(mut self, role: Role, text: impl Into<String>) -> Self {
        self.push(Some(role), text.into());
        self
    }

    /// 在后面接上 `other`。
    pub(crate) fn append(mut self, other: Text) -> Self {
        for span in other.spans {
            self.push(span.role, span.text);
        }
        self
    }

    /// 加上一段文字：空的不加，角色与上一段相同时并入上一段。
    fn push(&mut self, role: Option<Role>, text: String) {
        if text.is_empty() {
            return;
        }
        match self.spans.last_mut() {
            Some(last) if last.role == role => last.text.push_str(&text),
            _ => self.spans.push(Span { text, role }),
        }
    }

    /// 是否没有可显示的内容。
    pub(crate) fn is_empty(&self) -> bool {
        self.spans.is_empty()
    }

    /// 占的列数。
    pub(crate) fn width(&self) -> usize {
        self.spans.iter().map(|s| display_width(&s.text)).sum()
    }

    /// 不带颜色的文字。
    #[cfg(test)]
    pub(crate) fn plain_text(&self) -> String {
        self.spans.iter().map(|s| s.text.as_str()).collect()
    }

    /// 前 `width` 列；截掉了内容时以 `…` 结尾。
    pub(crate) fn cut(&self, width: usize) -> Text {
        if self.width() <= width {
            return self.clone();
        }
        let room = width.saturating_sub(display_width(ELLIPSIS));
        let mut out = Text::default();
        let mut used = 0;
        'spans: for span in &self.spans {
            let mut piece = String::new();
            for c in span.text.chars() {
                let w = display_width(c.encode_utf8(&mut [0; 4]));
                if used + w > room {
                    out.push(span.role, piece);
                    break 'spans;
                }
                used += w;
                piece.push(c);
            }
            out.push(span.role, piece);
        }
        if width > 0 {
            out.push(Some(Role::Muted), ELLIPSIS.to_string());
        }
        out
    }

    /// 用 `paint` 的颜色写出的文字。
    pub(crate) fn show(&self, paint: Paint) -> String {
        self.spans
            .iter()
            .map(|s| match s.role {
                Some(role) => paint.paint(role, &s.text),
                None => s.text.clone(),
            })
            .collect()
    }
}

/// 消息的文字：开头方括号里的种类（`[图片]`、`[链接]`，聊天窗口用它标示不是文字的消息）显示为柔和的青绿色，
/// 其余原样显示。
pub(crate) fn with_kind(words: &str) -> Text {
    if words.starts_with('[') {
        if let Some(end) = words.find(']') {
            let (kind, rest) = words.split_at(end + 1);
            return Text::styled(Role::Accent, kind).then(rest);
        }
    }
    Text::plain(words)
}

/// 把 `text` 写成一行：换行和制表符换成空格，连续的空格合成一个，去掉首尾的空白；
/// 去掉控制字符，终端不显示它们，但它们会计入宽度（如由 `DEL` 组成的名字）。
pub(crate) fn one_line(text: &str) -> String {
    text.split_whitespace()
        .map(|word| word.chars().filter(|c| !c.is_control()).collect::<String>())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// 把 `text` 折成每行不超过 `width` 列的几行：保留原有的换行；长的行在词之间断开，
/// 任意两个汉字等全角字符之间都可以断；比一行还长的词在到达行尾处断开；制表符换成空格，去掉其他控制字符。
pub(crate) fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let text: String = text
        .chars()
        .filter_map(|c| match c {
            '\t' => Some(' '),
            '\n' => Some('\n'),
            c if c.is_control() => None,
            c => Some(c),
        })
        .collect();
    let mut lines = Vec::new();
    for paragraph in text.lines() {
        let mut line = String::new();
        let mut used = 0;
        for word in words(paragraph.trim_end()) {
            let w = display_width(word);
            if used + w > width && used > 0 {
                lines.push(line.trim_end().to_string());
                line.clear();
                used = 0;
                if word.trim().is_empty() {
                    continue;
                }
            }
            if w > width {
                for c in word.chars() {
                    let cw = display_width(c.encode_utf8(&mut [0; 4]));
                    if used + cw > width && used > 0 {
                        lines.push(std::mem::take(&mut line));
                        used = 0;
                    }
                    line.push(c);
                    used += cw;
                }
                continue;
            }
            line.push_str(word);
            used += w;
        }
        lines.push(line.trim_end().to_string());
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

/// `text` 中的词：连续的非空白窄字符为一个词，每个宽字符单独为一个词，每段连续的空白也是一个词。
fn words(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut kind = None;
    for (i, c) in text.char_indices() {
        let this = if c.is_whitespace() {
            0
        } else if display_width(c.encode_utf8(&mut [0; 4])) > 1 {
            2
        } else {
            1
        };
        if kind.is_some() && (kind != Some(this) || this == 2) {
            out.push(&text[start..i]);
            start = i;
        }
        kind = Some(this);
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

/// 加上千位分隔符：`123456` → `123,456`。
pub(crate) fn digits(n: i64) -> String {
    let text = n.unsigned_abs().to_string();
    let mut out = String::with_capacity(text.len() + text.len() / 3 + 1);
    if n < 0 {
        out.push('-');
    }
    for (i, c) in text.chars().enumerate() {
        if i > 0 && (text.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// `part` 占 `whole` 的份额，以 `of` 为满份（`of` 为 100 时即百分数），四舍五入；`part` 或 `whole` 不为正时为 0。
fn share(part: i64, whole: i64, of: i64) -> i64 {
    if whole <= 0 || part <= 0 {
        return 0;
    }
    let scaled =
        (i128::from(part) * i128::from(of) * 2 + i128::from(whole)) / (2 * i128::from(whole));
    i64::try_from(scaled).unwrap_or(of)
}

/// `part` 占 `whole` 的整数百分比：`41%`。
pub(crate) fn percent(part: i64, whole: i64) -> String {
    format!("{}%", share(part, whole, 100))
}

/// 共 `cells` 格的条形图，按 `part` 占 `whole` 的比例填满其中的若干格：填满的格为柔和的青绿色，其余为灰色。
pub(crate) fn bar(part: i64, whole: i64, cells: usize, style: &Style) -> Text {
    let filled = usize::try_from(share(part, whole, i64::try_from(cells).unwrap_or(0)))
        .unwrap_or(0)
        .min(cells);
    Text::styled(Role::Accent, style.glyphs.full().repeat(filled))
        .then_as(Role::Muted, style.glyphs.empty().repeat(cells - filled))
}

/// 每个值一个字符，高度按它与最大值之比；值为 0 时为最低的高度。
pub(crate) fn sparkline(values: &[i64], style: &Style) -> Text {
    let levels = style.glyphs.levels();
    let top = values.iter().copied().max().unwrap_or(0);
    let last = i64::try_from(levels.len() - 1).unwrap_or(0);
    let line: String = values
        .iter()
        .map(|&v| {
            levels[usize::try_from(share(v, top, last))
                .unwrap_or(0)
                .min(levels.len() - 1)]
        })
        .collect();
    Text::styled(Role::Accent, line)
}

/// 表格的一列中单元格的对齐方式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Align {
    /// 文字，左对齐；一行太长时压缩的是这种列。
    Left,
    /// 数字，右对齐。
    Right,
}

/// 灰色表头下的若干行单元格，排成相隔两个空格的列并适合行宽：每行都为空的列省去，
/// 一行会太长时截短最宽的文字列（以 `…` 结尾）。
#[derive(Clone, Debug, Default)]
pub(crate) struct Table {
    headers: Vec<&'static str>,
    aligns: Vec<Align>,
    caps: Vec<Option<usize>>,
    rows: Vec<Vec<Text>>,
}

impl Table {
    /// 由这些列组成的表格：每列是表头和它的单元格的对齐方式。
    pub(crate) fn new(columns: &[(&'static str, Align)]) -> Self {
        Self {
            headers: columns.iter().map(|(h, _)| *h).collect(),
            aligns: columns.iter().map(|(_, a)| *a).collect(),
            caps: vec![None; columns.len()],
            rows: Vec::new(),
        }
    }

    /// 不论终端有多宽，都把第 `column` 列的单元格截到 `width` 列宽。
    pub(crate) fn cap(mut self, column: usize, width: usize) -> Self {
        if let Some(cap) = self.caps.get_mut(column) {
            *cap = Some(width);
        }
        self
    }

    /// 加一行；缺少的单元格为空。
    pub(crate) fn row(&mut self, cells: Vec<Text>) {
        self.rows.push(cells);
    }

    /// 是否没有任何行。
    pub(crate) fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// 表头和各行，每个占一行。
    pub(crate) fn lines(&self, style: &Style) -> Vec<String> {
        let empty = Text::default();
        let cell = |row: &[Text], i: usize| row.get(i).unwrap_or(&empty).clone();
        let shown: Vec<usize> = (0..self.headers.len())
            .filter(|&i| self.rows.iter().any(|r| !cell(r, i).is_empty()))
            .collect();
        let mut widths: Vec<usize> = shown
            .iter()
            .map(|&i| {
                let cells = self
                    .rows
                    .iter()
                    .map(|r| cell(r, i).width())
                    .max()
                    .unwrap_or(0);
                let cells = self.caps[i].map_or(cells, |cap| cells.min(cap));
                cells.max(display_width(self.headers[i]))
            })
            .collect();
        self.squeeze(&shown, &mut widths, style.width);
        let line = |cells: Vec<Text>| {
            let last = cells.len().saturating_sub(1);
            let parts: Vec<String> = cells
                .iter()
                .zip(shown.iter().zip(&widths))
                .enumerate()
                .map(|(n, (text, (&i, &w)))| {
                    let text = text.cut(w);
                    let pad = " ".repeat(w - text.width().min(w));
                    match self.aligns[i] {
                        Align::Right => format!("{pad}{}", text.show(style.paint)),
                        Align::Left if n == last => text.show(style.paint),
                        Align::Left => format!("{}{pad}", text.show(style.paint)),
                    }
                })
                .collect();
            parts.join(&" ".repeat(GAP)).trim_end().to_string()
        };
        let mut lines = vec![line(
            shown
                .iter()
                .map(|&i| Text::styled(Role::Muted, self.headers[i]))
                .collect(),
        )];
        for row in &self.rows {
            lines.push(line(shown.iter().map(|&i| cell(row, i)).collect()));
        }
        lines
    }

    /// 依次收窄最宽的文字列，直到一行能放进 `width`；每列都不窄于 [`MIN_COLUMN`] 和它的表头。
    fn squeeze(&self, shown: &[usize], widths: &mut [usize], width: usize) {
        loop {
            let total = widths.iter().sum::<usize>() + GAP * widths.len().saturating_sub(1);
            if total <= width {
                return;
            }
            let floor = |n: usize| MIN_COLUMN.max(display_width(self.headers[shown[n]]));
            let widest = (0..shown.len())
                .filter(|&n| self.aligns[shown[n]] == Align::Left && widths[n] > floor(n))
                .max_by_key(|&n| widths[n]);
            let Some(n) = widest else { return };
            widths[n] = widths[n].saturating_sub(total - width).max(floor(n));
        }
    }
}

/// 一项东西的各项信息：标签和它的值，标签为灰色并对齐。
#[derive(Clone, Debug, Default)]
pub(crate) struct Card {
    rows: Vec<(String, Vec<Text>)>,
}

impl Card {
    /// 加上标签 `label` 和值 `value`；值为空时不加。
    pub(crate) fn field(&mut self, label: &str, value: Text) {
        if !value.is_empty() {
            self.rows.push((label.to_string(), vec![value]));
        }
    }

    /// 加上标签 `label` 和有几行的值；一行也没有时不加。
    pub(crate) fn lines_field(&mut self, label: &str, lines: Vec<Text>) {
        if !lines.is_empty() {
            self.rows.push((label.to_string(), lines));
        }
    }

    /// 各行，每行缩进 `indent` 列；放不下的值被截短。
    pub(crate) fn lines(&self, indent: usize, style: &Style) -> Vec<String> {
        let label_width = self
            .rows
            .iter()
            .map(|(l, _)| display_width(l))
            .max()
            .unwrap_or(0);
        let room = style
            .width
            .saturating_sub(indent + label_width + GAP)
            .max(MIN_COLUMN);
        let lead = " ".repeat(indent);
        let mut out = Vec::new();
        for (label, values) in &self.rows {
            for (n, value) in values.iter().enumerate() {
                let label = if n == 0 { label.as_str() } else { "" };
                let pad = " ".repeat(label_width - display_width(label) + GAP);
                out.push(format!(
                    "{lead}{}{pad}{}",
                    style.paint.paint(Role::Muted, label),
                    value.cut(room).show(style.paint)
                ));
            }
        }
        out
    }
}

/// 视图下方的灰色附注，各部分以 ` · ` 连接：省去了什么、怎样看到更多。
/// 附注写到 stderr，把视图写进文件时，文件里只有视图。
pub(crate) fn note(parts: &[String], style: &Style) -> Option<String> {
    let parts: Vec<&str> = parts
        .iter()
        .map(String::as_str)
        .filter(|p| !p.is_empty())
        .collect();
    (!parts.is_empty()).then(|| {
        format!(
            "{}\n",
            style.note_paint.paint(Role::Muted, &parts.join(" · "))
        )
    })
}

/// 附注中说明 `--verbose` 能显示视图省去的字段的那一部分。
pub(crate) fn verbose_hint(style: &Style) -> String {
    style
        .tr("--verbose shows every field", "--verbose 显示全部字段")
        .to_string()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use chrono::TimeZone;

    /// 不带颜色、宽 `width` 列、语言为 `lang` 的样式，现在的时间为本地时间 2026-11-23 12:00。
    pub(crate) fn style(lang: Lang, width: usize) -> Style {
        Style {
            paint: Paint::plain(),
            note_paint: Paint::plain(),
            glyphs: Glyphs::Unicode,
            width,
            lang,
            now: Local.with_ymd_and_hms(2026, 11, 23, 12, 0, 0).unwrap(),
        }
    }

    #[test]
    fn numbers_get_their_thousands_marked() {
        assert_eq!(digits(0), "0");
        assert_eq!(digits(999), "999");
        assert_eq!(digits(1000), "1,000");
        assert_eq!(digits(123_456), "123,456");
        assert_eq!(digits(-1_234_567), "-1,234,567");
        assert_eq!(percent(410, 1000), "41%");
        assert_eq!(percent(1, 0), "0%");
    }

    #[test]
    fn a_cut_ends_with_an_ellipsis_and_keeps_wide_characters_whole() {
        let text = Text::plain("示例群聊").then_as(Role::Muted, " 群");
        assert_eq!(text.cut(20), text);
        assert_eq!(text.cut(6).plain_text(), "示例…");
        assert_eq!(text.cut(6).width(), 5);
        assert_eq!(Text::plain("abcdef").cut(4).plain_text(), "abc…");
    }

    #[test]
    fn wrapping_breaks_between_words_and_anywhere_in_cjk() {
        assert_eq!(wrap("hello world again", 11), ["hello world", "again"]);
        assert_eq!(wrap("一二三四五", 4), ["一二", "三四", "五"]);
        assert_eq!(wrap("a\nb", 10), ["a", "b"]);
        assert_eq!(wrap("abcdefghij", 4), ["abcd", "efgh", "ij"]);
        assert_eq!(wrap("", 4), [""]);
        assert_eq!(wrap("a\tb\u{7f}c\r\nd", 10), ["a bc", "d"]);
    }

    #[test]
    fn one_line_leaves_out_what_a_terminal_does_not_show() {
        assert_eq!(one_line(" a\n b\t\tc "), "a b c");
        assert_eq!(one_line("\u{7f}\u{7f}\u{7f}\u{7f}"), "");
        assert_eq!(one_line("x\u{7f} y"), "x y");
    }

    #[test]
    fn tables_line_up_drop_empty_columns_and_fit_the_width() {
        let style = style(Lang::En, 30);
        let mut table = Table::new(&[
            ("n", Align::Right),
            ("name", Align::Left),
            ("empty", Align::Left),
            ("said", Align::Left),
        ]);
        table.row(vec![
            Text::plain("1"),
            Text::plain("小测."),
            Text::default(),
            Text::plain("a long line that does not fit"),
        ]);
        table.row(vec![Text::plain("12"), Text::plain("Bob")]);
        assert_eq!(
            table.lines(&style),
            [
                " n  name   said",
                " 1  小测.  a long line that d…",
                "12  Bob",
            ]
        );
    }

    #[test]
    fn bars_and_sparklines_scale_to_their_whole() {
        let style = style(Lang::En, 80);
        assert_eq!(
            bar(78, 100, 20, &style).plain_text(),
            "████████████████░░░░"
        );
        assert_eq!(bar(0, 100, 4, &style).plain_text(), "░░░░");
        assert_eq!(bar(5, 0, 4, &style).plain_text(), "░░░░");
        assert_eq!(sparkline(&[0, 7, 14], &style).plain_text(), "▁▅█");
        let ascii = Style {
            glyphs: Glyphs::Ascii,
            ..style
        };
        assert_eq!(bar(1, 2, 4, &ascii).plain_text(), "##..");
    }

    #[test]
    fn cards_line_their_labels_up() {
        let style = style(Lang::Zh, 40);
        let mut card = Card::default();
        card.field("成员", Text::plain("42 人"));
        card.field("空的", Text::default());
        card.lines_field(
            "存放位置",
            vec![Text::plain("message_0.db"), Text::plain("message_1.db")],
        );
        assert_eq!(
            card.lines(2, &style),
            [
                "  成员      42 人",
                "  存放位置  message_0.db",
                "            message_1.db",
            ]
        );
    }

    #[test]
    fn a_note_joins_its_parts_and_skips_empty_ones() {
        let style = style(Lang::En, 80);
        assert_eq!(
            note(&["a".into(), String::new(), "b".into()], &style).as_deref(),
            Some("a · b\n")
        );
        assert_eq!(note(&[String::new()], &style), None);
    }
}
