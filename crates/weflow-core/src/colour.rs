//! 终端上文字的颜色和灰色，按终端声明能显示的颜色选择。
//!
//! 颜色表示结果（错误为红色，警告为黄色，成功为绿色），字重表示层次：标题加粗，正文用终端自己的颜色，
//! 标签和旁注为灰色。柔和的青色和柔和的黄色用来区分一行中的一部分（消息的种类、搜索的关键词），字重与正文相同。
//! 文字本身就表达了含义，所以没有颜色的文字（经管道输出、设了 `NO_COLOR`、终端不支持颜色）读起来也一样。

use std::sync::OnceLock;

/// 一个输出流能显示多少种颜色。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Depth {
    /// 纯文字：不是终端、设了 `NO_COLOR` 或 `TERM=dumb`。
    Plain,
    /// 每个彩色终端都有的 16 种颜色；灰色用亮黑色。
    Basic,
    /// 256 种或更多颜色；灰色用 256 色调色板中固定的灰色，主题不会像有时对亮黑色那样把它换成背景色。
    Extended,
}

/// 文字输出到哪个流。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stream {
    /// 标准输出。
    Stdout,
    /// 标准错误输出。
    Stderr,
}

/// 一段文字的作用，决定它怎样显示。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// 失败的标签：粗体红色。
    Error,
    /// 警告的标签：粗体黄色。
    Warning,
    /// 成功的部分：绿色。
    Success,
    /// 标题和表头：粗体。
    Strong,
    /// 标签、旁注和省略的部分：灰色。
    Muted,
    /// 区分一行中的一部分、又不引人注意的内容（消息的种类、条形图）：柔和的青色。
    Accent,
    /// 读者要找的或者还没看过的内容（搜索的关键词、未读消息）：柔和的黄色。
    Highlight,
}

/// 按一个输出流的颜色显示文字。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Paint {
    depth: Depth,
}

impl Paint {
    /// 不论哪个流，都用 `depth` 的颜色。
    pub const fn new(depth: Depth) -> Self {
        Self { depth }
    }

    /// 不论哪个流，都输出纯文字。
    pub const fn plain() -> Self {
        Self::new(Depth::Plain)
    }

    /// `stream` 能显示的颜色，每次运行只判断一次。
    pub fn of(stream: Stream) -> Self {
        static STDOUT: OnceLock<Depth> = OnceLock::new();
        static STDERR: OnceLock<Depth> = OnceLock::new();
        let cell = match stream {
            Stream::Stdout => &STDOUT,
            Stream::Stderr => &STDERR,
        };
        Self {
            depth: *cell.get_or_init(|| stream_depth(stream)),
        }
    }

    /// 是否完全不加颜色。
    pub fn is_plain(self) -> bool {
        self.depth == Depth::Plain
    }

    /// 按 `role` 显示的 `text`；不加颜色或 `text` 为空时原样返回。
    pub fn paint(self, role: Role, text: &str) -> String {
        let code = match (self.depth, role) {
            (Depth::Plain, _) => return text.to_string(),
            (_, Role::Error) => "1;31",
            (_, Role::Warning) => "1;33",
            (_, Role::Success) => "32",
            (_, Role::Strong) => "1",
            (Depth::Basic, Role::Muted) => "90",
            (Depth::Extended, Role::Muted) => "38;5;244",
            (Depth::Basic, Role::Accent) => "36",
            (Depth::Extended, Role::Accent) => "38;5;73",
            (Depth::Basic, Role::Highlight) => "33",
            (Depth::Extended, Role::Highlight) => "38;5;179",
        };
        if text.is_empty() {
            return String::new();
        }
        format!("\x1b[{code}m{text}\x1b[0m")
    }
}

/// `stream` 能显示的颜色：按环境变量判断（[`depth_from`]）；终端无法显示转义序列时为纯文字。
fn stream_depth(stream: Stream) -> Depth {
    use std::io::IsTerminal;
    let terminal = match stream {
        Stream::Stdout => std::io::stdout().is_terminal(),
        Stream::Stderr => std::io::stderr().is_terminal(),
    };
    let env = |name: &str| std::env::var(name).ok();
    let depth = depth_from(&env, terminal);
    // 无法显示转义序列的控制台会把它们原样打印出来
    if depth != Depth::Plain && terminal && !console_shows_escapes(stream) {
        return Depth::Plain;
    }
    depth
}

/// 按 <https://no-color.org> 和 <https://bixense.com/clicolors/> 的约定读出环境要求的颜色数：
/// `NO_COLOR` 关闭颜色；`CLICOLOR_FORCE` 或 `FORCE_COLOR` 即使输出流不是终端也打开颜色（`FORCE_COLOR=0` 或 `false`
/// 关闭颜色，为 `2` 或 `3` 时直接用 256 种以上的颜色）；其他情况下只有终端才有颜色，`CLICOLOR=0` 或 `TERM=dumb`
/// 时也没有。`COLORTERM=truecolor`、`24bit`，或 `TERM` 中含 `256color`、`direct` 时为 256 种或更多颜色，
/// Windows 控制台也是；不是 Windows、没有强制、又没有 `TERM` 时为纯文字。
fn depth_from(env: &dyn Fn(&str) -> Option<String>, terminal: bool) -> Depth {
    let set = |name: &str| env(name).filter(|v| !v.is_empty());
    if set("NO_COLOR").is_some() {
        return Depth::Plain;
    }
    let forced = match env("FORCE_COLOR").as_deref() {
        Some("0" | "false") => return Depth::Plain,
        Some("2" | "3") => return Depth::Extended,
        Some(_) => true,
        None => set("CLICOLOR_FORCE").is_some_and(|v| v != "0"),
    };
    if !forced && (!terminal || set("CLICOLOR").as_deref() == Some("0")) {
        return Depth::Plain;
    }
    let term = set("TERM").unwrap_or_default();
    if term == "dumb" && !forced {
        return Depth::Plain;
    }
    let colorterm = set("COLORTERM").unwrap_or_default();
    if matches!(colorterm.as_str(), "truecolor" | "24bit")
        || term.contains("256color")
        || term.contains("direct")
        || cfg!(windows)
    {
        Depth::Extended
    } else if term.is_empty() && !forced {
        Depth::Plain
    } else {
        Depth::Basic
    }
}

/// Windows 控制台要先请求才显示转义序列，其他终端总是显示。
#[cfg(windows)]
fn console_shows_escapes(stream: Stream) -> bool {
    use windows_sys::Win32::System::Console::{
        GetConsoleMode, GetStdHandle, SetConsoleMode, ENABLE_VIRTUAL_TERMINAL_PROCESSING,
        STD_ERROR_HANDLE, STD_OUTPUT_HANDLE,
    };
    let which = match stream {
        Stream::Stdout => STD_OUTPUT_HANDLE,
        Stream::Stderr => STD_ERROR_HANDLE,
    };
    // SAFETY: 对本进程自己的标准句柄调用控制台函数；`mode` 的生命周期长于写入它的调用
    unsafe {
        let handle = GetStdHandle(which);
        let mut mode = 0;
        GetConsoleMode(handle, &raw mut mode) != 0
            && (mode & ENABLE_VIRTUAL_TERMINAL_PROCESSING != 0
                || SetConsoleMode(handle, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING) != 0)
    }
}

/// Windows 以外的终端总是显示转义序列。
#[cfg(not(windows))]
fn console_shows_escapes(_stream: Stream) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn depth(pairs: &[(&str, &str)], terminal: bool) -> Depth {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let env = move |name: &str| {
            pairs
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.clone())
        };
        depth_from(&env, terminal)
    }

    #[test]
    fn a_terminal_gets_colours_and_a_pipe_does_not() {
        let basic = if cfg!(windows) {
            Depth::Extended
        } else {
            Depth::Basic
        };
        assert_eq!(depth(&[("TERM", "xterm")], true), basic);
        assert_eq!(depth(&[("TERM", "xterm-256color")], true), Depth::Extended);
        assert_eq!(
            depth(&[("TERM", "xterm"), ("COLORTERM", "truecolor")], true),
            Depth::Extended
        );
        assert_eq!(depth(&[("TERM", "xterm-256color")], false), Depth::Plain);
    }

    #[test]
    fn the_environment_turns_colours_off() {
        for env in [
            &[("TERM", "xterm-256color"), ("NO_COLOR", "1")][..],
            &[("TERM", "xterm-256color"), ("CLICOLOR", "0")],
            &[("TERM", "dumb")],
            &[("TERM", "xterm-256color"), ("FORCE_COLOR", "0")],
            &[("TERM", "xterm-256color"), ("FORCE_COLOR", "false")],
        ] {
            assert_eq!(depth(env, true), Depth::Plain, "{env:?}");
        }
        // 值为空的 NO_COLOR 不算设置了
        assert_ne!(
            depth(&[("TERM", "xterm-256color"), ("NO_COLOR", "")], true),
            Depth::Plain
        );
    }

    #[test]
    fn the_environment_forces_colours_onto_a_pipe() {
        assert_ne!(depth(&[("CLICOLOR_FORCE", "1")], false), Depth::Plain);
        assert_eq!(depth(&[("CLICOLOR_FORCE", "0")], false), Depth::Plain);
        assert_ne!(depth(&[("FORCE_COLOR", "1")], false), Depth::Plain);
        assert_eq!(depth(&[("FORCE_COLOR", "3")], false), Depth::Extended);
        // NO_COLOR 优先
        assert_eq!(
            depth(&[("FORCE_COLOR", "1"), ("NO_COLOR", "1")], false),
            Depth::Plain
        );
    }

    /// `TERM` 含 `direct` 时为 256 种以上的颜色；没有 `TERM` 的终端没有颜色，强制打开时用 16 种，
    /// `TERM=dumb` 也不例外。Windows 控制台总是 256 种以上。
    #[test]
    fn term_says_how_many_colours_a_terminal_has() {
        let elsewhere = |d| if cfg!(windows) { Depth::Extended } else { d };
        assert_eq!(depth(&[("TERM", "xterm-direct")], true), Depth::Extended);
        assert_eq!(depth(&[], true), elsewhere(Depth::Plain));
        assert_eq!(
            depth(&[("FORCE_COLOR", "1")], false),
            elsewhere(Depth::Basic)
        );
        assert_eq!(
            depth(&[("CLICOLOR_FORCE", "1"), ("TERM", "dumb")], false),
            elsewhere(Depth::Basic)
        );
    }

    #[test]
    fn plain_paint_leaves_text_alone() {
        let paint = Paint::plain();
        assert!(paint.is_plain());
        assert_eq!(paint.paint(Role::Error, "error:"), "error:");
        let basic = Paint::new(Depth::Basic);
        assert_eq!(
            basic.paint(Role::Error, "error:"),
            "\x1b[1;31merror:\x1b[0m"
        );
        assert_eq!(basic.paint(Role::Muted, "x"), "\x1b[90mx\x1b[0m");
        assert_eq!(basic.paint(Role::Muted, ""), "");
        let extended = Paint::new(Depth::Extended);
        assert_eq!(extended.paint(Role::Muted, "x"), "\x1b[38;5;244mx\x1b[0m");
        assert_eq!(basic.paint(Role::Accent, "x"), "\x1b[36mx\x1b[0m");
        assert_eq!(
            extended.paint(Role::Highlight, "x"),
            "\x1b[38;5;179mx\x1b[0m"
        );
        assert_eq!(paint.paint(Role::Highlight, "x"), "x");
    }
}
