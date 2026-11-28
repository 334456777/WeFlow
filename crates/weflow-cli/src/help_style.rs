//! clap 的帮助和解析错误的样子：方括号里的附注（`[default: 50]`）和内置帮助中带括号的措辞写成文字，
//! 在终端上标题加粗，`error:` 标签显示为红色。

use weflow_core::colour::{Paint, Role};
use weflow_core::locale::Lang;

/// `lang` 对应的文字：`en` 或 `zh`。
pub(crate) fn pick(lang: Lang, en: &'static str, zh: &'static str) -> &'static str {
    match lang {
        Lang::En => en,
        Lang::Zh => zh,
    }
}

/// clap 写在选项帮助后面方括号里的附注，以及它们写成的文字。
fn note_labels(lang: Lang) -> [(&'static str, &'static str); 4] {
    [
        ("[default: ", pick(lang, "default: ", "默认：")),
        ("[env: ", pick(lang, "environment variable: ", "环境变量：")),
        (
            "[possible values: ",
            pick(lang, "possible values: ", "可选值："),
        ),
        ("[aliases: ", pick(lang, "aliases: ", "别名：")),
    ]
}

/// clap 内置的选项和子命令自己的帮助，以及不带括号的写法。
const BUILT_IN: [(&str, &str); 3] = [
    (
        "Print this message or the help of the given subcommand(s)",
        "Print this message or the help of the given subcommands",
    ),
    (
        "Print help (see more with '--help')",
        "Print help; --help shows more",
    ),
    (
        "Print help (see a summary with '-h')",
        "Print help; -h shows a summary",
    ),
];

/// 把 `text` 中 clap 方括号里的附注用 `lang` 写成分号后面的文字（`Maximum number of results; default: 50`），
/// 并改写内置的帮助。
pub(crate) fn plain_notes(text: &str, lang: Lang) -> String {
    text.split('\n')
        .map(|line| {
            let mut line = line.to_string();
            for (en, plain) in BUILT_IN {
                line = line.replace(en, plain);
            }
            for (open, label) in note_labels(lang) {
                while let Some(start) = line.find(open) {
                    let Some(len) = line[start..].find(']') else {
                        break;
                    };
                    let content = &line[start + open.len()..start + len];
                    let before = &line[..start];
                    // 独占一行的附注保留缩进；跟在帮助后面的附注放在分号之后
                    let lead = if before.trim().is_empty() {
                        before.to_string()
                    } else {
                        format!("{}{}", before.trim_end(), pick(lang, "; ", "；"))
                    };
                    line = format!("{lead}{label}{content}{}", &line[start + len + 1..]);
                }
            }
            line
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// clap 帮助中独占一行的标题，两种语言的都在内。
const HEADINGS: [&str; 6] = [
    "Commands:",
    "Options:",
    "Arguments:",
    "命令：",
    "选项：",
    "参数：",
];

/// 用 `paint` 的颜色显示 clap 的帮助或报错 `text`：标题加粗，`error:` 标签为红色，提示和指向 `--help` 的那一行为灰色。
pub(crate) fn painted(text: &str, paint: Paint) -> String {
    if paint.is_plain() {
        return text.to_string();
    }
    let label = |line: &str, label: &str, role: Role| {
        line.strip_prefix(label)
            .map(|rest| format!("{}{rest}", paint.paint(role, label)))
    };
    text.split('\n')
        .map(|line| {
            if HEADINGS.contains(&line) {
                return paint.paint(Role::Strong, line);
            }
            if line.starts_with("For more information") || line.starts_with("更多信息") {
                return paint.paint(Role::Muted, line);
            }
            [
                ("Usage:", Role::Strong),
                ("用法：", Role::Strong),
                ("error:", Role::Error),
                ("错误：", Role::Error),
                ("  tip:", Role::Muted),
                ("  提示：", Role::Muted),
            ]
            .into_iter()
            .find_map(|(prefix, role)| label(line, prefix, role))
            .unwrap_or_else(|| line.to_string())
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use weflow_core::colour::Depth;

    #[test]
    fn notes_become_words_after_a_semicolon() {
        for (lang, default, values, sep) in [
            (Lang::En, "default: ", "possible values: ", "; "),
            (Lang::Zh, "默认：", "可选值：", "；"),
        ] {
            assert_eq!(
                plain_notes(
                    "      --limit <LIMIT>    Maximum number of results [default: 50]",
                    lang
                ),
                format!("      --limit <LIMIT>    Maximum number of results{sep}{default}50")
            );
            // 独占一行的附注，如解析错误中的附注
            assert_eq!(
                plain_notes("  [possible values: en, zh]", lang),
                format!("  {values}en, zh")
            );
            assert_eq!(
                plain_notes(
                    "  help  Print this message or the help of the given subcommand(s)",
                    lang
                ),
                "  help  Print this message or the help of the given subcommands"
            );
            assert!(!plain_notes("a [default: 1] [env: X]", lang).contains('['));
        }
    }

    #[test]
    fn headings_are_bold_and_the_error_label_red() {
        let paint = Paint::new(Depth::Basic);
        let text = painted(
            "error: bad\n\nUsage: weflow x\n\nOptions:\n  --json  JSON",
            paint,
        );
        assert_eq!(
            text,
            "\x1b[1;31merror:\x1b[0m bad\n\n\x1b[1mUsage:\x1b[0m weflow x\n\n\x1b[1mOptions:\x1b[0m\n  --json  JSON"
        );
        assert_eq!(painted("Options:", Paint::plain()), "Options:");
    }
}
