//! 见解记录：引擎为各个会话写下的见解，保存在 WeFlow 的主文件夹中，每个账号一个文件（#1014）。
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use chrono::{Datelike, Local, TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::now_millis;
use crate::error::{AppError, AppResult};
use crate::locale::tr;
use crate::model_api::ModelApiFormat;
use crate::owner::in_file_name;

/// 每个账号保留的记录数，超出时删掉最旧的。
const MAX_RECORDS_PER_SCOPE: usize = 1000;

/// 记录在 WeFlow 主文件夹中所在的文件夹，每个账号一个文件（[`records_file`]）。
const RECORDS_DIR: &str = "insights";

/// WeFlow 7.0.0 及更早的版本在主文件夹中存放所有账号记录的文件；
/// [`split_legacy_records`] 把其中的记录移到各账号的文件中。
const LEGACY_RECORDS_FILE: &str = "weflow-insight-records.json";

/// wxid 为 `wxid` 的账号在记录中的写法（`accountScope`），忽略首尾空白。
pub(crate) fn account_scope(wxid: &str) -> String {
    format!("wxid:{}", wxid.trim())
}

/// 主文件夹 `home` 中账号 `scope` 的记录文件：`wxid:<wxid>` 为 `insights/<wxid>.json`，`db:<hash>` 为
/// `insights/db-<hash>.json`，其他为 `insights/<scope>.json`。文件名不能用的字符换成 `_`（[`in_file_name`]）；
/// 每条记录带有所属账号，所以共用一个文件的两个账号仍只看到各自的记录。
pub(crate) fn records_file(home: &Path, scope: &str) -> PathBuf {
    let name = match scope.strip_prefix("wxid:") {
        Some(wxid) => wxid.to_string(),
        None => scope.replacen(':', "-", 1),
    };
    home.join(RECORDS_DIR)
        .join(format!("{}.json", in_file_name(&name)))
}

/// `path` 处的记录文件无法解析时被 [`records_to_change`] 改名保留的文件：旁边的 `<file>.corrupt-<time>`，
/// 按名称（即时间）排序。
pub(crate) fn set_aside_records_files(path: &Path) -> Vec<PathBuf> {
    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
        return Vec::new();
    };
    let prefix = format!("{}{SET_ASIDE_MARK}", name.to_string_lossy());
    let Ok(entries) = fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut found: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
        .map(|e| e.path())
        .collect();
    found.sort();
    found
}

/// 改名保留的文件的名称中，记录文件名与时间之间的部分。
const SET_ASIDE_MARK: &str = ".corrupt-";

/// 记录文件的内容。
enum Stored {
    /// 文件不存在。
    Missing,
    /// 文件中的记录。
    Records(Vec<InsightRecord>),
    /// 无法解析为记录的文件：写到一半被截断，或者不是 WeFlow 写的。
    NotRecords,
}

/// `path` 处文件的内容：记录的列表，或者在 `records` 下放着这个列表的对象。无法解析的单条记录被跳过。
///
/// # Errors
/// 文件存在但无法读取时。
fn read_records(path: &Path) -> io::Result<Stored> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Stored::Missing),
        Err(err) => return Err(err),
    };
    let list = match serde_json::from_slice(&bytes) {
        Ok(Value::Array(list)) => list,
        Ok(Value::Object(mut file)) => match file.remove("records") {
            Some(Value::Array(list)) => list,
            _ => return Ok(Stored::NotRecords),
        },
        _ => return Ok(Stored::NotRecords),
    };
    Ok(Stored::Records(
        list.into_iter()
            .filter_map(|r| serde_json::from_value(r).ok())
            .collect(),
    ))
}

/// 创建 `path` 处记录文件所在的文件夹，只允许所有者访问（#812）。
fn make_folder(path: &Path) -> AppResult<()> {
    let Some(folder) = path.parent() else {
        return Ok(());
    };
    crate::private_files::create_dir_all(folder)
        .map_err(|e| AppError::runtime(format!("failed to create {}: {e}", folder.display())))
}

/// 锁住 `path` 处的记录文件，防止其他进程和线程同时修改它（#1137），需要时先创建文件夹；
/// 返回的文件丢弃之前锁一直有效。
fn lock_records(path: &Path) -> AppResult<fs::File> {
    make_folder(path)?;
    crate::fs_atomic::lock_beside(path)
        .map_err(|e| AppError::runtime(format!("failed to lock {}.lock: {e}", path.display())))
}

/// 在持有 [`lock_records`] 的锁时读取 `path` 处文件中的记录，供修改后写回；没有文件时为空。
///
/// 无法解析为记录的文件（别的程序写的，或者崩溃时写到一半）不会被覆盖：它被改名为旁边的 `<file>.corrupt-<time>`，
/// 同时输出一条警告，修改从空的记录列表开始。
///
/// # Errors
/// 无法读取文件，或者无法把它改名保留时。
fn records_to_change(path: &Path) -> AppResult<Vec<InsightRecord>> {
    let stored = read_records(path)
        .map_err(|e| AppError::runtime(format!("failed to read {}: {e}", path.display())))?;
    match stored {
        Stored::Missing => Ok(Vec::new()),
        Stored::Records(records) => Ok(records),
        Stored::NotRecords => {
            let mut name = path.as_os_str().to_os_string();
            name.push(format!(
                "{SET_ASIDE_MARK}{}",
                Local::now().format("%Y%m%d-%H%M%S-%3f")
            ));
            let aside = PathBuf::from(name);
            fs::rename(path, &aside).map_err(|e| {
                AppError::runtime(format!("failed to set aside {}: {e}", path.display()))
            })?;
            crate::output::warn(&super::fill(
                tr(
                    "the insight records in {path} could not be read; the file is kept as {aside}, and new records go to a new file",
                    "无法读取 {path} 中的见解记录；该文件已另存为 {aside}，新的记录写入新文件",
                ),
                &[
                    ("path", path.display().to_string()),
                    ("aside", aside.display().to_string()),
                ],
            ));
            Ok(Vec::new())
        }
    }
}

/// 写入时记录文件的结构。
#[derive(Serialize)]
struct RecordsFile<'a> {
    version: u32,
    records: &'a [InsightRecord],
}

/// 把 `records` 写到 `path` 处的文件：先写临时文件再改名替换，读取的一方不会看到写了一半的文件（#1137）；
/// 需要时先创建文件夹。文件夹和文件都只允许所有者访问（#812），因为记录中有发给模型的内容。
fn write_records(path: &Path, records: &[InsightRecord]) -> AppResult<()> {
    make_folder(path)?;
    let failed = |e: &dyn std::fmt::Display| {
        AppError::runtime(format!("failed to write {}: {e}", path.display()))
    };
    let bytes = serde_json::to_vec_pretty(&RecordsFile {
        version: 1,
        records,
    })
    .map_err(|e| failed(&e))?;
    crate::fs_atomic::write_private(path, &bytes).map_err(|e| failed(&e))
}

/// 把主文件夹 `home` 中 [`LEGACY_RECORDS_FILE`] 的记录移到各自账号的文件中，
/// 与那里的记录放在一起（那里已有同一 id 的记录时保留那一条），然后删除旧文件。
///
/// 旧文件无法解析为记录，或者有账号的文件写不了时，保留旧文件，下一次调用时再试。
pub(crate) fn split_legacy_records(home: &Path) {
    let legacy = home.join(LEGACY_RECORDS_FILE);
    let Ok(Stored::Records(records)) = read_records(&legacy) else {
        return;
    };
    let mut by_file: BTreeMap<PathBuf, Vec<InsightRecord>> = BTreeMap::new();
    for record in records {
        by_file
            .entry(records_file(home, &record.account_scope))
            .or_default()
            .push(record);
    }
    for (path, moved) in by_file {
        if merge_records(&path, moved).is_err() {
            return;
        }
    }
    let _ = fs::remove_file(legacy);
}

/// 把主文件夹 `home` 中账号 `from` 的记录改成账号 `to` 的，移到它的文件中（那里已有同一 id 的记录时保留那一条）；
/// `from` 的文件里没有别的记录时删除这个文件。用于同一个账号的两种写法。
///
/// 先写好 `to` 的文件再从 `from` 的文件中去掉，中途停下也不会少记录；没能写完的，下一次调用时再移。
pub(crate) fn move_records(home: &Path, from: &str, to: &str) {
    split_legacy_records(home);
    let source = records_file(home, from);
    let Ok(Stored::Records(records)) = read_records(&source) else {
        return;
    };
    let moved: Vec<InsightRecord> = records
        .into_iter()
        .filter(|r| r.account_scope == from)
        .map(|r| InsightRecord {
            account_scope: to.to_string(),
            ..r
        })
        .collect();
    if moved.is_empty() || from == to {
        return;
    }
    let ids: HashSet<String> = moved.iter().map(|r| r.id.clone()).collect();
    if merge_records(&records_file(home, to), moved).is_ok() {
        // 这期间别的进程又写下的记录不在 `ids` 中，留着下一次移
        let _ = remove_records(&source, |r| r.account_scope == from && ids.contains(&r.id));
    }
}

/// 在持有锁时把 `moved` 加进 `path` 处文件的记录，跳过已经在其中的（账号和 id 都相同）。
fn merge_records(path: &Path, moved: Vec<InsightRecord>) -> AppResult<()> {
    let _lock = lock_records(path)?;
    let mut kept = records_to_change(path)?;
    let key = |r: &InsightRecord| (r.account_scope.clone(), r.id.clone());
    let there: HashSet<(String, String)> = kept.iter().map(key).collect();
    kept.extend(moved.into_iter().filter(|r| !there.contains(&key(r))));
    write_records(path, &kept)
}

/// 在持有锁时从 `path` 处文件的记录中去掉 `goes` 的；不剩记录时删除这个文件。
fn remove_records(path: &Path, goes: impl Fn(&InsightRecord) -> bool) -> AppResult<()> {
    let _lock = lock_records(path)?;
    let mut kept = records_to_change(path)?;
    kept.retain(|r| !goes(r));
    if !kept.is_empty() {
        return write_records(path, &kept);
    }
    fs::remove_file(path)
        .map_err(|e| AppError::runtime(format!("failed to remove {}: {e}", path.display())))
}

/// 为一条记录向 AI 模型提的问题，以及模型的回答。
#[derive(Debug, Clone, Serialize, Deserialize, Default, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct InsightRecordLog {
    /// 请求的接口格式；没有这一项的记录写于只有 OpenAI 格式的时候，读作 `openai`。
    #[serde(default)]
    pub format: ModelApiFormat,
    /// 请求的地址。
    pub endpoint: String,
    /// 回答的模型，用服务给出的名称；服务没有给出时为请求的模型。
    pub model: String,
    /// 回答的 token 上限。
    pub max_tokens: u64,
    /// 提问的原因：`activity`、`silence`、`test` 等。
    pub trigger_reason: String,
    /// 提问时是否带上了会话的最近消息。
    pub allow_context: bool,
    /// 最多带上几条最近消息。
    pub context_count: u64,
    /// 发送的系统提示词。
    pub system_prompt: String,
    /// 发送的用户提示词。
    pub user_prompt: String,
    /// 模型的原始回答。
    pub raw_output: String,
    /// 从回答中得到的最终见解。
    pub final_insight: String,
    /// 从提问到收到回答的用时，单位毫秒。
    pub duration_ms: i64,
    /// 收到回答的时间，Unix 毫秒。
    pub created_at: i64,
}

/// 引擎为一个会话写下的一条见解。
#[derive(Debug, Clone, Serialize, Deserialize, Default, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct InsightRecord {
    /// 记录的 UUID。
    pub id: String,
    /// 所属的账号：`wxid:<wxid>`；没有 wxid 时为 `db:<hash>`（数据目录路径的 SHA-1 的前 16 位十六进制）；
    /// 都没有时为 `default`。
    pub account_scope: String,
    /// 写下的时间，Unix 毫秒。
    pub created_at: i64,
    /// 见解所关于的会话的 ID。
    pub session_id: String,
    /// 会话的名称。
    pub display_name: String,
    /// 会话头像的地址；没有时省略。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avatar_url: Option<String>,
    /// 写下的原因：`activity`、`silence`、`test` 等。
    pub trigger_reason: String,
    /// 模型写的见解。
    pub insight: String,
    /// 是否已标为已读。
    pub read: bool,
    /// 向模型提的问题和模型的回答。
    pub log: InsightRecordLog,
}

impl InsightRecord {
    /// 列表和事件中用的记录摘要，不含 `log`。
    pub fn summary(&self) -> crate::contract::InsightSummary {
        crate::contract::InsightSummary {
            id: self.id.clone(),
            created_at: self.created_at,
            session_id: self.session_id.clone(),
            display_name: self.display_name.clone(),
            avatar_url: self.avatar_url.clone(),
            trigger_reason: self.trigger_reason.clone(),
            insight: self.insight.clone(),
            read: self.read,
        }
    }
}

/// `insight records` 列出、`insight clear` 删除哪些记录；为空或为 0 的条件不限制。
#[derive(Debug, Clone, Default)]
pub struct RecordFilters {
    /// 会话的名称、会话 ID 或见解中含有的文字，不分大小写；`insight clear` 不读这一项。
    pub keyword: String,
    /// 会话 ID。
    pub session_id: String,
    /// 最早的时间，Unix 毫秒。
    pub start_time: i64,
    /// 最晚的时间（含），Unix 毫秒。
    pub end_time: i64,
    /// 一页最多的记录数，1～200；没有给出或为 0 时为 100。
    pub limit: Option<i64>,
    /// 这一页之前跳过的记录数。
    pub offset: Option<i64>,
}

impl RecordFilters {
    /// 带这些条件的 `insight clear` 是否删除 `r`：会话和时间都符合时删除，不读关键词。
    fn clears(&self, r: &InsightRecord) -> bool {
        (self.session_id.is_empty() || r.session_id == self.session_id)
            && (self.start_time <= 0 || r.created_at >= self.start_time)
            && (self.end_time <= 0 || r.created_at <= self.end_time)
    }
}

/// 一个账号的见解记录，保存在 WeFlow 主文件夹 `insights/` 中该账号的文件里。
pub struct RecordStore {
    path: PathBuf,
    /// 账号，写法同 [`InsightRecord::account_scope`]。
    scope: String,
    /// 文件中的内容：这个账号的记录，以及文件名相同的其他账号的记录。
    records: Vec<InsightRecord>,
}

/// 只显示文件和其中的记录条数，不显示记录。
impl std::fmt::Debug for RecordStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RecordStore")
            .field("path", &self.path)
            .field("scope", &self.scope)
            .field("records", &self.records.len())
            .finish()
    }
}

/// 今天本地时间零点的 Unix 毫秒时间；这个时刻不存在时为 0。
pub(crate) fn start_of_today_ms() -> i64 {
    let n = Local::now();
    Local
        .with_ymd_and_hms(n.year(), n.month(), n.day(), 0, 0, 0)
        .earliest()
        .map(|d| d.timestamp_millis())
        .unwrap_or(0)
}

/// 新见解记录的内容和所关于的会话；id、账号、时间和已读标记由 [`RecordStore::add`] 填上。
#[derive(Debug)]
pub struct NewRecord<'a> {
    /// 会话 ID。
    pub session_id: &'a str,
    /// 会话的名称。
    pub display_name: &'a str,
    /// 会话头像的地址。
    pub avatar_url: Option<String>,
    /// 写下的原因。
    pub trigger_reason: &'a str,
    /// 模型写的见解。
    pub insight: &'a str,
}

impl RecordStore {
    /// 读取主文件夹 `home` 中账号 `scope` 的记录；先把 WeFlow 7.0.0 及更早的版本写的、
    /// 存放所有账号记录的文件拆分到各账号的文件中。账号的文件不存在或无法读取时没有记录。
    ///
    /// [`list`](Self::list) 和 [`get`](Self::get) 按这里读到的内容回答；[`add`](Self::add)、
    /// [`mark_read`](Self::mark_read) 和 [`clear`](Self::clear) 在持有锁时重新读取文件。
    pub fn load(home: &Path, scope: &str) -> Self {
        split_legacy_records(home);
        let path = records_file(home, scope);
        let records = match read_records(&path) {
            Ok(Stored::Records(records)) => records,
            _ => Vec::new(),
        };
        Self {
            path,
            scope: scope.to_string(),
            records,
        }
    }

    /// 在持有锁时重新读取文件，对其中的记录执行 `change`，`change` 表示改动了记录时再写回；
    /// 这样其他进程或线程在此期间做的修改不会丢失（#1137）。
    fn update<R>(
        &mut self,
        change: impl FnOnce(&mut Self) -> AppResult<(R, bool)>,
    ) -> AppResult<R> {
        let _lock = lock_records(&self.path)?;
        self.records = records_to_change(&self.path)?;
        let (result, changed) = change(self)?;
        if changed {
            write_records(&self.path, &self.records)?;
        }
        Ok(result)
    }

    /// 文件中属于这个账号的记录。
    fn scoped(&self) -> impl Iterator<Item = &InsightRecord> {
        self.records
            .iter()
            .filter(|r| r.account_scope == self.scope)
    }

    /// 加入记录并保存文件，这个账号只保留最新的 1000 条。
    ///
    /// # Errors
    /// 无法锁住、读取或写入文件时。
    pub fn add(&mut self, new: NewRecord<'_>, log: InsightRecordLog) -> AppResult<InsightRecord> {
        let NewRecord {
            session_id,
            display_name,
            avatar_url,
            trigger_reason,
            insight,
        } = new;
        let record = InsightRecord {
            id: uuid_v4(),
            account_scope: self.scope.clone(),
            created_at: now_millis(),
            session_id: session_id.into(),
            display_name: display_name.into(),
            avatar_url,
            trigger_reason: trigger_reason.into(),
            insight: insight.into(),
            read: false,
            log,
        };
        self.update(|store| {
            store.records.push(record.clone());
            let mut mine: Vec<(i64, String)> = store
                .scoped()
                .map(|r| (r.created_at, r.id.clone()))
                .collect();
            mine.sort_by_key(|a| std::cmp::Reverse(a.0));
            let keep: HashSet<String> = mine
                .into_iter()
                .take(MAX_RECORDS_PER_SCOPE)
                .map(|(_, id)| id)
                .collect();
            store
                .records
                .retain(|r| r.account_scope != store.scope || keep.contains(&r.id));
            Ok(((), true))
        })?;
        Ok(record)
    }

    /// 这个账号关于 `session_id`、原因为 `trigger_reason` 的最新一条记录的写下时间，Unix 毫秒；
    /// 没有这样的记录时为 `None`。
    pub fn last_written(&self, session_id: &str, trigger_reason: &str) -> Option<i64> {
        self.scoped()
            .filter(|r| r.session_id == session_id && r.trigger_reason == trigger_reason)
            .map(|r| r.created_at)
            .max()
    }

    /// 这个账号中符合 `f` 的记录的一页，最新的在前。`total` 是符合条件的条数；
    /// 今天的条数、未读条数和各会话的条数按这个账号的全部记录统计。
    pub fn list(&self, f: &RecordFilters) -> crate::contract::InsightRecords {
        let all: Vec<&InsightRecord> = self.scoped().collect();
        let today = start_of_today_ms();
        let mut contacts: Vec<(String, String, Option<String>, usize)> = Vec::new();
        for r in &all {
            match contacts.iter_mut().find(|c| c.0 == r.session_id) {
                Some(c) => c.3 += 1,
                None => contacts.push((
                    r.session_id.clone(),
                    r.display_name.clone(),
                    r.avatar_url.clone(),
                    1,
                )),
            }
        }
        contacts.sort_by_key(|a| std::cmp::Reverse(a.3));
        let keyword = f.keyword.trim().to_lowercase();
        let offset = usize::try_from(f.offset.unwrap_or(0)).unwrap_or(0);
        let limit = usize::try_from(f.limit.filter(|l| *l != 0).unwrap_or(100).clamp(1, 200))
            .unwrap_or(100);
        let mut filtered: Vec<&InsightRecord> = all
            .iter()
            .copied()
            .filter(|r| {
                (f.session_id.is_empty() || r.session_id == f.session_id)
                    && !(f.start_time > 0 && r.created_at < f.start_time)
                    && !(f.end_time > 0 && r.created_at > f.end_time)
                    && (keyword.is_empty()
                        || format!("{}\n{}\n{}", r.display_name, r.session_id, r.insight)
                            .to_lowercase()
                            .contains(&keyword))
            })
            .collect();
        filtered.sort_by_key(|a| std::cmp::Reverse(a.created_at));
        crate::contract::InsightRecords {
            records: filtered
                .iter()
                .skip(offset)
                .take(limit)
                .map(|r| r.summary())
                .collect(),
            total: filtered.len(),
            today_count: all.iter().filter(|r| r.created_at >= today).count(),
            unread_count: all.iter().filter(|r| !r.read).count(),
            contacts: contacts
                .into_iter()
                .map(|(session_id, display_name, avatar_url, count)| {
                    crate::contract::InsightContact {
                        session_id,
                        display_name,
                        count,
                        avatar_url,
                    }
                })
                .collect(),
        }
    }

    /// 这个账号中 id 为 `id` 的记录。
    ///
    /// # Errors
    /// `id` 为空时返回用法错误；这个账号没有这条记录时返回未找到的错误（命令 API 的 404，#822）。
    pub fn get(&self, id: &str) -> AppResult<crate::contract::InsightLookup> {
        let id = id.trim();
        if id.is_empty() {
            return Err(AppError::usage(tr("record id is empty", "记录 ID 为空")));
        }
        self.scoped()
            .find(|r| r.id == id)
            .map(|r| crate::contract::InsightLookup { record: r.clone() })
            .ok_or_else(not_found)
    }

    /// 把这个账号中 id 为 `id` 的记录标为已读并保存文件；已经是已读时不改写文件。
    ///
    /// # Errors
    /// 这个账号没有这条记录时返回未找到的错误；无法锁住、读取或写入文件时返回错误。
    pub fn mark_read(&mut self, id: &str) -> AppResult<crate::contract::InsightMarked> {
        let id = id.trim();
        self.update(|store| {
            let record = store
                .records
                .iter_mut()
                .find(|r| r.id == id && r.account_scope == store.scope)
                .ok_or_else(not_found)?;
            let changed = !record.read;
            record.read = true;
            Ok((
                crate::contract::InsightMarked { id: id.to_string() },
                changed,
            ))
        })
    }

    /// 按加载时文件中的内容，带 `f` 的 [`clear`](Self::clear) 会删除这个账号的多少条记录。
    pub fn clearable(&self, f: &RecordFilters) -> usize {
        self.scoped().filter(|r| f.clears(r)).count()
    }

    /// 删除这个账号中会话和时间符合 `f` 的记录，并保存文件。
    ///
    /// # Errors
    /// 无法锁住、读取或写入文件时。
    pub fn clear(&mut self, f: &RecordFilters) -> AppResult<crate::contract::InsightCleared> {
        self.update(|store| {
            let mut removed = 0;
            store.records.retain(|r| {
                let goes = r.account_scope == store.scope && f.clears(r);
                removed += usize::from(goes);
                !goes
            });
            Ok((crate::contract::InsightCleared { removed }, true))
        })
    }
}

/// 这个账号没有该 id 的记录时的错误。
fn not_found() -> AppError {
    AppError::not_found(tr("insight record not found", "未找到该见解记录"))
}

fn uuid_v4() -> String {
    let mut b: [u8; 16] = rand::random();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    )
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// 在 `store` 中加入一条关于 `session_id`（名称为 `name`）、内容为 `insight` 的记录。
    fn add(store: &mut RecordStore, session_id: &str, name: &str, insight: &str) -> InsightRecord {
        let new = NewRecord {
            session_id,
            display_name: name,
            avatar_url: None,
            trigger_reason: "activity",
            insight,
        };
        store.add(new, InsightRecordLog::default()).unwrap()
    }

    /// `path` 处文件中的记录。
    fn on_disk(path: &Path) -> Vec<InsightRecord> {
        match read_records(path).unwrap() {
            Stored::Records(records) => records,
            Stored::Missing => panic!("{} is missing", path.display()),
            Stored::NotRecords => panic!("{} does not read as records", path.display()),
        }
    }

    /// 一个账号的记录从一种写法移到另一种写法：只移它的，可以反复移；移到一半停下的再移一次就完整。
    #[test]
    fn the_records_of_one_account_move_to_its_other_name() {
        let home = weflow_native::fixture::TestDir::new("weflow-move-records");
        let (from, to) = ("wxid:/data/me", "wxid:me");
        let source = records_file(&home, from);
        let made = |id: &str, scope: &str| InsightRecord {
            id: id.into(),
            account_scope: scope.into(),
            ..Default::default()
        };
        let in_file = |path: &Path| -> Vec<(String, String)> {
            let records = on_disk(path).into_iter();
            records.map(|r| (r.id, r.account_scope)).collect()
        };
        let of = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
            let pairs = pairs.iter();
            pairs
                .map(|(id, s)| (id.to_string(), s.to_string()))
                .collect()
        };
        // 没有文件时不建文件夹
        move_records(&home, from, to);
        assert!(!home.join(RECORDS_DIR).exists());

        write_records(
            &source,
            &[made("1", from), made("2", "wxid:_data_me"), made("3", from)],
        )
        .unwrap();
        // 1 已经移过，移到一半停下的
        write_records(&records_file(&home, to), &[made("0", to), made("1", to)]).unwrap();
        for _ in 0..2 {
            move_records(&home, from, to);
            let moved = of(&[("0", to), ("1", to), ("3", to)]);
            assert_eq!(in_file(&records_file(&home, to)), moved);
            assert_eq!(in_file(&source), of(&[("2", "wxid:_data_me")]));
        }
        // 只剩这个账号的记录时文件也删除
        write_records(&source, &[made("4", from)]).unwrap();
        move_records(&home, from, to);
        assert!(!source.exists());
        assert_eq!(in_file(&records_file(&home, to)).len(), 4);
        // 两种写法用同一个文件
        let same = "wxid:_data_me";
        write_records(&source, &[made("5", from), made("6", same)]).unwrap();
        move_records(&home, from, same);
        assert_eq!(in_file(&source), of(&[("6", same), ("5", same)]));
        // 读不出来的文件不动
        fs::write(&source, b"not records").unwrap();
        move_records(&home, from, to);
        assert_eq!(fs::read(&source).unwrap(), b"not records");
    }

    /// 文件夹 `dir` 中的文件名，已排序。
    fn names_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// 旧版 WeFlow 写的、账号 `scope` 中 id 为 `id` 的记录。
    fn stored(id: &str, scope: &str, read: bool) -> InsightRecord {
        InsightRecord {
            id: id.into(),
            account_scope: scope.into(),
            session_id: "wxid_a".into(),
            read,
            ..Default::default()
        }
    }

    #[test]
    fn each_account_keeps_its_records_in_its_own_file() {
        let home = weflow_native::fixture::TestDir::new("weflow-insight");
        let mut mine = RecordStore::load(&home, "wxid:me");
        let a = add(&mut mine, "wxid_a", "Alice", "be nice");
        add(&mut mine, "wxid_b", "Bob", "call him");
        let mut other = RecordStore::load(&home, "wxid:other");
        add(&mut other, "wxid_a", "Alice", "hidden");
        assert!(home.join("insights/me.json").is_file());
        assert!(home.join("insights/other.json").is_file());

        let list = mine.list(&RecordFilters::default());
        assert_eq!(
            (list.total, list.unread_count, list.contacts.len()),
            (2, 2, 2)
        );
        let f = RecordFilters {
            keyword: "CALL".into(),
            ..Default::default()
        };
        assert_eq!(mine.list(&f).total, 1);
        assert!(
            other.get(&a.id).is_err(),
            "records of other accounts are invisible"
        );
        assert_eq!(mine.mark_read(&a.id).unwrap().id, a.id);
        assert_eq!(mine.list(&RecordFilters::default()).unread_count, 1);

        let mut again = RecordStore::load(&home, "wxid:me");
        assert_eq!(again.list(&RecordFilters::default()).total, 2, "saved");
        let only_alice = RecordFilters {
            session_id: "wxid_a".into(),
            ..Default::default()
        };
        assert_eq!(again.clear(&only_alice).unwrap().removed, 1);
        assert_eq!(
            RecordStore::load(&home, "wxid:other")
                .list(&RecordFilters::default())
                .total,
            1
        );
    }

    /// `insight clear --dry-run` 统计的就是 `insight clear` 删除的（#1243）：按会话和时间选择，不读关键词，
    /// 其他账号的记录从不计入。
    #[test]
    fn what_clear_would_remove_is_what_it_removes() {
        let filters = [
            RecordFilters::default(),
            RecordFilters {
                session_id: "wxid_a".into(),
                ..Default::default()
            },
            RecordFilters {
                session_id: "wxid_nobody".into(),
                ..Default::default()
            },
            RecordFilters {
                keyword: "CALL".into(),
                ..Default::default()
            },
            RecordFilters {
                start_time: i64::MAX / 2,
                ..Default::default()
            },
            RecordFilters {
                end_time: 1,
                ..Default::default()
            },
        ];
        let mut counts = Vec::new();
        for (i, f) in filters.iter().enumerate() {
            let home =
                weflow_native::fixture::TestDir::new(&format!("weflow-insight-clearable-{i}"));
            let mut mine = RecordStore::load(&home, "wxid:me");
            add(&mut mine, "wxid_a", "Alice", "be nice");
            add(&mut mine, "wxid_b", "Bob", "call him");
            add(&mut mine, "wxid_a", "Alice", "lunch");
            add(
                &mut RecordStore::load(&home, "wxid:other"),
                "wxid_a",
                "Alice",
                "hidden",
            );
            let would = RecordStore::load(&home, "wxid:me").clearable(f);
            let removed = RecordStore::load(&home, "wxid:me")
                .clear(f)
                .unwrap()
                .removed;
            assert_eq!(would, removed, "{f:?}");
            counts.push(would);
        }
        assert_eq!(counts, [3, 2, 0, 3, 0, 0]);
    }

    #[test]
    fn the_file_of_every_account_is_split_into_theirs() {
        let home = weflow_native::fixture::TestDir::new("weflow-insight-split");
        let legacy = home.join(LEGACY_RECORDS_FILE);
        let records = [
            stored("a", "wxid:me", false),
            stored("b", "wxid:me", false),
            stored("c", "wxid:other", false),
        ];
        fs::write(
            &legacy,
            serde_json::to_vec(&json!({ "version": 1, "records": records })).unwrap(),
        )
        .unwrap();
        // 账号文件中已有的记录保持原样
        write_records(
            &records_file(&home, "wxid:me"),
            &[stored("a", "wxid:me", true)],
        )
        .unwrap();

        let mine = RecordStore::load(&home, "wxid:me").list(&RecordFilters::default());
        assert_eq!((mine.total, mine.unread_count), (2, 1), "{mine:?}");
        let other = on_disk(&records_file(&home, "wxid:other"));
        assert_eq!(other.len(), 1);
        assert_eq!(other[0].id, "c");
        assert!(!legacy.exists(), "split, then removed");

        fs::write(&legacy, b"not records").unwrap();
        RecordStore::load(&home, "wxid:me");
        assert!(
            legacy.exists(),
            "a file that does not read as records stays"
        );
    }

    #[test]
    fn a_file_is_named_after_its_account() {
        let home = Path::new("home");
        let name = |scope: &str| records_file(home, scope);
        assert_eq!(name("wxid:wxid_abc"), home.join("insights/wxid_abc.json"));
        assert_eq!(name("db:0123abcd"), home.join("insights/db-0123abcd.json"));
        assert_eq!(name("default"), home.join("insights/default.json"));
        assert_eq!(name("wxid:a/b:c.d"), home.join("insights/a_b_c_d.json"));
    }

    #[test]
    fn accounts_sharing_a_file_see_only_their_own_records() {
        let home = weflow_native::fixture::TestDir::new("weflow-insight-shared");
        assert_eq!(
            records_file(&home, "wxid:db-x"),
            records_file(&home, "db:x")
        );
        let mut a = RecordStore::load(&home, "wxid:db-x");
        add(&mut a, "wxid_a", "Alice", "one");
        let mut b = RecordStore::load(&home, "db:x");
        add(&mut b, "wxid_b", "Bob", "two");
        b.clear(&RecordFilters::default()).unwrap();
        let a = RecordStore::load(&home, "wxid:db-x");
        assert_eq!(
            a.list(&RecordFilters::default()).total,
            1,
            "b's clear left a's record"
        );
        assert!(on_disk(&records_file(&home, "db:x"))
            .iter()
            .all(|r| r.account_scope == "wxid:db-x"));
    }

    #[test]
    fn a_file_cut_short_is_set_aside_not_written_over() {
        let home = weflow_native::fixture::TestDir::new("weflow-insight-cut");
        let mut store = RecordStore::load(&home, "wxid:me");
        let first = add(&mut store, "wxid_a", "Alice", "one");
        add(&mut store, "wxid_b", "Bob", "two");
        let path = records_file(&home, "wxid:me");
        // 模拟另一个进程原地写入时被结束而留下的文件
        let whole = fs::read(&path).unwrap();
        let half = &whole[..whole.len() / 2];
        fs::write(&path, half).unwrap();

        let mut store = RecordStore::load(&home, "wxid:me");
        assert_eq!(store.list(&RecordFilters::default()).total, 0);
        assert!(store.mark_read(&first.id).is_err());
        let set_aside = set_aside_records_files(&path);
        assert_eq!(set_aside.len(), 1, "{:?}", names_in(&home.join("insights")));
        assert_eq!(fs::read(&set_aside[0]).unwrap(), half, "kept as it was");
        let third = add(&mut store, "wxid_c", "Carol", "three");
        let now = on_disk(&path);
        assert_eq!(now.len(), 1);
        assert_eq!(now[0].id, third.id);
        assert_eq!(set_aside_records_files(&path), set_aside);
        assert_eq!(fs::read(&set_aside[0]).unwrap(), half, "not written over");
    }

    #[test]
    fn an_accounts_file_cut_short_is_set_aside_when_the_old_file_is_split() {
        let home = weflow_native::fixture::TestDir::new("weflow-insight-split-cut");
        let path = records_file(&home, "wxid:me");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"{\"version\":1,\"records\":[{\"id\":").unwrap();
        let legacy = home.join(LEGACY_RECORDS_FILE);
        let records = [stored("a", "wxid:me", false)];
        fs::write(
            &legacy,
            serde_json::to_vec(&json!({ "version": 1, "records": records })).unwrap(),
        )
        .unwrap();

        RecordStore::load(&home, "wxid:me");
        assert_eq!(on_disk(&path).len(), 1);
        assert!(!legacy.exists());
        let set_aside = set_aside_records_files(&path);
        assert_eq!(set_aside.len(), 1);
        assert_eq!(
            fs::read(&set_aside[0]).unwrap(),
            b"{\"version\":1,\"records\":[{\"id\":"
        );
    }

    #[test]
    fn two_stores_taking_turns_lose_no_change() {
        let home = weflow_native::fixture::TestDir::new("weflow-insight-turns");
        // 像 `serve` 中的引擎和 `mark-read` 子进程那样各持有一个，都在对方修改之前读取
        let mut engine = RecordStore::load(&home, "wxid:me");
        let mut child = RecordStore::load(&home, "wxid:me");
        for i in 0..5 {
            let a = add(&mut engine, "wxid_a", "Alice", &format!("a{i}"));
            let b = add(&mut child, "wxid_b", "Bob", &format!("b{i}"));
            engine.mark_read(&b.id).unwrap();
            child.mark_read(&a.id).unwrap();
        }
        let list = RecordStore::load(&home, "wxid:me").list(&RecordFilters::default());
        assert_eq!((list.total, list.unread_count), (10, 0), "{list:?}");
    }

    #[test]
    fn stores_changing_the_file_at_once_lose_no_record() {
        let home = weflow_native::fixture::TestDir::new("weflow-insight-threads");
        std::thread::scope(|s| {
            for who in ["wxid_a", "wxid_b", "wxid_c"] {
                let home = &home;
                s.spawn(move || {
                    for i in 0..15 {
                        let mut store = RecordStore::load(home, "wxid:me");
                        let record = add(&mut store, who, who, &format!("{who} {i}"));
                        let mut store = RecordStore::load(home, "wxid:me");
                        store.mark_read(&record.id).unwrap();
                    }
                });
            }
        });
        let list = RecordStore::load(&home, "wxid:me").list(&RecordFilters::default());
        assert_eq!((list.total, list.unread_count), (45, 0), "{list:?}");
        assert_eq!(
            names_in(&home.join("insights")),
            ["me.json", "me.json.lock"],
            "no temporary file is left"
        );
    }

    /// 账号 `scope` 中第 `n` 条旧记录，写下的时间为 `n` 毫秒。
    fn written_at(n: i64, scope: &str) -> InsightRecord {
        InsightRecord {
            created_at: n,
            session_id: format!("wxid_{}", n % 7),
            ..stored(&format!("{scope}-{n}"), scope, n % 2 == 0)
        }
    }

    /// 每个账号只留最新的 1000 条：写下第 1001 条时去掉这个账号最早的一条，共用文件的另一个账号的记录不变。
    #[test]
    fn an_account_keeps_its_newest_thousand_records() {
        let home = weflow_native::fixture::TestDir::new("weflow-insight-cap");
        // 两个账号的文件名都是 `me_x.json`
        let path = records_file(&home, "wxid:me_x");
        assert_eq!(path, records_file(&home, "wxid:me.x"));
        let mut records: Vec<InsightRecord> =
            (1..=1000).map(|n| written_at(n, "wxid:me_x")).collect();
        records.extend((1..=3).map(|n| written_at(n, "wxid:me.x")));
        write_records(&path, &records).unwrap();
        let mut store = RecordStore::load(&home, "wxid:me_x");
        let newest = add(&mut store, "wxid_a", "Alice", "the newest");
        let kept = on_disk(&path);
        let mine: Vec<&InsightRecord> = kept
            .iter()
            .filter(|r| r.account_scope == "wxid:me_x")
            .collect();
        assert_eq!(mine.len(), 1000);
        assert!(mine.iter().any(|r| r.id == newest.id));
        assert!(!mine.iter().any(|r| r.created_at == 1), "the oldest went");
        assert_eq!(
            kept.len() - mine.len(),
            3,
            "the other account keeps its own"
        );
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(64))]

        /// 记录的一页是从新到旧排列的全部记录中从 `offset` 起的一段：页长为 `limit`，没有给出或为 0 时为 100，
        /// 小于 1 或大于 200 时取 1 或 200；`offset` 为负时从头开始。`total` 总是全部的条数。
        #[test]
        fn any_page_is_the_slice_of_the_newest_first_records_at_its_offset(
            limit in proptest::option::of(-5i64..260),
            offset in proptest::option::of(-3i64..300),
        ) {
            let home = weflow_native::fixture::TestDir::new("weflow-insight-page");
            let records: Vec<InsightRecord> = (1..=250).map(|n| written_at(n, "wxid:me")).collect();
            write_records(&records_file(&home, "wxid:me"), &records).unwrap();
            let page = RecordStore::load(&home, "wxid:me").list(&RecordFilters {
                limit,
                offset,
                ..RecordFilters::default()
            });
            let size = match limit {
                None | Some(0) => 100,
                Some(l) => usize::try_from(l.clamp(1, 200)).unwrap(),
            };
            let skip = offset.and_then(|o| usize::try_from(o).ok()).unwrap_or(0);
            let want: Vec<i64> = (1..=250i64).rev().skip(skip).take(size).collect();
            let got: Vec<i64> = page.records.iter().map(|r| r.created_at).collect();
            proptest::prop_assert_eq!(got, want);
            proptest::prop_assert_eq!(page.total, 250);
        }
    }
}
