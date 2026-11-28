//! 代码交给错误构造函数的每个英文报错（`AppError::runtime("…")`、`ImageResult::fail("…", …)`，
//! 或交给它们的 `format!` 模板），以及命令 API 自己回答的报错（`error_response`），在对照表中都有中文条目，
//! 这样中文环境下运行时不会显示英文。

use std::path::{Path, PathBuf};

use super::translate;

/// 报错会显示给人看的构造函数：类型、函数，以及报错是否在错误码之后。
const CONSTRUCTORS: &[(&str, &str, bool)] = &[
    ("AppError", "runtime", false),
    ("AppError", "not_found", false),
    ("AppError", "usage", false),
    ("AppError", "config", false),
    ("AppError", "native", false),
    ("AppError", "new", true),
    ("ImageResult", "fail", false),
    // `ImageResult` 自己的方法这样调用 `fail`
    ("Self", "fail", false),
];

/// 命令 API 中自己回答错误的函数（#1090），以及报错之前有几个参数：`error_response(status, code, message)`，
/// 以及给它传自己的报错的那些函数。报错参数中的每个字面量都算，
/// 例如 `busy_with(if task { "…" } else { "…" }, …)` 给出两个中的一个。
const ANSWERS: &[(&str, usize)] = &[("error_response", 2), ("bad_request", 0), ("busy_with", 0)];

/// 占位符中放着对照表要匹配的短语的模板，按顺序给出每个占位符的值：那里填普通的示例，会得到代码从不给出的报错。
const FILLS: &[(&str, &[&str])] = &[
    ("the WebUI package is refused: {what}", &["`a` is a link"]),
    (
        "unknown media kind: {other}; use {kinds}",
        &["x", "image, voice, video, emoji, file, avatar or all"],
    ),
    (
        "invalid value '{text}' for {key}; use {}",
        &["x", "ai_model_api_format", "openai or anthropic"],
    ),
];

/// 不会显示给人看的报错，以及原因。
const NOT_SHOWN: &[(&str, &str)] = &[];

/// Rust 源码中的一个词法单元，只区分到找报错所需的程度。
#[derive(Debug, PartialEq)]
enum Token {
    /// 字符串字面量，已解开转义。
    Str(String),
    /// 标识符、关键字或数字。
    Word(String),
    /// 空白以外的其他字符。
    Punct(char),
}

/// `source` 中的词法单元，每个附上它开始的行号；注释和字符字面量不算。
fn lex(source: &str) -> Vec<(usize, Token)> {
    let chars: Vec<char> = source.chars().filter(|c| *c != '\r').collect();
    let mut tokens = Vec::new();
    let mut line = 1;
    let mut i = 0;
    while let Some(&c) = chars.get(i) {
        let start = i;
        let next = chars.get(i + 1).copied();
        if c == '/' && next == Some('/') {
            while chars.get(i).is_some_and(|c| *c != '\n') {
                i += 1;
            }
        } else if c == '/' && next == Some('*') {
            let mut depth = 0usize;
            while i < chars.len() {
                if chars[i] == '/' && chars.get(i + 1) == Some(&'*') {
                    depth += 1;
                    i += 2;
                } else if chars[i] == '*' && chars.get(i + 1) == Some(&'/') {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    i += 1;
                }
            }
        } else if c == '"' {
            let (text, end) = quoted(&chars, i + 1);
            tokens.push((line, Token::Str(text)));
            i = end;
        } else if c == '\'' {
            // 字符字面量，或者生命周期的引号
            if next == Some('\\') {
                i += 3;
                while chars.get(i).is_some_and(|c| *c != '\'') {
                    i += 1;
                }
                i += 1;
            } else if chars.get(i + 2) == Some(&'\'') {
                i += 3;
            } else {
                tokens.push((line, Token::Punct(c)));
                i += 1;
            }
        } else if c.is_alphanumeric() || c == '_' {
            while chars
                .get(i)
                .is_some_and(|c| c.is_alphanumeric() || *c == '_')
            {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            let hashes = chars[i..].iter().take_while(|c| **c == '#').count();
            let quote_after_hashes = chars.get(i + hashes) == Some(&'"');
            match word.as_str() {
                "r" | "br" if quote_after_hashes => {
                    let (text, end) = raw(&chars, i + hashes + 1, hashes);
                    tokens.push((line, Token::Str(text)));
                    i = end;
                }
                "b" if hashes == 0 && quote_after_hashes => {
                    let (text, end) = quoted(&chars, i + 1);
                    tokens.push((line, Token::Str(text)));
                    i = end;
                }
                _ => tokens.push((line, Token::Word(word))),
            }
        } else {
            if !c.is_whitespace() {
                tokens.push((line, Token::Punct(c)));
            }
            i += 1;
        }
        let end = i.min(chars.len());
        line += chars[start..end].iter().filter(|c| **c == '\n').count();
    }
    tokens
}

/// 内容从 `i` 开始的字符串字面量的文字，以及结束引号之后的位置。
fn quoted(chars: &[char], mut i: usize) -> (String, usize) {
    let mut text = String::new();
    while let Some(&c) = chars.get(i) {
        i += 1;
        match c {
            '"' => break,
            '\\' => {
                let Some(&escaped) = chars.get(i) else {
                    break;
                };
                i += 1;
                match escaped {
                    'n' => text.push('\n'),
                    't' => text.push('\t'),
                    'r' => text.push('\r'),
                    '0' => text.push('\0'),
                    'x' => {
                        let end = (i + 2).min(chars.len());
                        let hex: String = chars[i..end].iter().collect();
                        text.extend(u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32));
                        i = end;
                    }
                    'u' => {
                        let close = chars[i..]
                            .iter()
                            .position(|c| *c == '}')
                            .map_or(chars.len(), |p| i + p);
                        let hex: String = chars[(i + 1).min(close)..close].iter().collect();
                        text.extend(u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32));
                        i = close + 1;
                    }
                    // 续行：换行和它后面的缩进不算在文字中
                    '\n' => {
                        while chars.get(i).is_some_and(|c| c.is_whitespace()) {
                            i += 1;
                        }
                    }
                    other => text.push(other),
                }
            }
            other => text.push(other),
        }
    }
    (text, i)
}

/// 带 `hashes` 个 `#`、内容从 `start` 开始的原始字符串字面量的文字，以及它之后的位置。
fn raw(chars: &[char], start: usize, hashes: usize) -> (String, usize) {
    let closes = |at: usize| {
        chars[at] == '"'
            && chars[at + 1..]
                .iter()
                .take(hashes)
                .filter(|c| **c == '#')
                .count()
                == hashes
    };
    match (start..chars.len()).find(|at| closes(*at)) {
        Some(end) => (chars[start..end].iter().collect(), end + 1 + hashes),
        None => (
            chars[start.min(chars.len())..].iter().collect(),
            chars.len(),
        ),
    }
}

fn is_punct(token: Option<&(usize, Token)>, c: char) -> bool {
    matches!(token, Some((_, Token::Punct(p))) if *p == c)
}

fn is_word(token: Option<&(usize, Token)>, word: &str) -> bool {
    matches!(token, Some((_, Token::Word(w))) if w == word)
}

/// 从 `i` 开始的项之后的位置：括号外的 `;` 之后，或者它的花括号之后。
fn item_end(tokens: &[(usize, Token)], mut i: usize) -> usize {
    let mut depth = 0usize;
    while let Some((_, token)) = tokens.get(i) {
        i += 1;
        match token {
            Token::Punct('(' | '[') => depth += 1,
            Token::Punct(')' | ']') => depth = depth.saturating_sub(1),
            Token::Punct(';') if depth == 0 => break,
            Token::Punct('{') => {
                let mut braces = 1usize;
                while let Some((_, token)) = tokens.get(i) {
                    i += 1;
                    match token {
                        Token::Punct('{') => braces += 1,
                        Token::Punct('}') => braces -= 1,
                        _ => {}
                    }
                    if braces == 0 {
                        break;
                    }
                }
                if depth == 0 {
                    break;
                }
            }
            _ => {}
        }
    }
    i
}

/// 去掉标了 `#[cfg(test)]` 的项（测试模块和测试辅助代码）后的 `tokens`。
fn without_tests(tokens: Vec<(usize, Token)>) -> Vec<(usize, Token)> {
    let mut test = vec![false; tokens.len()];
    let mut i = 0;
    while i < tokens.len() {
        let marked = is_punct(tokens.get(i), '#')
            && is_punct(tokens.get(i + 1), '[')
            && is_word(tokens.get(i + 2), "cfg")
            && is_punct(tokens.get(i + 3), '(')
            && is_word(tokens.get(i + 4), "test")
            && is_punct(tokens.get(i + 5), ')')
            && is_punct(tokens.get(i + 6), ']');
        if marked {
            let end = item_end(&tokens, i + 7);
            test[i..end].fill(true);
            i = end;
        } else {
            i += 1;
        }
    }
    tokens
        .into_iter()
        .zip(test)
        .filter_map(|(token, test)| (!test).then_some(token))
        .collect()
}

/// 交给某个 [`CONSTRUCTORS`] 的报错。
#[derive(Debug)]
struct Message {
    /// 写在源码中的字面量：`format!` 的模板，或者报错本身。
    literal: String,
    /// 报错：填好占位符的模板。
    text: String,
    /// 所在的文件和行。
    place: String,
}

/// `format!` 模板按顺序在占位符中填入 `fills`、其余填 `X` 后得到的报错；
/// 模板中只有占位符、没有自己的文字时为 `None`。
fn render(template: &str, fills: &[&str]) -> Option<String> {
    let mut text = String::new();
    let mut words = false;
    let mut filled = 0;
    let mut chars = template.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' | '}' if chars.peek() == Some(&c) => {
                chars.next();
                text.push(c);
            }
            '{' => {
                chars.by_ref().find(|c| *c == '}');
                text.push_str(fills.get(filled).copied().unwrap_or("X"));
                filled += 1;
            }
            c => {
                words |= c.is_alphabetic();
                text.push(c);
            }
        }
    }
    words.then_some(text)
}

/// 从 `at` 开始的词法单元是否是 `format!(`。
fn is_format(tokens: &[(usize, Token)], at: usize) -> bool {
    is_word(tokens.get(at), "format")
        && is_punct(tokens.get(at + 1), '!')
        && is_punct(tokens.get(at + 2), '(')
}

/// 交给类型为 `i` 处的词 `ty` 的某个 [`CONSTRUCTORS`] 的字面量，以及它是不是 `format!` 的模板；
/// 那里没有这样的调用、或者没有传字面量时为 `None`。
fn constructed(tokens: &[(usize, Token)], i: usize, ty: &str) -> Option<(String, bool)> {
    let &(_, _, coded) = CONSTRUCTORS
        .iter()
        .find(|(t, f, _)| *t == ty && is_word(tokens.get(i + 3), f))?;
    if !(is_punct(tokens.get(i + 1), ':')
        && is_punct(tokens.get(i + 2), ':')
        && is_punct(tokens.get(i + 4), '('))
    {
        return None;
    }
    let mut at = i + 5;
    if coded {
        if !(matches!(tokens.get(at), Some((_, Token::Str(_))))
            && is_punct(tokens.get(at + 1), ','))
        {
            return None;
        }
        at += 2;
    }
    let formatted = is_format(tokens, at);
    if formatted {
        at += 3;
    }
    match tokens.get(at) {
        Some((_, Token::Str(literal))) => Some((literal.clone(), formatted)),
        _ => None,
    }
}

/// 从 `at` 开始的参数结束处的 `,` 或右括号的位置。
fn argument_end(tokens: &[(usize, Token)], mut at: usize) -> usize {
    let mut depth = 0usize;
    while let Some((_, token)) = tokens.get(at) {
        match token {
            Token::Punct(')' | ']' | '}' | ',') if depth == 0 => break,
            Token::Punct('(' | '[' | '{') => depth += 1,
            Token::Punct(')' | ']' | '}') => depth -= 1,
            _ => {}
        }
        at += 1;
    }
    at
}

/// 调用名称在 `i` 处的某个 [`ANSWERS`] 时，作为跳过 `skip` 个参数之后的报错传入的字面量，
/// 每个附上它是不是 `format!` 的模板；函数的定义处为空。
fn answered(tokens: &[(usize, Token)], i: usize, skip: usize) -> Vec<(String, bool)> {
    let defined = i
        .checked_sub(1)
        .is_some_and(|before| is_word(tokens.get(before), "fn"));
    if defined || !is_punct(tokens.get(i + 1), '(') {
        return Vec::new();
    }
    let mut start = i + 2;
    for _ in 0..skip {
        start = argument_end(tokens, start);
        if !is_punct(tokens.get(start), ',') {
            return Vec::new();
        }
        start += 1;
    }
    let borrowed = usize::from(is_punct(tokens.get(start), '&'));
    if is_format(tokens, start + borrowed) {
        return match tokens.get(start + borrowed + 3) {
            Some((_, Token::Str(template))) => vec![(template.clone(), true)],
            _ => Vec::new(),
        };
    }
    let end = argument_end(tokens, start);
    tokens
        .get(start..end)
        .unwrap_or_default()
        .iter()
        .filter_map(|(_, token)| match token {
            Token::Str(literal) => Some((literal.clone(), false)),
            _ => None,
        })
        .collect()
}

/// `place` 处 `literal` 的 [`Message`]：字面量本身；是 `format!` 的模板时为填好占位符的模板；
/// 只有占位符的模板为 `None`。
fn message(literal: String, formatted: bool, place: String) -> Option<Message> {
    let text = if formatted {
        let fills = FILLS
            .iter()
            .find(|(template, _)| *template == literal)
            .map_or(&[][..], |(_, fills)| fills);
        render(&literal, fills)?
    } else {
        literal.clone()
    };
    Some(Message {
        literal,
        text,
        place,
    })
}

/// `source`（`place` 处的文件）在测试以外交给 [`CONSTRUCTORS`] 和 [`ANSWERS`] 的报错。
fn messages_in(place: &str, source: &str) -> Vec<Message> {
    let tokens = without_tests(lex(source));
    let mut messages = Vec::new();
    for (i, (line, token)) in tokens.iter().enumerate() {
        let Token::Word(word) = token else {
            continue;
        };
        let given = match ANSWERS.iter().find(|(name, _)| name == word) {
            Some(&(_, skip)) => answered(&tokens, i, skip),
            None => constructed(&tokens, i, word).into_iter().collect(),
        };
        messages.extend(given.into_iter().filter_map(|(literal, formatted)| {
            message(literal, formatted, format!("{place}:{line}"))
        }));
    }
    messages
}

/// `dir` 下除测试文件以外的 `.rs` 文件，按顺序排列。
fn rust_files(dir: &Path, files: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        if path.is_dir() {
            rust_files(&path, files);
        } else if name.ends_with(".rs") && !name.ends_with("tests.rs") {
            files.push(path);
        }
    }
}

/// `source`（`place` 处的文件）在测试以外只写出 [`CONSTRUCTORS`] 的名字而不调用它的地方，
/// 例如 `.map_err(AppError::usage)`（#1154）：报错在别处生成为扫描看不到的 `String`，
/// 就没有检查能确认对照表中有它的中文。
fn named_without_a_message(place: &str, source: &str) -> Vec<String> {
    let tokens = without_tests(lex(source));
    tokens
        .iter()
        .enumerate()
        .filter_map(|(i, (line, token))| {
            let Token::Word(ty) = token else {
                return None;
            };
            let named = CONSTRUCTORS
                .iter()
                .any(|(t, f, _)| t == ty && is_word(tokens.get(i + 3), f))
                && is_punct(tokens.get(i + 1), ':')
                && is_punct(tokens.get(i + 2), ':');
            (named && !is_punct(tokens.get(i + 4), '(')).then(|| format!("{place}:{line}"))
        })
        .collect()
}

/// 工作区各个 crate 中除测试文件以外的每个 `.rs` 文件，写成位置（`weflow-core/src/x.rs`）和源码。
fn workspace_sources() -> Vec<(String, String)> {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut files = Vec::new();
    for krate in ["weflow-cli", "weflow-core", "weflow-native"] {
        rust_files(&crates.join(krate).join("src"), &mut files);
    }
    files
        .iter()
        .map(|path| {
            let source = std::fs::read_to_string(path).unwrap();
            let place = path
                .strip_prefix(&crates)
                .unwrap_or(path)
                .display()
                .to_string();
            (place.replace('\\', "/"), source)
        })
        .collect()
}

/// 工作区各个 crate 交给 [`CONSTRUCTORS`] 和 [`ANSWERS`] 的报错。
fn workspace_messages() -> Vec<Message> {
    workspace_sources()
        .iter()
        .flat_map(|(place, source)| messages_in(place, source))
        .collect()
}

/// 报错在哪里生成，就在哪里交给构造函数，这样扫描才能看到它（#1154）。
#[test]
fn no_constructor_is_handed_a_message_made_elsewhere() {
    let named: Vec<String> = workspace_sources()
        .iter()
        .flat_map(|(place, source)| named_without_a_message(place, source))
        .collect();
    assert!(
        named.is_empty(),
        "give the constructor the message's literal (`AppError::usage(format!(\"…\"))`) rather than its name, so \
         that its Chinese is checked: {named:#?}"
    );
}

#[test]
fn finds_a_constructor_named_without_a_message() {
    let source = r#"
        fn parse(s: &str) -> AppResult<i64> {
            s.parse().map_err(AppError::usage)?;
            let fail = ImageResult::fail;
            Err(AppError::usage("called"))?;
            s.parse().map_err(|_| AppError::runtime(format!("called {s}")))
        }
        #[cfg(test)]
        mod tests {
            fn t() { let _ = x.map_err(AppError::runtime); }
        }
    "#;
    assert_eq!(
        named_without_a_message("x.rs", source),
        ["x.rs:3", "x.rs:4"]
    );
}

#[test]
fn every_message_given_to_an_error_is_in_the_catalog() {
    let messages = workspace_messages();
    // 扫描找不到构造函数或回答时，没有可检查的报错也会通过，所以先确认找到了这两个
    for (literal, file) in [
        ("the video has no thumbnail or cover", "reads.rs"),
        ("no such job", "serve_api/job_routes.rs"),
    ] {
        assert!(
            messages.iter().any(|m| m.literal == literal),
            "the scan found {} messages, but not the one of {file}",
            messages.len()
        );
    }
    let untranslated: Vec<String> = messages
        .iter()
        .filter(|m| !NOT_SHOWN.iter().any(|(literal, _)| *literal == m.literal))
        .filter(|m| translate(&m.text).is_none())
        .map(|m| format!("{}: {:?}", m.place, m.literal))
        .collect();
    assert!(untranslated.is_empty(), "no Chinese for {untranslated:#?}");
}

/// [`FILLS`] 或 [`NOT_SHOWN`] 中代码已不再给出的报错的条目，再也用不上了。
#[test]
fn every_fill_and_exception_names_a_message_in_the_source() {
    let messages = workspace_messages();
    let listed = FILLS
        .iter()
        .map(|(literal, _)| *literal)
        .chain(NOT_SHOWN.iter().map(|(literal, _)| *literal));
    let stale: Vec<&str> = listed
        .filter(|literal| !messages.iter().any(|m| m.literal == *literal))
        .collect();
    assert!(stale.is_empty(), "no message in the source for {stale:#?}");
}

#[test]
fn finds_the_messages_but_those_of_tests() {
    let source = r##"
        // AppError::runtime("in a comment")
        fn run() -> AppResult<()> {
            let brace = '{';
            let quote = '"';
            let _ = r#"AppError::runtime("in a raw string")"#;
            Err(AppError::usage("plain"))?;
            Err(AppError::not_found(format!("templated {name}: {}", "x")))?;
            Err(AppError::new("busy", "coded \"quoted\" \
                 and continued", 9))?;
            Err(AppError::runtime(format!("{err:#}")))?;
            ImageResult::fail("image result", "not_found");
            Err(crate::error::AppError::config(
                "on its own line",
            ))
        }
        #[cfg(test)]
        fn helper() { AppError::runtime("test helper"); }
        #[cfg(test)]
        #[expect(clippy::unwrap_used, reason = "tests")]
        mod tests {
            fn t() { AppError::runtime("in a test {"); }
        }
        fn after() -> AppError { AppError::native("after the tests") }
        fn own() -> Self { Self::fail("by its own method", "not_found") }
        fn error_response(status: StatusCode, code: &str, message: &str) -> Response { todo!() }
        fn answers(task: bool) {
            error_response(StatusCode::NOT_FOUND, "not_found", "answered");
            super::error_response(StatusCode::OK, "busy", &format!("answered {what}"));
            bad_request(&message);
            busy_with(if task { "one" } else { "other" }, if task { "5" } else { "1" });
        }
    "##;
    let found: Vec<(String, String)> = messages_in("x.rs", source)
        .into_iter()
        .map(|m| (m.text, m.place))
        .collect();
    let want = [
        ("plain", "x.rs:7"),
        ("templated X: X", "x.rs:8"),
        ("coded \"quoted\" and continued", "x.rs:9"),
        ("image result", "x.rs:12"),
        ("on its own line", "x.rs:13"),
        ("after the tests", "x.rs:24"),
        ("by its own method", "x.rs:25"),
        ("answered", "x.rs:28"),
        ("answered X", "x.rs:29"),
        ("one", "x.rs:31"),
        ("other", "x.rs:31"),
    ];
    assert_eq!(
        found,
        want.map(|(text, place)| (text.to_string(), place.to_string()))
    );
}

#[test]
fn templates_take_their_fills_in_order() {
    assert_eq!(
        render("a {} b {name:#} c {{literal}}", &["one"]).as_deref(),
        Some("a one b X c {literal}")
    );
    assert_eq!(render("{err:#}", &[]), None);
}
