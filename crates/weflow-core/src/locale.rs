//! 选择命令行输出的语言。
//!
//! 语言跟随系统：区域设置要求中文时用中文，否则用英文（只有英文和中文两种）。优先顺序如下：
//!
//! 1. 环境变量 `WEFLOW_LANG`；
//! 2. 用 `weflow lang` 保存的语言（解析命令行时设置）；
//! 3. 环境变量 `LC_ALL`、`LC_MESSAGES`、`LANG`、`LANGUAGE`（第一个设置了且不为空的变量决定；`C`、`POSIX`
//!    和其他非中文的区域设置都按英文）；
//! 4. 这些都没有设置时（Windows 上通常如此），用操作系统的显示语言：Windows 读 `GetUserDefaultUILanguage`，
//!    macOS 读 `AppleLanguages`；
//! 5. 英文。

use std::sync::OnceLock;

/// 输出的语言。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    /// 英文。
    En,
    /// 中文。
    Zh,
}

/// 这次运行的语言，第一次用到时确定。
static CURRENT: OnceLock<Lang> = OnceLock::new();

/// 按优先顺序读取的环境变量。
const ENV_PRECEDENCE: [&str; 5] = ["WEFLOW_LANG", "LC_ALL", "LC_MESSAGES", "LANG", "LANGUAGE"];

impl Lang {
    /// 解析 `zh_CN.UTF-8`、`zh-TW`、`zh-Hans-CN`、`en_US` 或 `zh` 这样的区域设置：`zh` 开头的为中文，其他为英文。
    fn from_locale(value: &str) -> Lang {
        // LANGUAGE 可能是用冒号分隔的优先列表：取第一项。
        let first = value
            .split(':')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if first == "zh"
            || first.starts_with("zh_")
            || first.starts_with("zh-")
            || first.starts_with("zh.")
        {
            Lang::Zh
        } else {
            Lang::En
        }
    }

    /// 设置了其中任何一个环境变量时由环境决定，否则由 `system`（操作系统的显示语言）决定。
    fn detect_with(
        get: impl Fn(&str) -> Option<String>,
        system: impl Fn() -> Option<String>,
    ) -> Lang {
        for key in ENV_PRECEDENCE {
            if let Some(value) = get(key) {
                if !value.trim().is_empty() {
                    return Lang::from_locale(&value);
                }
            }
        }
        system().map_or(Lang::En, |s| Lang::from_locale(&s))
    }

    /// 按模块文档列出的顺序，由这次运行的环境和系统得出的语言。
    pub fn detect() -> Lang {
        Lang::detect_with(|key| std::env::var(key).ok(), system_locale)
    }
}

/// 操作系统的显示语言，写成区域设置的文字（`zh-CN`、`en-US` 等）；判断不了时为 `None`。
// 保留 `return`：每个平台的代码块单独编译，但只有最后一个是尾表达式。
#[allow(
    clippy::needless_return,
    reason = "Linux 上没有代码块用 return，`expect` 在那里会落空"
)]
fn system_locale() -> Option<String> {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        extern "system" {
            fn GetUserDefaultUILanguage() -> u16;
        }
        // SAFETY: 不带参数的普通 Win32 调用。
        let langid = unsafe { GetUserDefaultUILanguage() };
        // 主语言在低 10 位；0x04 是中文（所有文字和地区）。
        return Some(if langid & 0x3ff == 0x04 {
            "zh".to_string()
        } else {
            "other".to_string()
        });
    }
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("defaults")
            .args(["read", "-g", "AppleLanguages"])
            .output()
            .ok()?;
        return first_apple_language(&String::from_utf8_lossy(&out.stdout));
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        None
    }
}

/// `defaults read -g AppleLanguages` 输出中的第一项，输出形如 `(\n    "zh-Hans-CN",\n    "en-CN"\n)`。
#[cfg_attr(
    not(any(target_os = "macos", test)),
    expect(dead_code, reason = "只有 macOS 有 `defaults`")
)]
fn first_apple_language(output: &str) -> Option<String> {
    output
        .lines()
        .map(|l| l.trim().trim_end_matches(',').trim_matches('"'))
        .find(|l| !l.is_empty() && *l != "(" && *l != ")")
        .map(str::to_string)
}

/// 强制设定语言（用 `weflow lang` 保存的语言）。必须在第一次调用 `current()` 之前执行。
pub fn set(lang: Lang) {
    let _ = CURRENT.set(lang);
}

/// 这次运行的语言：[`set`] 设定的语言，否则为 [`Lang::detect`] 得出的语言；单元测试中为英文。
pub fn current() -> Lang {
    // 单元测试比较的是英文文字，不能受运行它们的机器的语言影响
    *CURRENT.get_or_init(|| if cfg!(test) { Lang::En } else { Lang::detect() })
}

/// 按当前的语言选出对应的文字。
pub fn tr(en: &'static str, zh: &'static str) -> &'static str {
    match current() {
        Lang::En => en,
        Lang::Zh => zh,
    }
}

/// 用（英文模板，中文模板）对照表翻译 `text`。
///
/// 英文模板中的 `{}` 匹配任意文字（按顺序捕获）；中文模板用 `{}`（下一个捕获）或 `{0}`、`{1}` 等（按位置）
/// 引用它们。没有模板匹配时返回 `None`，调用方保留原文。
pub fn translate_with(catalog: &[(&str, &str)], text: &str) -> Option<String> {
    for (en, zh) in catalog {
        if let Some(captures) = match_template(en, text) {
            return Some(fill_template(zh, &captures));
        }
    }
    None
}

/// `text` 与英文模板 `template` 匹配时，按顺序返回各个 `{}` 捕获的文字。
fn match_template<'a>(template: &str, text: &'a str) -> Option<Vec<&'a str>> {
    let parts: Vec<&str> = template.split("{}").collect();
    if parts.len() == 1 {
        return (template == text).then(Vec::new);
    }
    let rest = text.strip_prefix(parts[0])?;
    let last = parts[parts.len() - 1];
    let mut rest = rest.strip_suffix(last)?;
    let mut captures = Vec::new();
    let middle = &parts[1..parts.len() - 1];
    for literal in middle {
        let at = rest.find(literal)?;
        captures.push(&rest[..at]);
        rest = &rest[at + literal.len()..];
    }
    captures.push(rest);
    Some(captures)
}

/// 把捕获的文字填进中文模板 `template`；引用不到的占位符原样保留。
fn fill_template(template: &str, captures: &[&str]) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let mut next = 0;
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        let Some(len) = rest[start..].find('}') else {
            break;
        };
        let name = &rest[start + 1..start + len];
        let index = if name.is_empty() {
            let i = next;
            next += 1;
            Some(i)
        } else {
            name.parse::<usize>().ok()
        };
        match index.and_then(|i| captures.get(i)) {
            Some(value) => {
                out.push_str(&rest[..start]);
                out.push_str(value);
            }
            None => out.push_str(&rest[..start + len + 1]),
        }
        rest = &rest[start + len + 1..];
    }
    out.push_str(rest);
    out
}

/// 把命令的 JSON 文档中给人看的字段（`error`、`message`、`note`、`hint`、`warnings`、`errors`）译成当前的语言。
/// 命令行的 `--json` 输出和命令 API 的回答都经过这里；API 的进程和它运行命令的子进程都用服务端的语言，
/// 所以不论请求要什么语言，回答都是服务端的语言。
pub fn localize_json(value: &mut serde_json::Value) {
    use serde_json::Value;
    if current() == Lang::En {
        return;
    }
    match value {
        Value::Object(map) => {
            for (key, v) in map.iter_mut() {
                if matches!(
                    key.as_str(),
                    "error" | "message" | "note" | "hint" | "warnings" | "errors"
                ) {
                    localize_strings(v);
                }
                localize_json(v);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(localize_json),
        _ => {}
    }
}

/// 翻译字符串，或者数组中的每个字符串。
fn localize_strings(value: &mut serde_json::Value) {
    use serde_json::Value;
    match value {
        Value::String(text) => *text = localize(std::mem::take(text)),
        Value::Array(items) => items.iter_mut().for_each(localize_strings),
        _ => {}
    }
}

/// 把运行时的消息（报错）译成当前的语言；当前为英文或找不到译文时原样返回。
pub fn localize(message: String) -> String {
    if current() == Lang::En {
        return message;
    }
    crate::messages_zh::translate(&message).unwrap_or(message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn detect(pairs: &[(&str, &str)], system: Option<&str>) -> Lang {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        Lang::detect_with(|key| map.get(key).cloned(), || system.map(str::to_string))
    }

    #[test]
    fn templates_capture_and_reorder() {
        let cat = [
            ("failed to write {}: {}", "写入 {} 失败：{}"),
            (
                "--start ({}) is after --end ({})",
                "--end（{1}）早于 --start（{0}）",
            ),
            ("message not found", "未找到该消息"),
        ];
        assert_eq!(
            translate_with(&cat, "failed to write a/b.txt: disk: full").as_deref(),
            Some("写入 a/b.txt 失败：disk: full")
        );
        assert_eq!(
            translate_with(&cat, "--start (2) is after --end (1)").as_deref(),
            Some("--end（1）早于 --start（2）")
        );
        assert_eq!(
            translate_with(&cat, "message not found").as_deref(),
            Some("未找到该消息")
        );
        assert_eq!(translate_with(&cat, "something else"), None);
    }

    #[test]
    fn unknown_locales_resolve_to_english() {
        assert_eq!(detect(&[], None), Lang::En, "nothing to go on");
        assert_eq!(
            detect(&[("LANG", "C")], Some("zh-CN")),
            Lang::En,
            "an explicit C locale is respected"
        );
        assert_eq!(detect(&[("LANG", "POSIX")], None), Lang::En);
        assert_eq!(detect(&[("LANG", "en_US.UTF-8")], None), Lang::En);
        assert_eq!(detect(&[("LANG", "ja_JP.UTF-8")], None), Lang::En);
    }

    #[test]
    fn chinese_locales_select_chinese() {
        for value in ["zh_CN.UTF-8", "zh_TW", "zh-HK", "zh", "ZH_cn", "zh-Hans-CN"] {
            assert_eq!(detect(&[("LANG", value)], None), Lang::Zh, "{value}");
        }
    }

    #[test]
    fn precedence_follows_posix() {
        assert_eq!(
            detect(&[("LANG", "zh_CN.UTF-8"), ("LC_ALL", "en_US.UTF-8")], None),
            Lang::En
        );
        assert_eq!(
            detect(&[("LANG", "en_US"), ("LC_MESSAGES", "zh_CN")], None),
            Lang::Zh
        );
        assert_eq!(
            detect(&[("LC_ALL", "C"), ("LANG", "zh_CN")], None),
            Lang::En
        );
        assert_eq!(detect(&[("LC_ALL", ""), ("LANG", "zh_CN")], None), Lang::Zh);
        assert_eq!(
            detect(&[("WEFLOW_LANG", "en"), ("LANG", "zh_CN")], Some("zh-CN")),
            Lang::En
        );
        assert_eq!(detect(&[("LANGUAGE", "zh_CN:en")], None), Lang::Zh);
    }

    #[test]
    fn follows_the_system_when_the_environment_is_silent() {
        assert_eq!(detect(&[], Some("zh-CN")), Lang::Zh);
        assert_eq!(detect(&[], Some("zh-Hans-CN")), Lang::Zh);
        assert_eq!(detect(&[], Some("zh")), Lang::Zh);
        assert_eq!(detect(&[], Some("en-US")), Lang::En);
        assert_eq!(detect(&[], Some("other")), Lang::En);
        assert_eq!(
            detect(&[("LC_ALL", "  ")], Some("zh-TW")),
            Lang::Zh,
            "blank variables do not count as set"
        );
        // 不论哪个方向，任何环境变量都优先于系统语言
        assert_eq!(detect(&[("LANG", "en_US.UTF-8")], Some("zh-CN")), Lang::En);
        assert_eq!(detect(&[("WEFLOW_LANG", "zh")], Some("en-US")), Lang::Zh);
    }

    #[test]
    fn apple_languages_output_is_parsed() {
        assert_eq!(
            first_apple_language("(\n    \"zh-Hans-CN\",\n    \"en-CN\"\n)\n").as_deref(),
            Some("zh-Hans-CN")
        );
        assert_eq!(first_apple_language("(\n    en\n)").as_deref(), Some("en"));
        assert_eq!(first_apple_language(""), None);
        assert_eq!(first_apple_language("(\n)"), None);
    }

    /// macOS 的显示语言是用户在「系统设置」里排在最前的语言：与导出的全局设置中 `AppleLanguages` 的第一项
    /// （由 `plutil` 读出）相同，没有设置语言时为 `None`。
    #[cfg(target_os = "macos")]
    #[test]
    fn the_macos_display_language_is_the_first_preferred_one() {
        use std::process::Command;

        let dir = weflow_native::fixture::TestDir::new("locale-apple-languages");
        let exported = dir.join("global.plist");
        let status = Command::new("defaults")
            .args(["export", "NSGlobalDomain"])
            .arg(&exported)
            .status()
            .unwrap();
        assert!(status.success(), "defaults export: {status}");
        let first = Command::new("plutil")
            .args(["-extract", "AppleLanguages.0", "raw", "-o", "-"])
            .arg(&exported)
            .output()
            .unwrap();
        let first = first
            .status
            .success()
            .then(|| String::from_utf8_lossy(&first.stdout).trim().to_string());
        assert_eq!(system_locale(), first);
    }
}
