//! URL 查询参数的百分号编码。

/// 把 `text` 写成 URL 查询参数的值：除了非保留字符（RFC 3986）以外的每个字节都写成 `%XX`，
/// 带 `+`、`&`、`#` 或 `=` 的值才能原样到达。
pub fn encode(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(char::from(b));
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// 把 [`encode`] 的结果解码回字节；有不是 `%XX` 的转义时为 `None`。
#[cfg(test)]
pub(crate) fn decode(text: &str) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    proptest! {
        #![proptest_config(crate::property_cases(256))]

        /// 编码的结果只含不保留的字符和 `%XX`，解码后与原文的字节相同，
        /// 所以 `&`、`=`、`#` 和非 ASCII 的文字都不会改变收到的参数。
        #[test]
        fn any_text_encodes_to_safe_characters_that_decode_back(text in "\\PC{0,40}") {
            let encoded = encode(&text);
            prop_assert!(encoded.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.~%".contains(&b)), "{}", encoded);
            prop_assert_eq!(decode(&encoded), Some(text.into_bytes()));
        }
    }
}
