//! 不能为负的参数的取值解析器：计数和 Unix 秒的时间，如 `--limit`、`--offset`、`--since`、`--start`、`--end`。
//!
//! 每个解析器都用 clap 自己的措辞 `-1 is not in 0..=<the largest>` 拒绝负数，
//! 终端和命令 API 都把它当作用法错误回答。用了这些解析器的参数同时设置 `allow_negative_numbers`，
//! `--limit -1` 才会交给解析器，而不是被当成一个选项。
//! 有上下限的计数用 [`usize_in`]，它以同样的措辞拒绝，写出的是这两个界限。

use std::ops::RangeInclusive;

use clap::builder::RangedI64ValueParser;

/// 0 或更大、在 `i32` 范围内的整数。
pub(crate) fn non_negative_i32() -> RangedI64ValueParser<i32> {
    clap::value_parser!(i32).range(0..)
}

/// 0 或更大、在 `i64` 范围内的整数。写明最大值，范围才会像其他宽度那样写成 `0..=<the largest>`。
pub(crate) fn non_negative_i64() -> RangedI64ValueParser<i64> {
    clap::value_parser!(i64).range(0..=i64::MAX)
}

/// 0 或更大、在 `usize` 范围内的整数，拒绝时的措辞与 [`non_negative_i32`] 相同。
pub(crate) fn non_negative_usize(text: &str) -> Result<usize, String> {
    text.parse::<usize>()
        .map_err(|err| match text.parse::<i64>() {
            Ok(number) if number < 0 => format!("{number} is not in 0..={}", usize::MAX),
            _ => err.to_string(),
        })
}

/// 有上下限的计数的解析器，接受 `range` 中的整数。范围之外的整数不论大小和正负，
/// 都以 `<number> is not in <first>..=<last>` 拒绝，与 clap 自己的整数解析器写范围的措辞相同。
pub(crate) fn usize_in(
    range: RangeInclusive<usize>,
) -> impl Fn(&str) -> Result<usize, String> + Clone + Send + Sync + 'static {
    move |text| {
        let refusal =
            |shown: &str| format!("{shown} is not in {}..={}", range.start(), range.end());
        match text.parse::<usize>() {
            Ok(number) if range.contains(&number) => Ok(number),
            Ok(number) => Err(refusal(&number.to_string())),
            Err(err) => {
                // 超出 `usize` 或小于 0 的数仍然是数，报告它不在范围内
                let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
                if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                    Err(refusal(text.strip_prefix('+').unwrap_or(text)))
                } else {
                    Err(err.to_string())
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::builder::ValueParser;
    use clap::{Arg, Command};

    /// 参数用 `parser` 解析时，clap 对 `value` 给出的报错；接受 `value` 时为 `None`。
    fn refusal(parser: impl Into<ValueParser>, value: &str) -> Option<String> {
        let command = Command::new("t").arg(
            Arg::new("n")
                .long("n")
                .allow_negative_numbers(true)
                .value_parser(parser.into()),
        );
        let arg = format!("--n={value}");
        command
            .try_get_matches_from(["t", arg.as_str()])
            .err()
            .map(|err| err.to_string())
    }

    #[test]
    fn a_negative_number_is_out_of_range_in_every_width() {
        assert!(refusal(non_negative_i32(), "-1")
            .unwrap()
            .contains("-1 is not in 0..=2147483647"));
        assert!(refusal(non_negative_i64(), "-5")
            .unwrap()
            .contains("-5 is not in 0..=9223372036854775807"));
        assert!(refusal(non_negative_usize, "-7")
            .unwrap()
            .contains(&format!("-7 is not in 0..={}", usize::MAX)));
    }

    #[test]
    fn whole_numbers_of_0_or_more_are_taken_and_other_text_is_not() {
        for value in ["0", "7", "+3", "2147483647"] {
            assert_eq!(refusal(non_negative_i32(), value), None, "{value}");
            assert_eq!(refusal(non_negative_i64(), value), None, "{value}");
            assert_eq!(refusal(non_negative_usize, value), None, "{value}");
        }
        for value in ["abc", "", "1.5", "2147483648"] {
            assert!(refusal(non_negative_i32(), value).is_some(), "{value}");
        }
        for value in ["abc", "", "1.5", "-"] {
            assert!(refusal(non_negative_i64(), value).is_some(), "{value}");
            assert!(refusal(non_negative_usize, value).is_some(), "{value}");
        }
    }

    #[test]
    fn a_whole_number_outside_the_range_is_refused_with_the_range_at_any_size() {
        let in_page = || usize_in(1..=100);
        for value in ["1", "50", "100", "+7"] {
            assert_eq!(refusal(in_page(), value), None, "{value}");
        }
        for (value, shown) in [
            ("0", "0"),
            ("101", "101"),
            ("-1", "-1"),
            ("+0", "0"),
            ("-0", "-0"),
            ("99999999999", "99999999999"),
            (
                "999999999999999999999999999999",
                "999999999999999999999999999999",
            ),
            (
                "-999999999999999999999999999999",
                "-999999999999999999999999999999",
            ),
        ] {
            let said = refusal(in_page(), value).unwrap_or_else(|| panic!("{value} was taken"));
            assert!(
                said.contains(&format!("{shown} is not in 1..=100")),
                "{value}: {said}"
            );
        }
        // 不是整数的文字，与其他计数一样拒绝
        for value in ["abc", "", "1.5", "-", "+", "1e2"] {
            let said = refusal(in_page(), value).unwrap_or_else(|| panic!("{value:?} was taken"));
            assert!(!said.contains("is not in"), "{value:?}: {said}");
        }
    }
}
