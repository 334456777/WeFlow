//! 足迹：一段日期内账号所有者和谁聊过、回复过谁、在哪里被 @。

use serde_json::Value;

use super::ServiceHub;
use crate::contract::Footprint;
use crate::error::{AppError, AppResult};

impl ServiceHub {
    /// `begin` 到 `end` 之间账号所有者和谁聊过、回复过谁、在哪里被 @（`insight footprint`、`export footprint`）。
    ///
    /// `begin`、`end` 是 Unix 秒，两端都包含，不是正数时不限。
    ///
    /// # Errors
    ///
    /// 账号没有配置好时返回配置错误，读取数据库失败时返回数据库层的错误。
    pub fn footprint(&self, begin: i64, end: i64) -> AppResult<Footprint> {
        let wcdb = self.open_wcdb()?;
        let footprint = wcdb
            .footprint_stats(begin, end)
            .map_err(AppError::from_native)?;
        Ok(footprint.into())
    }

    /// 把 [`Self::footprint`] 的结果写成 CSV 或 Excel 导出的行，带上会话的名字和 @ 账号所有者的人的名字（#315）。
    ///
    /// # Errors
    ///
    /// 账号没有配置好时返回配置错误，数据库打不开或读不出联系人时返回数据库层的错误。
    pub fn footprint_timeline(
        &self,
        data: &Footprint,
    ) -> AppResult<(Vec<&'static str>, Vec<Vec<Value>>)> {
        let wcdb = self.open_wcdb()?;
        let segments = data.private_segments.iter().map(|s| &s.session_id);
        let mentions = data
            .mentions
            .iter()
            .flat_map(|m| [&m.session_id, &m.sender_username]);
        let mut ids: Vec<String> = Vec::new();
        for id in segments.chain(mentions) {
            if !id.is_empty() && !ids.contains(id) {
                ids.push(id.clone());
            }
        }
        let names = self.read_contact_names(&wcdb, &ids)?;
        Ok(crate::export::footprint_timeline(data, &names))
    }
}
