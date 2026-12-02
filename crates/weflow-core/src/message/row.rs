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
