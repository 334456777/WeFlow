//! 无符号 ID 的十进制写法。

/// 十进制、不带前导零的无符号 ID（小数取整数部分）；为空、不是数字，或取整后不是正数时为 `None`。
pub fn unsigned_token(value: &str) -> Option<String> {
    let raw = value.trim();
    if !raw.is_empty() && raw.bytes().all(|b| b.is_ascii_digit()) {
        let digits = raw.trim_start_matches('0');
        return (!digits.is_empty()).then(|| digits.to_string());
    }
    match raw.parse::<f64>() {
        // f64 的 `{}` 不用指数写法，整数值打印出来没有小数部分
        Ok(n) if n.is_finite() && n >= 1.0 => Some(format!("{}", n.floor())),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    proptest::proptest! {
        #![proptest_config(crate::property_cases(256))]

        /// 任意正的 ID，前导零、空白和小数部分不影响读出的数字，一位也不丢；读出的再读一次不变。
        #[test]
        fn any_id_keeps_every_digit(
            id in 1..u64::MAX,
            zeros in "0{0,3}",
            space in " {0,2}",
            text in "\\PC{0,12}",
        ) {
            let want = Some(id.to_string());
            proptest::prop_assert_eq!(&unsigned_token(&format!("{space}{zeros}{id}{space}")), &want);
            let small = id % (1 << 52) + 1;
            proptest::prop_assert_eq!(unsigned_token(&format!("{small}.0")), Some(small.to_string()));
            if let Some(token) = unsigned_token(&text) {
                proptest::prop_assert!(token.bytes().all(|b| b.is_ascii_digit()) && !token.starts_with('0'), "{}", token);
                proptest::prop_assert_eq!(unsigned_token(&token), Some(token));
            }
        }
    }
}
