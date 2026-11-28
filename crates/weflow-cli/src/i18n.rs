//! 中文的 `--help` 和 clap 解析错误。默认用英文，语言判定为中文时用中文（见 `weflow_core::locale`）。

use clap::builder::StyledStr;
use clap::{Arg, ArgAction, Command, CommandFactory, Error, FromArgMatches};
use weflow_core::locale::{self, translate_with, Lang};

use crate::help_style::pick;

// 英文帮助与中文帮助的对照表 `HELP`
include!("help_zh.rs");

/// 配置文件中保存的语言代码（`zh`、`en`）对应的语言。
fn parse_lang(value: &str) -> Option<Lang> {
    match value {
        "zh" => Some(Lang::Zh),
        "en" => Some(Lang::En),
        _ => None,
    }
}

/// 在 clap 运行之前确定输出语言（帮助在解析期间就打印出来）。优先顺序：`WEFLOW_LANG`、
/// 配置文件中保存的语言（`weflow lang`）、系统的语言。
fn prescan_lang() {
    if std::env::var("WEFLOW_LANG").is_ok_and(|v| !v.trim().is_empty()) {
        return;
    }
    let saved = weflow_core::config::default_config_path()
        .and_then(|p| weflow_core::config::ConfigStore::load(&p).ok())
        .and_then(|c| c.lang);
    if let Some(lang) = saved.as_deref().and_then(parse_lang) {
        locale::set(lang);
    }
}

/// 英文帮助 `text` 的中文；没有对应的中文时为 `None`。
pub(crate) fn tr_str(text: &str) -> Option<String> {
    translate_with(HELP, text)
}

/// clap 的带样式文字 `text` 的中文；没有文字或没有对应的中文时为 `None`。
fn translate_styled(text: Option<&StyledStr>) -> Option<StyledStr> {
    text.and_then(|t| tr_str(&t.to_string()))
        .map(StyledStr::from)
}

/// 命令树：`-h` / `--help` 和 `-V` / `-v` / `--version` 照常可用，但不列在选项列表里。
/// 有必填参数的命令在一个参数也没给时显示帮助（与需要子命令的命令一样）。
pub fn build_command<T: CommandFactory>() -> Command {
    fn hide_flags(cmd: Command, root: bool) -> Command {
        let names: Vec<_> = cmd
            .get_subcommands()
            .filter(|c| c.get_name() != "help")
            .map(|c| c.get_name().to_string())
            .collect();
        let mut cmd = cmd;
        if cmd.get_arguments().any(|a| a.is_required_set()) {
            cmd = cmd.arg_required_else_help(true);
        }
        let mut cmd = cmd.disable_help_flag(true).disable_version_flag(true).arg(
            Arg::new("help")
                .short('h')
                .long("help")
                .action(ArgAction::Help)
                .hide(true),
        );
        if root {
            cmd = cmd.arg(
                Arg::new("version")
                    .short('V')
                    .short_alias('v')
                    .long("version")
                    .action(ArgAction::Version)
                    .hide(true),
            );
        }
        for name in names {
            cmd = cmd.mut_subcommand(name, |sub| hide_flags(sub, false));
        }
        cmd
    }
    hide_flags(T::command(), true)
}

/// 把命令树的帮助文字换成中文。
pub fn localize_command(mut cmd: Command) -> Command {
    if let Some(about) = translate_styled(cmd.get_about()) {
        cmd = cmd.about(about);
    }
    if let Some(long) = translate_styled(cmd.get_long_about()) {
        cmd = cmd.long_about(long);
    }
    let ids: Vec<_> = cmd.get_arguments().map(|a| a.get_id().clone()).collect();
    for id in ids {
        cmd = cmd.mut_arg(id, |mut arg| {
            if let Some(help) = translate_styled(arg.get_help()) {
                arg = arg.help(help);
            }
            if let Some(long) = translate_styled(arg.get_long_help()) {
                arg = arg.long_help(long);
            }
            arg
        });
    }
    let names: Vec<_> = cmd
        .get_subcommands()
        .map(|c| c.get_name().to_string())
        .collect();
    for name in names {
        cmd = cmd.mut_subcommand(name, localize_command);
    }
    cmd
}

/// clap 内置的标题和消息的中文。
const BUILTIN: &[(&str, &str)] = &[
    ("Usage:", "用法："),
    ("Commands:", "命令："),
    ("Options:", "选项："),
    ("Arguments:", "参数："),
    (
        "Print help (see more with '--help')",
        "打印帮助；--help 显示更多",
    ),
    (
        "Print help (see a summary with '-h')",
        "打印帮助；-h 显示摘要",
    ),
    ("Print help", "打印帮助"),
    ("Print version", "打印版本"),
    (
        "Print this message or the help of the given subcommand(s)",
        "打印此消息或指定子命令的帮助",
    ),
    (
        "For more information, try '--help'.",
        "更多信息请尝试 '--help'。",
    ),
    (
        "error: unrecognized subcommand '{}'",
        "错误：无法识别的子命令 '{}'",
    ),
    (
        "error: unexpected argument '{}' found",
        "错误：发现意外的参数 '{}'",
    ),
    (
        "error: the following required arguments were not provided:",
        "错误：缺少以下必需的参数：",
    ),
    (
        "error: invalid value '{}' for '{}': {} is not in {}..={}",
        "错误：'{1}' 的值 '{0}' 无效：{2} 不在 {3}..={4} 的范围内",
    ),
    (
        "error: invalid value '{}' for '{}': {}",
        "错误：'{1}' 的值 '{0}' 无效：{2}",
    ),
    (
        "error: invalid value '{}' for '{}'",
        "错误：'{1}' 的值 '{0}' 无效",
    ),
    (
        "error: a value is required for '{}' but none was supplied",
        "错误：'{}' 需要一个值，但没有提供",
    ),
    (
        "error: the argument '{}' cannot be used multiple times",
        "错误：参数 '{}' 不能重复使用",
    ),
    (
        "error: the argument '{}' cannot be used with '{}'",
        "错误：参数 '{0}' 不能与 '{1}' 同时使用",
    ),
    (
        "error: the argument '{}' cannot be used with one or more of the other specified arguments",
        "错误：参数 '{}' 不能与其他已指定的一个或多个参数同时使用",
    ),
    (
        "error: unexpected value '{}' for '{}' found; no more were expected",
        "错误：'{1}' 发现多余的值 '{0}'",
    ),
    (
        "error: '{}' requires a subcommand but one was not provided",
        "错误：'{}' 需要子命令，但未提供",
    ),
    (
        "error: equal sign is needed when assigning values to '{}'",
        "错误：给 '{}' 赋值时需要等号",
    ),
    (
        "error: invalid UTF-8 was detected in one or more arguments",
        "错误：一个或多个参数中检测到无效的 UTF-8",
    ),
    ("error: ", "错误："),
    (
        "  tip: a similar argument exists: '{}'",
        "  提示：存在相似的参数：'{}'",
    ),
    (
        "  tip: a similar subcommand exists: '{}'",
        "  提示：存在相似的子命令：'{}'",
    ),
    (
        "  tip: to pass '{}' as a value, use '{}'",
        "  提示：如需将 '{0}' 作为值传入，请使用 '{1}'",
    ),
    (
        "  tip: some similar values exist: {}",
        "  提示：存在相似的值：{}",
    ),
    (
        "  tip: a similar value exists: '{}'",
        "  提示：存在相似的值：'{}'",
    ),
    ("  Usage: {}", "  用法：{}"),
    ("Usage: {}", "用法：{}"),
];

/// 逐行翻译 clap 已经生成的帮助或报错文字，再翻译行内的附注。
fn localize_rendered(text: &str) -> String {
    text.split('\n')
        .map(|line| {
            let line = translate_with(BUILTIN, line).unwrap_or_else(|| line.to_string());
            inline_notes(&line)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// 把一行中 clap 内置的帮助、用法里的占位符和数字解析的报错换成中文。
fn inline_notes(line: &str) -> String {
    let mut line = line.to_string();
    for (en, zh) in [
        (
            "Print this message or the help of the given subcommand(s)",
            "打印此消息或指定子命令的帮助",
        ),
        (
            "Print help (see more with '--help')",
            "打印帮助；--help 显示更多",
        ),
        (
            "Print help (see a summary with '-h')",
            "打印帮助；-h 显示摘要",
        ),
        ("Print help", "打印帮助"),
        ("Print version", "打印版本"),
        ("[OPTIONS]", "[选项]"),
        ("<COMMAND>", "<命令>"),
        ("invalid digit found in string", "包含无效的数字字符"),
        (
            "cannot parse integer from empty string",
            "不能把空字符串解析为整数",
        ),
        ("number too large to fit in target type", "数值过大"),
        ("number too small to fit in target type", "数值过小"),
        ("invalid float literal", "无效的小数"),
        (
            "provided string was not `true` or `false`",
            "必须是 `true` 或 `false`",
        ),
    ] {
        line = line.replace(en, zh);
    }
    line
}

/// 解析从程序名开始的命令行 `args`；要显示帮助、版本号或解析出错时，用当前的语言打印后退出进程。
pub fn parse<T: CommandFactory + FromArgMatches>(args: Vec<std::ffi::OsString>) -> T {
    prescan_lang();
    match parse_in_language::<T, _>(&args) {
        Ok(value) => value,
        Err(err) => exit_with(err),
    }
}

/// 与 [`parse`] 一样用当前的语言解析 `args`（从程序名开始），但不打印也不退出：
/// 命令 API 用它在服务进程内读取请求的命令行（#432）。
///
/// # Errors
///
/// 命令行不合法，或者要显示帮助、版本号时，返回 clap 的 [`Error`]。
pub fn try_parse_from<T: CommandFactory + FromArgMatches>(args: &[String]) -> Result<T, Error> {
    parse_in_language::<T, _>(args)
}

/// 用英文的命令树解析 `args`。解析成功的命令行用不到命令树的任何帮助，而翻译全部帮助会让每次运行多花几毫秒，
/// 所以只在 clap 回答帮助或报错、且语言是中文时才翻译命令树，再用它重新解析 `args`，得到同样的回答的中文版。
/// 版本号不含帮助文字，不重新解析。
fn parse_in_language<T, A>(args: &[A]) -> Result<T, Error>
where
    T: CommandFactory + FromArgMatches,
    A: Clone + Into<std::ffi::OsString>,
{
    use clap::error::ErrorKind;
    let parse = |cmd: Command| {
        cmd.try_get_matches_from(args.iter().cloned())
            .and_then(|m| T::from_arg_matches(&m))
    };
    match parse(build_command::<T>()) {
        Err(err) if err.kind() != ErrorKind::DisplayVersion && locale::current() == Lang::Zh => {
            parse(localize_command(build_command::<T>()))
        }
        parsed => parsed,
    }
}

/// clap 对 `err` 的说明：用当前的语言，用法行里的选项放在最后，方括号里的附注写成文字。
fn rendered(err: &Error) -> String {
    rendered_in(err, locale::current())
}

/// 与 [`rendered`] 相同的 clap 对 `err` 的说明，用 `lang` 写。
fn rendered_in(err: &Error, lang: Lang) -> String {
    let text = options_last(&err.to_string());
    let text = if lang == Lang::Zh {
        localize_rendered(&text)
    } else {
        text
    };
    crate::help_style::plain_notes(&text, lang)
}

/// 解析错误的 `--json` 文档和退出码，与带 `--json` 时打印的相同；帮助和版本号不是错误，为 `None`。
pub fn json_failure(err: &Error) -> Option<(serde_json::Value, i32)> {
    json_failure_in(err, locale::current())
}

/// 与 [`json_failure`] 相同的解析错误的 `--json` 文档，用 `lang` 写。
fn json_failure_in(err: &Error, lang: Lang) -> Option<(serde_json::Value, i32)> {
    use clap::error::ErrorKind;
    if matches!(
        err.kind(),
        ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
    ) {
        return None;
    }
    let text = rendered_in(err, lang);
    let message = if err.kind() == ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand {
        pick(
            lang,
            "a subcommand or argument is missing; see --help",
            "缺少子命令或参数；请查看 --help",
        )
        .to_string()
    } else {
        parse_error_message(&text, lang)
    };
    let mut failure = weflow_core::error::AppError::usage(message);
    if let Some(usage) = text
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with("Usage:") || line.starts_with("用法："))
    {
        failure.details = Some(serde_json::json!({ "usage": usage }));
    }
    #[expect(clippy::expect_used, reason = "由 JSON 值和字符串组成的文档总能序列化")]
    let doc = serde_json::to_value(weflow_core::output::failure(failure.payload()))
        .expect("a failure document serializes");
    Some((doc, err.exit_code()))
}

/// 把每个用法行里的选项放到最后（`weflow config set <KEY> <VALUE> [OPTIONS]`）。
fn options_last(text: &str) -> String {
    text.split('\n')
        .map(|line| {
            if line.trim_start().starts_with("Usage:") && line.contains(" [OPTIONS]") {
                format!(
                    "{} [OPTIONS]",
                    line.replacen(" [OPTIONS]", "", 1).trim_end()
                )
            } else {
                line.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// 打印 clap 的回答后退出：帮助和版本号写到 stdout，错误写到 stderr；带 `--json` 时错误的 `--json` 文档写到 stdout。
fn exit_with(err: Error) -> ! {
    use clap::error::ErrorKind;
    use weflow_core::output::{eprint, print};
    // 写不出的帮助或用法错误也没有别处可写；退出码仍然表明发生了什么
    if json_requested() {
        if let Some((doc, exit)) = json_failure(&err) {
            let _ = print(&format!("{doc}\n"));
            std::process::exit(exit);
        }
    }
    use crate::help_style::painted;
    use weflow_core::colour::{Paint, Stream};
    let text = rendered(&err);
    let _ = match err.kind() {
        ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => {
            print(&painted(&text, Paint::of(Stream::Stdout)))
        }
        _ => eprint(&painted(&text, Paint::of(Stream::Stderr))),
    };
    std::process::exit(err.exit_code());
}

/// 命令行中 `--` 分隔符之前的任何位置有没有 `--json`：有时解析错误与其他错误一样，以 JSON 写到 stdout。
fn json_requested() -> bool {
    json_flag_in(std::env::args_os().skip(1))
}

/// `args` 中 `--` 之前有没有 `--json`。
fn json_flag_in(args: impl IntoIterator<Item = std::ffi::OsString>) -> bool {
    args.into_iter()
        .take_while(|arg| arg != "--")
        .any(|arg| arg == "--json")
}

/// 从 clap 生成的 `text`（语言为 `lang`）中取出解析错误的消息：去掉 `error: ` 前缀的第一行，
/// 加上它下面缩进的各行，直到下一个空行，这些行列出缺少的参数或可选的值；clap 的提示在那个空行之后，不取。
/// 第一行以冒号结尾时，后面的行写成列表（`...were not provided: <PAYER>, <RECEIVER>`），否则作为附注写在分号后面。
fn parse_error_message(text: &str, lang: Lang) -> String {
    let mut lines = text.lines().skip_while(|line| line.trim().is_empty());
    let first = lines.next().map(str::trim).unwrap_or_default();
    let first = first
        .strip_prefix("error: ")
        .or_else(|| first.strip_prefix("错误："))
        .unwrap_or(first);
    let details: Vec<&str> = lines
        .take_while(|line| !line.trim().is_empty())
        .map(str::trim)
        .filter(|line| !line.starts_with("tip:") && !line.starts_with("提示："))
        .collect();
    if details.is_empty() {
        first.to_string()
    } else if first.ends_with(':') {
        format!("{first} {}", details.join(", "))
    } else if first.ends_with('：') {
        format!("{first}{}", details.join(", "))
    } else {
        let note = pick(lang, "; ", "；");
        format!("{first}{note}{}", details.join(note))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_come_last_in_usage_lines() {
        assert_eq!(
            options_last("Usage: weflow config set [OPTIONS] <KEY> <VALUE>\n\nOptions:"),
            "Usage: weflow config set <KEY> <VALUE> [OPTIONS]\n\nOptions:"
        );
        assert_eq!(
            options_last("Usage: weflow export messages [OPTIONS] --out <OUT> <SESSION_ID>"),
            "Usage: weflow export messages --out <OUT> <SESSION_ID> [OPTIONS]"
        );
        assert_eq!(
            options_last("Usage: weflow config set <KEY> <VALUE>"),
            "Usage: weflow config set <KEY> <VALUE>"
        );
    }

    #[test]
    fn json_flag_is_found_before_the_separator_only() {
        let args = |list: &[&str]| {
            list.iter()
                .map(std::ffi::OsString::from)
                .collect::<Vec<_>>()
        };
        assert!(json_flag_in(args(&[
            "chat", "sessions", "--bogus", "--json"
        ])));
        assert!(!json_flag_in(args(&["chat", "sessions", "--bogus"])));
        assert!(!json_flag_in(args(&["config", "set", "k", "--", "--json"])));
    }

    #[test]
    fn parse_error_message_is_the_first_line_without_prefix() {
        assert_eq!(
            parse_error_message(
                "error: unexpected argument '--bogus' found\n\nUsage: weflow chat",
                Lang::En
            ),
            "unexpected argument '--bogus' found"
        );
        assert_eq!(
            parse_error_message(
                "错误：发现意外的参数 '--bogus'\n\n用法：weflow chat",
                Lang::Zh
            ),
            "发现意外的参数 '--bogus'"
        );
        // 空行之后的提示不属于消息
        assert_eq!(
            parse_error_message(
                "error: unexpected argument '--limt' found\n\n  tip: a similar argument exists: '--limit'\n\nUsage: weflow chat",
                Lang::En
            ),
            "unexpected argument '--limt' found"
        );
    }

    /// 第一行下面缩进的各行说明缺少哪些参数、可选哪些值（#1041）。
    #[test]
    fn parse_error_message_keeps_the_lines_under_the_first_line() {
        assert_eq!(
            parse_error_message(
                "error: the following required arguments were not provided:\n  <PAYER>\n  <RECEIVER>\n\nUsage: weflow chat transfer-names <CHATROOM_ID> <PAYER> <RECEIVER>\n\nFor more information, try '--help'.",
                Lang::En
            ),
            "the following required arguments were not provided: <PAYER>, <RECEIVER>"
        );
        assert_eq!(
            parse_error_message(
                "错误：缺少以下必需的参数：\n  <PAYER>\n  <RECEIVER>\n\n用法：weflow chat transfer-names <CHATROOM_ID> <PAYER> <RECEIVER>",
                Lang::Zh
            ),
            "缺少以下必需的参数：<PAYER>, <RECEIVER>"
        );
        assert_eq!(
            parse_error_message(
                "error: invalid value 'bogus' for '--variant <VARIANT>'\n  possible values: best, thumb, normal, hd\n\n  tip: a similar value exists: 'best'\n\nUsage: weflow chat image-data",
                Lang::En
            ),
            "invalid value 'bogus' for '--variant <VARIANT>'; possible values: best, thumb, normal, hd"
        );
        assert_eq!(
            parse_error_message(
                "错误：'--variant <VARIANT>' 的值 'bogus' 无效\n  可选值：best, thumb, normal, hd\n\n用法：weflow chat image-data",
                Lang::Zh
            ),
            "'--variant <VARIANT>' 的值 'bogus' 无效；可选值：best, thumb, normal, hd"
        );
    }

    /// clap 对 `args`（不含程序名）给出的错误。
    fn parse_failure(args: &[&str]) -> Error {
        let line: Vec<String> = std::iter::once("weflow")
            .chain(args.iter().copied())
            .map(String::from)
            .collect();
        match try_parse_from::<crate::cli::Cli>(&line) {
            Ok(_) => panic!("{args:?} parses"),
            Err(err) => err,
        }
    }

    /// `args` 的错误的 `--json` 文档中的 `error.message`，用 `lang` 写。
    fn json_message(args: &[&str], lang: Lang) -> String {
        let (doc, exit) = json_failure_in(&parse_failure(args), lang).expect("a parse error");
        assert_eq!(exit, 2, "{args:?}");
        assert_eq!(doc["error"]["code"], "invalid_arguments", "{args:?}");
        doc["error"]["message"]
            .as_str()
            .expect("a message")
            .to_string()
    }

    /// `--json` 写出命令缺少的是哪些参数，而不只是说缺少参数（#1041）。
    #[test]
    fn the_json_error_names_the_missing_arguments() {
        let args = ["chat", "transfer-names", "a"];
        assert_eq!(
            json_message(&args, Lang::En),
            "the following required arguments were not provided: <PAYER>, <RECEIVER>"
        );
        assert_eq!(
            json_message(&args, Lang::Zh),
            "缺少以下必需的参数：<PAYER>, <RECEIVER>"
        );
    }

    /// 图片命令既没有 `--md5` 也没有 `--dat-name` 时，报错写出这两个参数，表示至少要给其中一个（#1076）。
    #[test]
    fn the_json_error_names_the_image_options_it_needs_one_of() {
        for args in [
            &["image", "decrypt"][..],
            &[
                "image",
                "resolve-cache",
                "--session",
                "wxid_a",
                "--no-data-url",
            ][..],
        ] {
            assert_eq!(
                json_message(args, Lang::En),
                "the following required arguments were not provided: <--md5 <MD5>|--dat-name <DAT_NAME>>",
                "{args:?}"
            );
            assert_eq!(
                json_message(args, Lang::Zh),
                "缺少以下必需的参数：<--md5 <MD5>|--dat-name <DAT_NAME>>",
                "{args:?}"
            );
        }
        // 给其中一个或两个都给都可以
        for args in [
            &["weflow", "image", "decrypt", "--md5", "abc"][..],
            &["weflow", "image", "resolve-cache", "--dat-name", "abc_t"][..],
            &[
                "weflow",
                "image",
                "decrypt",
                "--md5",
                "abc",
                "--dat-name",
                "abc_t",
            ][..],
        ] {
            let line: Vec<String> = args.iter().map(|a| a.to_string()).collect();
            let parsed = try_parse_from::<crate::cli::Cli>(&line);
            assert!(
                parsed.is_ok(),
                "{args:?}: {:?}",
                parsed.err().map(|e| e.to_string())
            );
        }
    }

    /// 参数的值不在可选值之中时，`--json` 列出它的可选值（#1041）。
    #[test]
    fn the_json_error_lists_the_possible_values() {
        let line = |value: &'static str| ["chat", "image-data", "wxid_a", "1", "--variant", value];
        assert_eq!(
            json_message(&line("bogus"), Lang::En),
            "invalid value 'bogus' for '--variant <VARIANT>'; possible values: best, thumb, normal, hd"
        );
        assert_eq!(
            json_message(&line("bogus"), Lang::Zh),
            "'--variant <VARIANT>' 的值 'bogus' 无效；可选值：best, thumb, normal, hd"
        );
        // 值与某个可选值相近时，clap 给出的提示不属于消息
        assert_eq!(
            json_message(&line("thum"), Lang::En),
            "invalid value 'thum' for '--variant <VARIANT>'; possible values: best, thumb, normal, hd"
        );
        assert_eq!(
            json_message(&line("thum"), Lang::Zh),
            "'--variant <VARIANT>' 的值 'thum' 无效；可选值：best, thumb, normal, hd"
        );
    }

    /// 负的计数或时间被拒绝时写出它应在的范围，不论写成 `--limit -1` 还是 `--limit=-1`（#1047）。
    #[test]
    fn the_json_error_names_the_range_of_a_negative_number() {
        for args in [
            &["chat", "messages", "wxid_a", "--limit", "-1"][..],
            &["chat", "messages", "wxid_a", "--limit=-1"][..],
        ] {
            assert_eq!(
                json_message(args, Lang::En),
                "invalid value '-1' for '--limit <LIMIT>': -1 is not in 0..=2147483647"
            );
            assert_eq!(
                json_message(args, Lang::Zh),
                "'--limit <LIMIT>' 的值 '-1' 无效：-1 不在 0..=2147483647 的范围内"
            );
        }
        let sessions = ["chat", "sessions", "--limit", "-3"];
        assert_eq!(
            json_message(&sessions, Lang::En),
            format!(
                "invalid value '-3' for '--limit <LIMIT>': -3 is not in 0..={}",
                usize::MAX
            )
        );
        // Unix 秒的时间
        assert_eq!(
            json_message(&["chat", "messages", "wxid_a", "--since", "-5"], Lang::En),
            "invalid value '-5' for '--since <SINCE>': -5 is not in 0..=9223372036854775807"
        );
    }

    /// `group member-messages` 的每页条数小于 1、大于 100 或位数任意多时，
    /// 两种语言的报错都写出 1 到 100 的范围（#1067）。
    #[test]
    fn the_json_error_names_the_range_of_a_page_size() {
        for (value, shown) in [
            ("0", "0"),
            ("101", "101"),
            ("-1", "-1"),
            ("99999999999999999999999999", "99999999999999999999999999"),
        ] {
            let args = [
                "group",
                "member-messages",
                "room@chatroom",
                "wxid_a",
                "--limit",
                value,
            ];
            assert_eq!(
                json_message(&args, Lang::En),
                format!("invalid value '{value}' for '--limit <LIMIT>': {shown} is not in 1..=100")
            );
            assert_eq!(
                json_message(&args, Lang::Zh),
                format!("'--limit <LIMIT>' 的值 '{value}' 无效：{shown} 不在 1..=100 的范围内")
            );
        }
    }

    /// `config set` 接受负数作为值，再由配置用自己的消息拒绝（#1047）。
    #[test]
    fn config_set_takes_a_negative_number_as_its_value() {
        let line = ["weflow", "config", "set", "progress_delay_seconds", "-1"].map(String::from);
        let parsed = try_parse_from::<crate::cli::Cli>(&line);
        assert!(parsed.is_ok(), "{:?}", parsed.err().map(|e| e.to_string()));
        // 其他以连字符开头的仍然是选项
        let line = ["weflow", "config", "set", "wxid", "-x"].map(String::from);
        assert!(try_parse_from::<crate::cli::Cli>(&line).is_err());
    }

    /// 只有一行的错误，消息就是那一行。
    #[test]
    fn the_json_error_of_one_line_is_that_line() {
        assert_eq!(
            json_message(&["chat", "sessions", "--bogus"], Lang::En),
            "unexpected argument '--bogus' found"
        );
        assert_eq!(
            json_message(&["chat", "sessions", "--bogus"], Lang::Zh),
            "发现意外的参数 '--bogus'"
        );
    }

    /// 命令树中的每段英文帮助都要有中文。
    #[test]
    fn all_help_text_is_translated() {
        fn walk(cmd: &Command, missing: &mut Vec<String>) {
            let mut check = |text: Option<&StyledStr>| {
                if let Some(t) = text {
                    let t = t.to_string();
                    if tr_str(&t).is_none() {
                        missing.push(t);
                    }
                }
            };
            check(cmd.get_about());
            check(cmd.get_long_about());
            for arg in cmd.get_arguments() {
                check(arg.get_help());
                check(arg.get_long_help());
                for v in arg.get_possible_values() {
                    check(v.get_help());
                }
            }
            for sub in cmd.get_subcommands() {
                walk(sub, missing);
            }
        }
        let mut missing = Vec::new();
        walk(&build_command::<crate::cli::Cli>(), &mut missing);
        missing.sort();
        missing.dedup();
        assert!(
            missing.is_empty(),
            "untranslated help text:\n{}",
            missing
                .iter()
                .map(|m| format!("{m:?}"))
                .collect::<Vec<_>>()
                .join("\n")
        );
    }

    /// 对照表中的每段英文都是命令树中的帮助：没有用到的条目已经过时。
    #[test]
    fn every_translation_is_used() {
        fn walk(cmd: &Command, texts: &mut Vec<String>) {
            let mut keep = |text: Option<&StyledStr>| texts.extend(text.map(StyledStr::to_string));
            keep(cmd.get_about());
            keep(cmd.get_long_about());
            for arg in cmd.get_arguments() {
                keep(arg.get_help());
                keep(arg.get_long_help());
                for v in arg.get_possible_values() {
                    keep(v.get_help());
                }
            }
            for sub in cmd.get_subcommands() {
                walk(sub, texts);
            }
        }
        let mut texts = Vec::new();
        walk(&build_command::<crate::cli::Cli>(), &mut texts);
        let unused: Vec<&str> = HELP
            .iter()
            .map(|(en, _)| *en)
            .filter(|en| {
                !texts
                    .iter()
                    .any(|text| translate_with(&[(*en, "")], text).is_some())
            })
            .collect();
        assert!(
            unused.is_empty(),
            "translations no help text uses:\n{}",
            unused
                .iter()
                .map(|m| format!("{m:?}"))
                .collect::<Vec<_>>()
                .join("\n")
        );
    }

    /// 每个子命令和每个非全局的选项或参数都要有帮助。
    #[test]
    fn every_command_and_argument_has_help() {
        fn walk(cmd: &Command, path: &str, missing: &mut Vec<String>) {
            for arg in cmd.get_arguments() {
                let id = arg.get_id().as_str();
                if arg.is_global_set() || id == "help" || id == "version" {
                    continue;
                }
                if arg.get_help().is_none() && arg.get_long_help().is_none() {
                    missing.push(format!("{path} --{id}"));
                }
            }
            for sub in cmd.get_subcommands() {
                let name = sub.get_name();
                if name == "help" {
                    continue;
                }
                let sub_path = format!("{path} {name}").trim().to_string();
                if sub.get_about().is_none() && sub.get_long_about().is_none() {
                    missing.push(format!("{sub_path} (command)"));
                }
                walk(sub, &sub_path, missing);
            }
        }
        let mut missing = Vec::new();
        walk(&build_command::<crate::cli::Cli>(), "", &mut missing);
        assert!(
            missing.is_empty(),
            "no help text for:\n{}",
            missing.join("\n")
        );
    }
}
