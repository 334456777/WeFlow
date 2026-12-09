//! 消息行的 `packed_info_data`：微信写在这一列的 protobuf，只读出用到的字段。
//!
//! 语音在微信里「转文字」后，转出的文字写在这一列（#1714）：顶层的字段 5 是嵌套的消息，其中的字段 2 是
//! UTF-8 文字。没有转过文字的语音只有字段 1、2 两个整数。

/// 语音行的 `packed_info_data` 中转出的文字：顶层字段 5 中的字段 2。
///
/// 没有这个字段、不是合法的 protobuf、不是 UTF-8 或只有空白时为 `None`。字段出现多次时取最后一次，
/// 与 protobuf 合并消息的规则相同。
pub(crate) fn voice_transcript(packed_info: &[u8]) -> Option<String> {
    let mut text = None;
    for field in Fields(packed_info) {
        let Field {
            number: 5,
            bytes: Some(inner),
        } = field.ok()?
        else {
            continue;
        };
        for field in Fields(inner) {
            if let Field {
                number: 2,
                bytes: Some(t),
            } = field.ok()?
            {
                text = Some(t);
            }
        }
    }
    let text = std::str::from_utf8(text?).ok()?;
    (!text.trim().is_empty()).then(|| text.to_owned())
}

/// 读不下去的 protobuf：截断的、varint 过长的、字段号为 0 的，或线类型是已废弃的组（3、4）和不存在的 6、7。
#[derive(Debug)]
struct Malformed;

/// protobuf 的一个字段：字段号和长度前缀类型的内容；整数和定长类型的字段没有内容。
struct Field<'a> {
    number: u64,
    bytes: Option<&'a [u8]>,
}

/// 依次读出还没读的字节中的字段；读不下去时给出一次 [`Malformed`]，之后结束。
struct Fields<'a>(&'a [u8]);

impl<'a> Iterator for Fields<'a> {
    type Item = Result<Field<'a>, Malformed>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.0.is_empty() {
            return None;
        }
        let field = self.read();
        if field.is_err() {
            self.0 = &[];
        }
        Some(field)
    }
}

impl<'a> Fields<'a> {
    fn read(&mut self) -> Result<Field<'a>, Malformed> {
        let key = self.varint()?;
        let bytes = match key & 7 {
            0 => self.varint().map(|_| None)?,
            1 => self.take(8).map(|_| None)?,
            2 => {
                let len = usize::try_from(self.varint()?).map_err(|_| Malformed)?;
                Some(self.take(len)?)
            }
            5 => self.take(4).map(|_| None)?,
            _ => return Err(Malformed),
        };
        match key >> 3 {
            0 => Err(Malformed),
            number => Ok(Field { number, bytes }),
        }
    }

    /// 一个 varint：最多 10 个字节，超出 64 位的部分丢弃。
    fn varint(&mut self) -> Result<u64, Malformed> {
        let mut value = 0;
        for shift in (0..64).step_by(7) {
            let (&byte, rest) = self.0.split_first().ok_or(Malformed)?;
            self.0 = rest;
            value |= u64::from(byte & 0x7f) << shift;
            if byte < 0x80 {
                return Ok(value);
            }
        }
        Err(Malformed)
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], Malformed> {
        let (head, rest) = self.0.split_at_checked(len).ok_or(Malformed)?;
        self.0 = rest;
        Ok(head)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use weflow_native::fixture::voice_packed_info;
    use weflow_native::msg_row::MsgRow;

    /// 转过文字的语音读出文字；没有转过的只有两个整数字段，没有文字。
    #[test]
    fn a_transcribed_voice_gives_its_text() {
        assert_eq!(
            voice_transcript(&voice_packed_info("明天见")).as_deref(),
            Some("明天见")
        );
        assert_eq!(voice_transcript(&[0x08, 0x01, 0x10, 0x02]), None);
        assert_eq!(voice_transcript(&[]), None);
    }

    /// 截断的、文字不是 UTF-8 的、只有空白的、线类型不存在的，都没有文字。
    #[test]
    fn a_broken_or_blank_transcript_gives_nothing() {
        let full = voice_packed_info("明天见");
        let field_11 = full.len() - 2;
        for cut in 1..full.len() {
            // 恰好截在字段 11 之前的仍是一条完整的消息
            let want = (cut == field_11).then(|| "明天见".to_owned());
            assert_eq!(voice_transcript(&full[..cut]), want, "cut at {cut}");
        }
        assert_eq!(voice_transcript(&voice_packed_info(" \n")), None);
        // 字段 5 { 字段 2: 0xff }
        assert_eq!(voice_transcript(&[0x2a, 0x03, 0x12, 0x01, 0xff]), None);
        // 线类型 3（组的开始）和 7
        assert_eq!(voice_transcript(&[0x0b]), None);
        assert_eq!(voice_transcript(&[0x0f]), None);
        // 字段号 0
        assert_eq!(voice_transcript(&[0x02, 0x00]), None);
    }

    /// 字段 5 是整数时不算；出现多次时取最后一次的文字。
    #[test]
    fn the_last_transcript_wins() {
        assert_eq!(voice_transcript(&[0x28, 0x05]), None);
        let mut twice = voice_packed_info("一");
        twice.extend(voice_packed_info("二"));
        assert_eq!(voice_transcript(&twice).as_deref(), Some("二"));
    }

    /// 导出的消息只为语音读转出的文字：其他种类的行带着同样的字节也不读，高 32 位不为 0 的是不认识的类型。
    #[test]
    fn only_a_voice_carries_its_transcript_into_the_export() {
        let export = |local_type, packed_info: Option<Vec<u8>>| {
            let row = MsgRow {
                local_type,
                content: "<msg><voicemsg voicelength=\"1000\"/></msg>".into(),
                packed_info,
                ..MsgRow::default()
            };
            crate::message::export_msg_of(row, "wxid_bob", &"wxid_me".into()).voice_transcript
        };
        let packed = voice_packed_info("明天见");
        assert_eq!(export(34, Some(packed.clone())).as_deref(), Some("明天见"));
        assert_eq!(export(34, Some(vec![0x08, 0x01])), None);
        assert_eq!(export(34, None), None);
        for other in [1, 3, 43, 49, (7 << 32) | 34] {
            assert_eq!(export(other, Some(packed.clone())), None, "{other}");
        }
    }

    proptest! {
        #![proptest_config(crate::property_cases(256))]

        /// 任意字节不 panic，读出的文字是其中连续的一段 UTF-8，且不只有空白。
        #[test]
        fn any_bytes_give_nothing_or_text_in_them(bytes in proptest::collection::vec(any::<u8>(), 0..64)) {
            if let Some(text) = voice_transcript(&bytes) {
                prop_assert!(!text.trim().is_empty());
                prop_assert!(bytes.windows(text.len()).any(|w| w == text.as_bytes()));
            }
        }

        /// 微信写的形状中的任意文字都原样读回。
        #[test]
        fn any_transcript_is_read_back(text in "\\PC*\\S\\PC*") {
            prop_assert_eq!(voice_transcript(&voice_packed_info(&text)), Some(text));
        }
    }
}
