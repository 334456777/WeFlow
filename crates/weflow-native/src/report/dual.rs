//! 双人报告的统计（[`Account::dual_report_stats`]）。

use std::collections::BTreeMap;

use anyhow::Result;
use serde_json::{json, Value};

use super::{is_phrase, phrase_list, GAP, MAX_RESPONSE, TEXT};
use crate::db::Account;
use crate::quote::QUOTE;

const IMAGE: i64 = 3;
const VOICE: i64 = 34;
const EMOJI: i64 = 47;
/// 常用语列表的长度：总列表取这么多条，每一方的列表取 [`PHRASES_SIDE`] 条。
const PHRASES_TOP: usize = 50;
const PHRASES_SIDE: usize = 200;

impl Account {
    /// 与 `friend` 的双人报告统计（定义见模块的说明）。
    ///
    /// # Errors
    ///
    /// 某个消息库无法读取（打开、解密或查询失败）。
    pub fn dual_report_stats(&self, friend: &str, begin: i64, end: i64) -> Result<Value> {
        let tables = self.message_tables(friend)?;
        let msgs = self.conversation(&tables, &self.my_ids_of(&tables)?, begin, end)?;
        let (mut words, mut images, mut voices, mut emojis) = (0i64, 0i64, 0i64, 0i64);
        let mut heatmap = vec![vec![0i64; 24]; 7];
        let mut monthly: BTreeMap<String, i64> = BTreeMap::new();
        let (mut initiated, mut received) = (0i64, 0i64);
        let mut responses: Vec<i64> = Vec::new();
        let mut last: Option<(i64, bool)> = None;
        let (mut mine_texts, mut their_texts): (Vec<&str>, Vec<&str>) = (Vec::new(), Vec::new());
        // 按本地日期最长的连续天数
        let (mut last_day, mut run, mut run_start) = (None::<i64>, 0i64, String::new());
        let (mut best, mut best_start, mut best_end) = (0i64, String::new(), String::new());

        for m in &msgs {
            match m.kind {
                IMAGE => images += 1,
                VOICE => voices += 1,
                EMOJI => emojis += 1,
                TEXT | QUOTE => {
                    let t = m.content.trim();
                    if m.kind == TEXT {
                        words += i64::try_from(t.chars().count()).unwrap_or(i64::MAX);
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
            heatmap[m.weekday_mon][m.hour] += 1;
            if m.day.len() >= 7 {
                *monthly.entry(m.day[..7].to_string()).or_default() += 1;
            }
            match last {
                Some((t, was_mine)) if m.time - t <= GAP => {
                    if !was_mine && m.mine {
                        let rt = m.time - t;
                        if rt > 0 && rt < MAX_RESPONSE {
                            responses.push(rt);
                        }
                    }
                }
                _ => {
                    if m.mine {
                        initiated += 1;
                    } else {
                        received += 1;
                    }
                }
            }
            last = Some((m.time, m.mine));
            if last_day != Some(m.day_no) {
                if last_day.is_some_and(|l| m.day_no - l == 1) {
                    run += 1;
                } else {
                    run = 1;
                    run_start = m.day.clone();
                }
                if run > best {
                    (best, best_start, best_end) = (run, run_start.clone(), m.day.clone());
                }
                last_day = Some(m.day_no);
            }
        }

        let all_texts: Vec<&str> = mine_texts
            .iter()
            .chain(their_texts.iter())
            .copied()
            .collect();
        let mut out = json!({
            "counts": { "total": msgs.len(), "words": words, "image": images, "voice": voices, "emoji": emojis },
            // 留空，由业务层自己统计表情
            "emojis": [],
            "phrases": phrase_list(&all_texts, PHRASES_TOP),
            "myPhrases": phrase_list(&mine_texts, PHRASES_SIDE),
            "friendPhrases": phrase_list(&their_texts, PHRASES_SIDE),
            "heatmap": heatmap,
            "initiative": { "initiated": initiated, "received": received },
            "monthly": monthly,
        });
        if !responses.is_empty() {
            let sum: i64 = responses.iter().sum();
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_precision_loss,
                reason = "`i64` 值的平均数取整，秒数之和远小于 2^53；浮点数转整数的 `as` 会饱和"
            )]
            let avg = (sum as f64 / responses.len() as f64).round() as i64;
            out["response"] = json!({
                "avg": avg,
                "fastest": responses.iter().min(), "slowest": responses.iter().max(), "count": responses.len()
            });
        }
        if best > 0 {
            out["streak"] = json!({ "days": best, "startDate": best_start, "endDate": best_end });
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::{DAY, T0};
    use crate::report::tests::dual;

    #[test]
    fn dual_report_counts_words_and_kinds() {
        let v = dual().1.dual_report_stats("wxid_pal", 0, 0).unwrap();
        assert_eq!(
            v["counts"],
            json!({"total": 10, "words": 18, "image": 1, "voice": 1, "emoji": 1})
        );
        assert_eq!(
            v["emojis"],
            json!([]),
            "the service layer tallies stickers itself"
        );
        let heat = v["heatmap"].as_array().unwrap();
        assert_eq!((heat.len(), heat[0].as_array().unwrap().len()), (7, 24));
        let total: i64 = heat
            .iter()
            .flat_map(|r| r.as_array().unwrap())
            .map(|n| n.as_i64().unwrap())
            .sum();
        assert_eq!(total, 10);
        let monthly: i64 = v["monthly"]
            .as_object()
            .unwrap()
            .values()
            .map(|n| n.as_i64().unwrap())
            .sum();
        assert_eq!(monthly, 10);
        assert!(v["monthly"]
            .as_object()
            .unwrap()
            .keys()
            .all(|k| k.len() == 7));
    }

    #[test]
    fn dual_report_initiative_and_response_follow_the_one_hour_rule() {
        let v = dual().1.dual_report_stats("wxid_pal", 0, 0).unwrap();
        // 各轮聊天分别从第 1 条（pal）、第 5 条（我）、第 7 条（我）、第 9 条（pal）开始
        assert_eq!(v["initiative"], json!({"initiated": 2, "received": 2}));
        // 同一轮聊天中我对 pal 的回复：10 秒、10 秒和 5 秒
        assert_eq!(
            v["response"],
            json!({"avg": 8, "fastest": 5, "slowest": 10, "count": 3})
        );
    }

    #[test]
    fn dual_report_phrases_and_streak() {
        let v = dual().1.dual_report_stats("wxid_pal", 0, 0).unwrap();
        assert_eq!(
            v["phrases"],
            json!([{"phrase": "ok", "count": 5}, {"phrase": "haha", "count": 2}])
        );
        assert_eq!(
            v["myPhrases"],
            json!([{"phrase": "ok", "count": 3}]),
            "haha was typed once: below the 2-occurrence floor"
        );
        assert_eq!(v["friendPhrases"], json!([{"phrase": "ok", "count": 2}]));
        assert_eq!(v["streak"]["days"], 3);
        let (s, e) = (
            v["streak"]["startDate"].as_str().unwrap(),
            v["streak"]["endDate"].as_str().unwrap(),
        );
        assert!(s.len() == 10 && e.len() == 10 && s < e, "{s} .. {e}");
    }

    #[test]
    fn dual_report_respects_the_range_and_handles_empty_conversations() {
        let (_dir, a) = dual();
        let v = a.dual_report_stats("wxid_pal", T0 + DAY, 0).unwrap();
        assert_eq!(v["counts"]["total"], 4);
        let none = a.dual_report_stats("nobody", 0, 0).unwrap();
        assert_eq!(none["counts"]["total"], 0);
        assert!(none.get("response").is_none() && none.get("streak").is_none());
        assert_eq!(none["initiative"], json!({"initiated": 0, "received": 0}));
    }
}
