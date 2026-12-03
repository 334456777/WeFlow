//! 双人报告的统计（[`Account::dual_report_stats`]）。

use std::collections::BTreeMap;

use anyhow::Result;

use super::{is_phrase, phrase_list, DayStreak, Phrase, Rounds, Streak, TEXT};
use crate::db::Account;
use crate::quote::QUOTE;

const IMAGE: i64 = 3;
const VOICE: i64 = 34;
const EMOJI: i64 = 47;
/// 常用语列表的长度：总列表取这么多条，每一方的列表取 [`PHRASES_SIDE`] 条。
const PHRASES_TOP: usize = 50;
const PHRASES_SIDE: usize = 200;

/// 双人报告的统计，见 [`Account::dual_report_stats`]。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DualReportStats {
    /// 全部消息数。
    pub total: usize,
    /// 文字消息的字数。
    pub words: i64,
    /// 图片数。
    pub images: i64,
    /// 语音消息数。
    pub voices: i64,
    /// 表情数。
    pub emojis: i64,
    /// 双方的常用语。
    pub phrases: Vec<Phrase>,
    /// 账号所有者的常用语。
    pub my_phrases: Vec<Phrase>,
    /// 好友的常用语。
    pub friend_phrases: Vec<Phrase>,
    /// 星期（周一在前）× 小时的消息数。
    pub heatmap: [[i64; 24]; 7],
    /// 由账号所有者开始的聊天的轮数。
    pub initiated: i64,
    /// 由好友开始的聊天的轮数。
    pub received: i64,
    /// 每月（`YYYY-MM`）的消息数。
    pub monthly: BTreeMap<String, i64>,
    /// 账号所有者回复的快慢；一次都没有回复时为 `None`。
    pub response: Option<ResponseTimes>,
    /// 最长的连续天数；没有消息时为 `None`。
    pub streak: Option<Streak>,
}

/// 账号所有者的回复用的秒数。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResponseTimes {
    /// 平均的秒数，四舍五入。
    pub average: i64,
    /// 最快的一次。
    pub fastest: i64,
    /// 最慢的一次。
    pub slowest: i64,
    /// 回复的次数。
    pub count: usize,
}

impl ResponseTimes {
    /// 各次回复的秒数 `seconds` 的快慢；一次都没有时为 `None`。
    fn of(seconds: &[i64]) -> Option<Self> {
        let sum: i64 = seconds.iter().sum();
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_precision_loss,
            reason = "`i64` 值的平均数取整，秒数之和远小于 2^53；浮点数转整数的 `as` 会饱和"
        )]
        let average = (sum as f64 / seconds.len() as f64).round() as i64;
        Some(Self {
            average,
            fastest: *seconds.iter().min()?,
            slowest: *seconds.iter().max()?,
            count: seconds.len(),
        })
    }
}

impl Account {
    /// 与 `friend` 的双人报告统计（定义见模块的说明）。
    ///
    /// # Errors
    ///
    /// 某个消息库无法读取（打开、解密或查询失败）。
    pub fn dual_report_stats(&self, friend: &str, begin: i64, end: i64) -> Result<DualReportStats> {
        let tables = self.message_tables(friend)?;
        let msgs = self.conversation(&tables, &self.my_ids_of(&tables)?, begin, end)?;
        let mut stats = DualReportStats {
            total: msgs.len(),
            ..DualReportStats::default()
        };
        let (mut rounds, mut days) = (Rounds::default(), DayStreak::default());
        let mut responses: Vec<i64> = Vec::new();
        let (mut mine_texts, mut their_texts): (Vec<&str>, Vec<&str>) = (Vec::new(), Vec::new());
        for m in &msgs {
            match m.kind {
                IMAGE => stats.images += 1,
                VOICE => stats.voices += 1,
                EMOJI => stats.emojis += 1,
                TEXT | QUOTE => {
                    let t = m.content.trim();
                    if m.kind == TEXT {
                        stats.words += i64::try_from(t.chars().count()).unwrap_or(i64::MAX);
                    }
                    if is_phrase(t) {
                        if m.mine {
                            mine_texts.push(t);
                        } else {
                            their_texts.push(t);
                        }
                    }
                }
                _ => {}
            }
            stats.heatmap[m.weekday_mon][m.hour] += 1;
            if m.day.len() >= 7 {
                *stats.monthly.entry(m.day[..7].to_string()).or_default() += 1;
            }
            responses.extend(rounds.see(m));
            days.see(m);
        }
        let all_texts: Vec<&str> = mine_texts
            .iter()
            .chain(their_texts.iter())
            .copied()
            .collect();
        Ok(DualReportStats {
            phrases: phrase_list(&all_texts, PHRASES_TOP),
            my_phrases: phrase_list(&mine_texts, PHRASES_SIDE),
            friend_phrases: phrase_list(&their_texts, PHRASES_SIDE),
            initiated: rounds.initiated,
            received: rounds.received,
            response: ResponseTimes::of(&responses),
            streak: days.longest,
            ..stats
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::{DAY, T0};
    use crate::report::tests::{dual, phrases};

    #[test]
    fn dual_report_counts_words_and_kinds() {
        let v = dual().1.dual_report_stats("wxid_pal", 0, 0).unwrap();
        assert_eq!(
            (v.total, v.words, v.images, v.voices, v.emojis),
            (10, 18, 1, 1, 1)
        );
        assert_eq!(v.heatmap.iter().flatten().sum::<i64>(), 10);
        assert_eq!(v.monthly.values().sum::<i64>(), 10);
        assert!(v.monthly.keys().all(|k| k.len() == 7));
    }

    #[test]
    fn dual_report_initiative_and_response_follow_the_one_hour_rule() {
        let v = dual().1.dual_report_stats("wxid_pal", 0, 0).unwrap();
        // 各轮聊天分别从第 1 条（pal）、第 5 条（我）、第 7 条（我）、第 9 条（pal）开始
        assert_eq!((v.initiated, v.received), (2, 2));
        // 同一轮聊天中我对 pal 的回复：10 秒、10 秒和 5 秒
        assert_eq!(
            v.response,
            Some(ResponseTimes {
                average: 8,
                fastest: 5,
                slowest: 10,
                count: 3
            })
        );
    }

    #[test]
    fn dual_report_phrases_and_streak() {
        let v = dual().1.dual_report_stats("wxid_pal", 0, 0).unwrap();
        assert_eq!(v.phrases, phrases(&[("ok", 5), ("haha", 2)]));
        assert_eq!(
            v.my_phrases,
            phrases(&[("ok", 3)]),
            "haha was typed once: below the 2-occurrence floor"
        );
        assert_eq!(v.friend_phrases, phrases(&[("ok", 2)]));
        let Streak { days, start, end } = v.streak.unwrap();
        assert_eq!(days, 3);
        assert!(
            start.len() == 10 && end.len() == 10 && start < end,
            "{start} .. {end}"
        );
    }

    #[test]
    fn dual_report_respects_the_range_and_handles_empty_conversations() {
        let (_dir, a) = dual();
        let v = a.dual_report_stats("wxid_pal", T0 + DAY, 0).unwrap();
        assert_eq!(v.total, 4);
        let none = a.dual_report_stats("nobody", 0, 0).unwrap();
        assert_eq!(none.total, 0);
        assert!(none.response.is_none() && none.streak.is_none());
        assert_eq!((none.initiated, none.received), (0, 0));
    }
}
