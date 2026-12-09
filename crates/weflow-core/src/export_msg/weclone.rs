//! WeClone CSV 导出。

use std::path::Path;

use anyhow::Result;

use crate::message::kind::weclone_type_name_in;
use crate::message::quote::is_text_quote_message_in;
use crate::message::time::format_iso_timestamp;
use crate::message::xml::{xml_text, MsgXml};
use crate::message::*;
use crate::output_file::PartialFile;

use super::csv::{create_csv, csv_file};
use super::format::csv_cell;
use super::{chrome, Exporter, Unplaced, Written};

impl Exporter<'_, '_> {
    /// 从消息流写出 WeClone CSV：先是表头，然后每条消息一行（引用回复不写，只计数），按写出的顺序编号。
    /// 没有消息时不写文件。
    pub(super) fn stream_weclone(
        &mut self,
        out: &Path,
        msgs: &mut dyn Iterator<Item = ExportMsg>,
    ) -> Result<Unplaced> {
        use std::io::Write;
        let mut count = 0usize;
        let mut rows = 0usize;
        // 读到第一条消息时才创建文件，时间范围内没有消息时不留下文件
        let mut file: Option<PartialFile> = None;
        for msg in msgs {
            if file.is_none() {
                let mut csv = create_csv(out)?;
                csv.writer().write_all(Self::WECLONE_HEADER.as_bytes())?;
                file = Some(csv);
            }
            if !is_text_quote(&msg) {
                rows += 1;
                let row = self.weclone_row(&msg, rows);
                if let Some(file) = file.as_mut() {
                    file.writer().write_all(row.as_bytes())?;
                }
            }
            count += 1;
        }
        Ok(Unplaced {
            written: Written {
                left_out: Some(count - rows),
                ..Written::all(count)
            },
            file: file.map(PartialFile::finish).transpose()?,
        })
    }

    // ─────────────────────────────── WeClone CSV 导出 ───────────────────────────────

    /// 表头这一行；文件的 BOM 在创建文件时写在它前面（见 [`create_csv`]）。
    const WECLONE_HEADER: &'static str =
        "id,MsgSvrID,type_name,is_sender,talker,msg,src,CreateTime\r\n";

    /// WeClone CSV 的一行（含换行符）；`id` 是行号，从 1 开始。
    fn weclone_row(&mut self, msg: &ExportMsg, id: usize) -> String {
        let my = self.owner.wxid().to_string();
        // 转过文字的语音写成文字消息：WeClone 只把 `text` 的行当作训练用的文字，其余种类的文字丢掉（#1718）
        let type_name = match msg.voice_transcript {
            Some(_) => "text",
            None => weclone_type_name_in(msg.local_type, &MsgXml::of_export(msg)),
        };
        let sender_wxid = if msg.is_send {
            my.clone()
        } else if self.session.is_group && !msg.sender_username.is_empty() {
            msg.sender_username.clone()
        } else {
            self.session.id.clone()
        };
        let mut talker = if self.my_display.is_empty() {
            chrome("我", "Me").to_string()
        } else {
            self.my_display.clone()
        };
        if self.session.is_group {
            let raw = self.owner.name().to_string();
            let my_display = if self.my_display.is_empty() {
                my.clone()
            } else {
                self.my_display.clone()
            };
            let p = if msg.is_send {
                self.resolve_profile(&my, &my_display, &[raw.as_str(), my.as_str()])
            } else {
                self.resolve_profile(&sender_wxid, &sender_wxid, &[])
            };
            talker = p.display_name;
        } else if !msg.is_send {
            let contact = self.names.get(&sender_wxid);
            let nickname = contact
                .as_ref()
                .map(|c| c.nickname.clone())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| sender_wxid.clone());
            let remark = contact
                .as_ref()
                .map(|c| c.remark.clone())
                .unwrap_or_default();
            talker = self
                .settings
                .display_pref
                .pick(&sender_wxid, &nickname, &remark, "");
        }
        let text = match &msg.voice_transcript {
            Some(transcript) => transcript.clone(),
            None => self.message_text(msg),
        };
        let src = match type_name {
            "image" => msg.image_dat_name.clone().unwrap_or_default(),
            "sticker" => msg.emoji_cdn_url.clone().unwrap_or_default(),
            "file" => {
                let x = MsgXml::new(&msg.content);
                let name = xml_text(x.own(), "filename");
                if name.is_empty() {
                    xml_text(x.own(), "title")
                } else {
                    name
                }
            }
            _ => String::new(),
        };
        let src = msg
            .media
            .as_ref()
            .map(|m| m.relative_path.clone())
            .unwrap_or(src);
        let cells = [
            id.to_string(),
            msg.platform_message_id().unwrap_or_default(),
            type_name.to_string(),
            if msg.is_send { "1".into() } else { "0".into() },
            talker,
            text,
            src,
            format_iso_timestamp(msg.create_time),
        ];
        let line: Vec<String> = cells.iter().map(|c| csv_cell(c)).collect();
        format!("{}\r\n", line.join(","))
    }

    /// `msgs` 的 CSV 文字：先是表头，然后是各行，不含文件的 BOM。
    pub(super) fn render_weclone(&mut self, msgs: &[ExportMsg]) -> String {
        let mut out = String::from(Self::WECLONE_HEADER);
        let rows = msgs.iter().filter(|m| !is_text_quote(m));
        for (i, msg) in rows.enumerate() {
            out.push_str(&self.weclone_row(msg, i + 1));
        }
        out
    }

    /// 把 `msgs` 写成 WeClone 的 CSV 文件 `out`，引用回复不写，只计数。
    ///
    /// # Errors
    ///
    /// 无法写入文件时返回错误。
    pub fn write_weclone(&mut self, msgs: &[ExportMsg], out: &Path) -> Result<Unplaced> {
        let file = csv_file(out, &self.render_weclone(msgs))?;
        let written = Written {
            left_out: Some(msgs.iter().filter(|m| is_text_quote(m)).count()),
            ..Written::all(msgs.len())
        };
        Ok(Unplaced::new(written, file))
    }
}

/// 是否为引用回复，WeClone 不写这种消息。XML 里带 `<refermsg>` 的图片或视频不算。
fn is_text_quote(msg: &ExportMsg) -> bool {
    is_text_quote_message_in(msg.local_type, &MsgXml::of_export(msg))
}

#[cfg(test)]
mod tests {
    use crate::export_msg::tests::with_exporter;
    use crate::message::{collect_rows, CollectOptions};
    use weflow_native::fixture::TestDir;
    use weflow_native::msg_row::MsgRow;

    #[test]
    fn weclone_csv() {
        let csv = with_exporter(false, |ex, msgs| ex.render_weclone(msgs));
        assert!(csv.starts_with("id,MsgSvrID,type_name,is_sender,talker,msg,src,CreateTime\r\n"));
        let lines: Vec<&str> = csv.trim_end().split("\r\n").collect();
        // 引用回复的一行被去掉
        assert_eq!(lines.len(), 1 + 4);
        assert!(lines[1].starts_with("1,111,text,1,Me Nick,\"hello \"\"world\"\", ok\","));
        assert!(lines[3].contains(",image,0,Bobby,"));
    }

    /// 不论一次写出还是随消息到来逐行写出，文件都是 BOM 加上渲染出的文字（#1075）。
    #[test]
    fn a_weclone_file_starts_with_the_byte_order_mark() {
        let dir = TestDir::new("weclone-bom");
        let (whole, streamed) = (dir.join("whole.csv"), dir.join("streamed.csv"));
        let text = with_exporter(false, |ex, msgs| {
            let written = ex.write_weclone(msgs, &whole).unwrap().place().unwrap();
            let stream = ex
                .stream_weclone(&streamed, &mut msgs.iter().cloned())
                .unwrap()
                .place()
                .unwrap();
            // 五条消息中有一条引用回复
            assert_eq!((written.messages, written.left_out), (5, Some(1)));
            assert_eq!(stream, written);
            ex.render_weclone(msgs)
        });
        for out in [whole, streamed] {
            let bytes = std::fs::read(&out).unwrap();
            assert_eq!(bytes[..3], [0xEF, 0xBB, 0xBF], "{}", out.display());
            assert_eq!(bytes[3..], *text.as_bytes(), "{}", out.display());
        }
    }

    #[test]
    fn images_and_videos_that_carry_a_refermsg_are_rows() {
        let row = |local_id: i64, local_type: i64, content: &str| MsgRow {
            local_id,
            create_time: Some(1_700_000_000 + local_id),
            local_type,
            content: content.into(),
            sender: Some("wxid_bob".into()),
            ..MsgRow::default()
        };
        let refer = "<extcommoninfo><refermsg><svrid>9</svrid></refermsg></extcommoninfo>";
        let rows = vec![
            row(1, 3, &format!("<msg><img md5=\"x\"/>{refer}</msg>")),
            row(2, 43, &format!("<msg><videomsg md5=\"y\"/>{refer}</msg>")),
            row(3, 49, "<msg><appmsg><title>yes</title><type>57</type><refermsg><type>1</type><content>hi</content><svrid>9</svrid></refermsg></appmsg></msg>"),
        ];
        let msgs = collect_rows(
            rows,
            &CollectOptions {
                session_id: "wxid_bob",
                owner: &"wxid_me".into(),
                start: None,
                end: None,
                sender_filter: None,
                unrecognized: None,
            },
        );
        let csv = with_exporter(false, |ex, _| ex.render_weclone(&msgs));
        let lines: Vec<&str> = csv.trim_end().split("\r\n").collect();
        // 图片和视频留下，引用回复去掉
        assert_eq!(lines.len(), 1 + 2, "{csv}");
        assert!(
            lines[1].starts_with("1,") && lines[1].contains(",image,"),
            "{csv}"
        );
        assert!(
            lines[2].starts_with("2,") && lines[2].contains(",video,"),
            "{csv}"
        );
    }
}
