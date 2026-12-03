//! 把十六进制文字解码成字节：两个字符一个字节，大写小写都可以。
//!
//! 数字按字符判断，不用 `u8::from_str_radix`：它接受开头的 `+`，`+f` 会解成 15（#1600）。
//! 编码成十六进制的是 [`crate::db::hex`]。

/// 十六进制数字 `digit` 的值；不是十六进制数字时为 `None`。
#[inline]
fn value(digit: u8) -> Option<u8> {
    let value = char::from(digit).to_digit(16)?;
    u8::try_from(value).ok()
}

/// 两个十六进制数字表示的字节；有一个不是十六进制数字时为 `None`。
#[inline]
#[must_use]
pub fn byte(high: u8, low: u8) -> Option<u8> {
    match (value(high), value(low)) {
        (Some(high), Some(low)) => Some((high << 4) | low),
        _ => None,
    }
}

/// `text` 表示的字节；长度为奇数或含有不是十六进制数字的字符时为 `None`。
#[must_use]
pub fn decode(text: &[u8]) -> Option<Vec<u8>> {
    let (pairs, []) = text.as_chunks::<2>() else {
        return None;
    };
    let mut bytes = Vec::with_capacity(pairs.len());
    for &[high, low] in pairs {
        bytes.push(byte(high, low)?);
    }
    Some(bytes)
}

/// `text` 表示的恰好 `N` 个字节；长度不是 `2 * N` 或含有不是十六进制数字的字符时为 `None`。
#[must_use]
pub fn decode_array<const N: usize>(text: &[u8]) -> Option<[u8; N]> {
    let (pairs, []) = text.as_chunks::<2>() else {
        return None;
    };
    let pairs: &[[u8; 2]; N] = pairs.try_into().ok()?;
    let mut bytes = [0; N];
    for (out, &[high, low]) in bytes.iter_mut().zip(pairs) {
        *out = byte(high, low)?;
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::db::hex;

    #[test]
    fn a_byte_is_two_hex_digits_and_nothing_else() {
        for high in 0..=u8::MAX {
            for low in 0..=u8::MAX {
                let pair = [high, low];
                // 只有十六进制数字时 `from_str_radix` 的结果是对的
                let want = pair
                    .iter()
                    .all(u8::is_ascii_hexdigit)
                    .then(|| u8::from_str_radix(std::str::from_utf8(&pair).unwrap(), 16).unwrap());
                assert_eq!(byte(high, low), want, "{pair:?}");
            }
        }
        assert_eq!(byte(b'+', b'f'), None);
    }

    #[test]
    fn the_length_must_fit() {
        assert_eq!(decode(b""), Some(Vec::new()));
        assert_eq!(decode(b"0"), None);
        assert_eq!(decode(b"000"), None);
        assert_eq!(decode_array(b""), Some([]));
        assert_eq!(decode_array(b"0aFF"), Some([0x0a, 0xff]));
        assert_eq!(decode_array::<2>(b"0aF"), None, "odd length");
        assert_eq!(decode_array::<2>(b"0a"), None, "too short");
        assert_eq!(decode_array::<2>(b"0aFF00"), None, "too long");
    }

    proptest! {
        #![proptest_config(crate::property_cases(256))]

        /// 任意字节写成的十六进制读回的就是它，大写小写都一样；其中一个字符换成不是十六进制数字的就读不出来。
        #[test]
        fn any_bytes_read_back(
            bytes in any::<[u8; 16]>(),
            at in 0..32usize,
            other in any::<u8>().prop_filter("a hex digit", |b| !b.is_ascii_hexdigit()),
        ) {
            let text = hex(&bytes);
            for text in [text.to_uppercase(), text.clone()] {
                prop_assert_eq!(decode(text.as_bytes()), Some(bytes.to_vec()));
                prop_assert_eq!(decode_array(text.as_bytes()), Some(bytes));
            }
            let mut text = text.into_bytes();
            text[at] = other;
            prop_assert_eq!(decode(&text), None);
            prop_assert_eq!(decode_array::<16>(&text), None);
        }

        /// 任意文字只在长度为偶数、字符都是十六进制数字时解得出来，再写成十六进制就是原来的文字（小写）。
        #[test]
        fn any_text_decodes_only_to_what_it_says(text in "[0-9a-fA-F]{0,8}|[0-9a-fA-F+é]{0,8}") {
            let valid = text.len() % 2 == 0 && text.bytes().all(|b| b.is_ascii_hexdigit());
            let bytes = decode(text.as_bytes());
            prop_assert_eq!(bytes.as_deref().map(hex), valid.then(|| text.to_lowercase()), "{}", text);
        }
    }
}
