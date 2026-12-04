//! WeFlow 的配置：配置文件及其中的档案、`serve` 保存的选项，以及 WeFlow 存放文件的文件夹。

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use weflow_native::db::{is_plain_name, names_account};

use crate::error::{AppError, AppResult};

mod extra_keys;
pub mod keys;
mod legacy_keys;
pub use legacy_keys::refuse_renamed;

/// 一次 `weflow` 运行存放文件的位置，以及它的版本。
#[derive(Debug, Clone)]
pub struct AppContext {
    /// WeFlow 的主文件夹：配置文件所在的文件夹，缓存文件夹 `cache` 也在其中。
    pub home_dir: PathBuf,
    /// 配置文件。
    pub config_path: PathBuf,
    /// 这个 `weflow` 的版本。
    pub version: String,
}

impl AppContext {
    /// 这个 `weflow` 存放文件的位置：用 `config set config_path` 选过配置文件时在那个文件旁边，否则在
    /// `WEFLOW_HOME`（没有设置时为平台配置目录下的 `weflow`）；文件夹不存在时创建。
    ///
    /// # Errors
    /// 选定的配置文件路径没有上级文件夹、找不到平台配置目录，或者无法创建主文件夹时，返回配置错误。
    pub fn new(version: impl Into<String>) -> AppResult<Self> {
        let version = version.into();
        let chosen = saved_config_path();
        let home_dir = if let Some(config_path) = &chosen {
            config_path.parent().map(Path::to_path_buf).ok_or_else(|| {
                AppError::config("the config file path must include a parent directory")
            })?
        } else {
            default_home_dir()?
        };
        // 在 `sudo` 下，root 在这里创建的文件在命令结束时交还调用者（#855）
        crate::sudo_caller::adopt(&home_dir);
        crate::private_files::create_dir_all(&home_dir).map_err(|err| {
            AppError::config(format!("failed to create {}: {err}", home_dir.display()))
        })?;
        let config_path = chosen.unwrap_or_else(|| home_dir.join("config.json"));
        Ok(Self {
            home_dir,
            config_path,
            version,
        })
    }

    /// 缓存文件夹，即主文件夹中的 `cache`。
    pub fn cache_dir(&self) -> PathBuf {
        self.home_dir.join("cache")
    }
}

/// WeFlow 的配置文件（`config list`）：各个档案，以及所有档案共用的设置。顶层不认识的键在读取时丢掉。
#[derive(Clone, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct ConfigStore {
    /// 命令读取的档案；新的配置文件中为 `default`。
    pub current_profile: String,
    /// 用 `weflow lang en|zh` 选择的输出语言；为 `None` 时跟随系统。
    pub lang: Option<String>,
    /// 保存在这里的 `weflow serve` 选项（`serve_*` 键），命令行没有给出时使用。
    pub serve: ServeSettings,
    /// 各个档案，以名称为键。
    pub profiles: BTreeMap<String, ProfileConfig>,
}

/// 供 `Debug` 使用：只显示密钥或令牌是否设置，从不显示它的值。
struct SetOrNot<'a, T>(&'a Option<T>);

impl<T> std::fmt::Debug for SetOrNot<'_, T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() { "Some(..)" } else { "None" })
    }
}

/// 供 `Debug` 使用：原样保留的键只显示名称，因为它们的值也可能是机密。
struct KeyNames<'a>(&'a BTreeMap<String, Value>);

impl std::fmt::Debug for KeyNames<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_set().entries(self.0.keys()).finish()
    }
}

/// 保存在配置文件中的 `weflow serve` 选项（#406），命令行没有给出某个选项时使用保存的值；
/// 开关与对应的命令行选项作用相同，`None` 表示使用默认值。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct ServeSettings {
    /// 监听地址（`--host`）。
    pub host: Option<String>,
    /// 监听端口（`--port`）。
    pub port: Option<u16>,
    /// 同时运行的任务数（`--max-tasks`）。
    pub max_tasks: Option<u16>,
    /// 同时运行的其他命令数（`--max-reads`）。
    pub max_reads: Option<u16>,
    /// 命令 API 的 `/api/` 媒体路由（图片、语音、视频和朋友圈的媒体）同时处理的请求数（`--max-media`）。
    pub max_media: Option<u16>,
    /// 为命令 API 的每个请求在 stderr 输出一行（`--log-requests`）。
    pub log_requests: Option<bool>,
    /// 运行 AI 见解（`--insight`）。
    pub insight: Option<bool>,
    /// 是否开启原图自动下载；`None` 表示开启。
    pub image_auto_download: Option<bool>,
    /// 启动时是否在浏览器中打开 WebUI；`false` 等于 `--no-browser`。
    pub open_browser: Option<bool>,
}

impl ServeSettings {
    /// 各个键在 `config set` 中 `serve_` 之后的名称。
    pub const KEYS: [&'static str; 9] = [
        "host",
        "port",
        "max_tasks",
        "max_reads",
        "max_media",
        "log_requests",
        "insight",
        "image_auto_download",
        "open_browser",
    ];

    /// `key`（如 `serve_host` 中的 `host`）的值；不是这些键之一时为 `None`。
    fn get(&self, key: &str) -> Option<Value> {
        let value = match key {
            "host" => json!(self.host),
            "port" => json!(self.port),
            "max_tasks" => json!(self.max_tasks),
            "max_reads" => json!(self.max_reads),
            "max_media" => json!(self.max_media),
            "log_requests" => json!(self.log_requests),
            "insight" => json!(self.insight),
            "image_auto_download" => json!(self.image_auto_download),
            "open_browser" => json!(self.open_browser),
            _ => return None,
        };
        Some(value)
    }

    /// 把 `key`（[`Self::KEYS`] 之一）设为 `value`；值不符合该键的取值时返回用法错误。
    ///
    /// # Panics
    /// `key` 不是 [`Self::KEYS`] 之一时。
    fn set(&mut self, key: &str, value: Value) -> AppResult<()> {
        let name = format!("serve_{key}");
        match key {
            "host" => {
                let host = as_string(value)?.trim().to_string();
                // 与 `serve --host` 接受的值相同，主机名在 `serve` 启动时解析
                if keys::listen_host(&host).is_err() {
                    return Err(AppError::usage(format!(
                        "invalid value '{host}' for {name}; use an IP address such as 127.0.0.1, 0.0.0.0 or [::1], or a host name"
                    )));
                }
                self.host = Some(host);
            }
            "port" => self.port = Some(as_bounded(value, &keys::SERVE_PORT)?),
            "max_tasks" => self.max_tasks = Some(as_bounded(value, &keys::SERVE_MAX_TASKS)?),
            "max_reads" => self.max_reads = Some(as_bounded(value, &keys::SERVE_MAX_READS)?),
            "max_media" => self.max_media = Some(as_bounded(value, &keys::SERVE_MAX_MEDIA)?),
            "log_requests" => self.log_requests = Some(as_bool(value, &name)?),
            "insight" => self.insight = Some(as_bool(value, &name)?),
            "image_auto_download" => self.image_auto_download = Some(as_bool(value, &name)?),
            "open_browser" => self.open_browser = Some(as_bool(value, &name)?),
            _ => unreachable!("`{key}` is not one of ServeSettings::KEYS"),
        }
        Ok(())
    }

    /// 删除 `key`（如 `serve_host` 中的 `host`）的值；不是这些键之一时返回 `false`。
    fn unset(&mut self, key: &str) -> bool {
        match key {
            "host" => self.host = None,
            "port" => self.port = None,
            "max_tasks" => self.max_tasks = None,
            "max_reads" => self.max_reads = None,
            "max_media" => self.max_media = None,
            "log_requests" => self.log_requests = None,
            "insight" => self.insight = None,
            "image_auto_download" => self.image_auto_download = None,
            "open_browser" => self.open_browser = None,
            _ => return false,
        }
        true
    }
}

/// 配置文件中的一个档案：一个账号及其设置。
#[derive(Clone, Default, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct ProfileConfig {
    /// 微信的数据目录或账号目录（`db_path`）。
    pub db_path: Option<String>,
    /// 十六进制的数据库密钥（`decrypt_key`）。
    pub decrypt_key: Option<String>,
    /// 账号的 wxid（`wxid`）。
    pub wxid: Option<String>,
    /// 图片 XOR 密钥，0～255（`image_xor_key`）。
    pub image_xor_key: Option<i64>,
    /// 图片 AES 密钥（`image_aes_key`）。
    pub image_aes_key: Option<String>,
    /// 缓存文件夹（`cache_path`），存放缓存的图片、语音、表情、朋友圈等；没有设置时为配置文件旁的 `cache`。
    pub cache_path: Option<String>,
    /// `weflow serve` 的命令 API 的访问令牌（`http_api_token`）。
    pub http_api_token: Option<String>,
    /// 模型 API 的接口格式，`openai` 或 `anthropic`。保存为文字，手改过的配置文件因此仍能读取；
    /// 两者都不是时按 `openai` 读取。
    pub ai_model_api_format: Option<String>,
    /// 模型 API 的基础地址；没有设置时使用该接口格式的官方服务的地址。
    pub ai_model_api_base_url: Option<String>,
    /// 模型 API 的 Key。
    pub ai_model_api_key: Option<String>,
    /// 请求的模型名称。
    pub ai_model_api_model: Option<String>,
    /// 单次回复的 token 上限。
    pub ai_model_api_max_tokens: Option<u32>,
    /// 是否开启 AI 见解。
    pub ai_insight_enabled: Option<bool>,
    /// 档案的其他键，在文件中写在档案的 `extra` 下：`config set` 按类型检查的键（如 `auto_download_whitelist`），
    /// 以及原样保留的其余的键（如网页保存的设置）。
    pub extra: BTreeMap<String, Value>,
}

/// 显示各项设置，其中密钥和令牌只显示是否设置，其他的键只显示名称。
impl std::fmt::Debug for ProfileConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // 列出每个字段：新加的字段在这里决定显示还是隐藏之前无法编译
        let Self {
            db_path,
            decrypt_key,
            wxid,
            image_xor_key,
            image_aes_key,
            cache_path,
            http_api_token,
            ai_model_api_format,
            ai_model_api_base_url,
            ai_model_api_key,
            ai_model_api_model,
            ai_model_api_max_tokens,
            ai_insight_enabled,
            extra,
        } = self;
        f.debug_struct("ProfileConfig")
            .field("db_path", db_path)
            .field("decrypt_key", &SetOrNot(decrypt_key))
            .field("wxid", wxid)
            .field("image_xor_key", &SetOrNot(image_xor_key))
            .field("image_aes_key", &SetOrNot(image_aes_key))
            .field("cache_path", cache_path)
            .field("http_api_token", &SetOrNot(http_api_token))
            .field("ai_model_api_format", ai_model_api_format)
            .field("ai_model_api_base_url", ai_model_api_base_url)
            .field("ai_model_api_key", &SetOrNot(ai_model_api_key))
            .field("ai_model_api_model", ai_model_api_model)
            .field("ai_model_api_max_tokens", ai_model_api_max_tokens)
            .field("ai_insight_enabled", ai_insight_enabled)
            .field("extra", &KeyNames(extra))
            .finish()
    }
}

impl Default for ConfigStore {
    fn default() -> Self {
        let mut profiles = BTreeMap::new();
        profiles.insert("default".to_string(), ProfileConfig::default());
        Self {
            current_profile: "default".to_string(),
            lang: None,
            serve: ServeSettings::default(),
            profiles,
        }
    }
}

impl ConfigStore {
    /// 读取 `path` 处的配置文件（JSON 或 TOML），旧版本的键名和值换成现在的写法；文件不存在时为默认配置。
    ///
    /// # Errors
    /// 文件无法读取或解析时。报错是文件所用格式的解析器给出的（以 `{` 开头时为 JSON，否则为 TOML），
    /// 带出错处的行号和列号，不带那里的文字，因为配置文件中有密钥。
    pub fn load(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        let mut parsed =
            Self::parse(&raw).with_context(|| format!("failed to parse {}", path.display()))?;
        parsed.rename_legacy_keys();
        parsed.settle_checked_values();
        Ok(parsed)
    }

    /// 解析 `text` 中的配置：以 `{` 开头时按 JSON，否则按 TOML，错误因此由文件所用格式的解析器报告（#1044）。
    /// 空文件是默认配置。
    fn parse(text: &str) -> Result<Self> {
        // 有的编辑器在文件开头写入字节顺序标记（BOM），两种格式的解析器都不接受它
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        if text.trim_start().starts_with('{') {
            return serde_json::from_str(text)
                .map_err(|err| anyhow::anyhow!("{}", without_found_value(&err.to_string())));
        }
        toml::from_str(text).map_err(|err| {
            let message = without_found_value(err.message());
            // 不用错误的 `Display`：它会显示出错的那一行文字，而配置文件中有密钥
            let at = err.span().and_then(|span| {
                let before = text.get(..span.start)?;
                let line = before.matches('\n').count() + 1;
                let column = before
                    .rsplit('\n')
                    .next()
                    .map_or(0, |tail| tail.chars().count())
                    + 1;
                Some(format!(" at line {line} column {column}"))
            });
            anyhow::anyhow!("TOML error: {message}{}", at.unwrap_or_default())
        })
    }

    /// 把档案 `extra` 中由 `set_key` 检查的键（[`extra_keys::KEYS`]）的值换成 `set_key` 保存的形式（#1042、#1149），
    /// 用于 `set_key` 开始检查之前写下的文件：`no_progress` 为 `1` 或 `yes` 时换成 `true`。
    /// 不符合该键取值的值保持原样。
    fn settle_checked_values(&mut self) {
        let names: Vec<String> = self.profiles.keys().cloned().collect();
        for name in names {
            for (key, _) in extra_keys::KEYS {
                let Some(value) = self
                    .profiles
                    .get(&name)
                    .and_then(|profile| profile.extra.get(*key))
                    .cloned()
                else {
                    continue;
                };
                let _ = self.set_key(Some(&name), key, value);
            }
        }
    }

    /// 把每个档案中用桌面版名称（`dbPath`、`aiInsightAllowContext`）写的键换成键自己的名称（#1021）：
    /// 已经用自己的名称设置过的键保留原值，不符合该键取值的值留在旧名称下。
    fn rename_legacy_keys(&mut self) {
        let names: Vec<String> = self.profiles.keys().cloned().collect();
        for name in names {
            for (old, new) in legacy_keys::RENAMED {
                let Some(value) = self
                    .profiles
                    .get_mut(&name)
                    .and_then(|profile| profile.extra.remove(*old))
                else {
                    continue;
                };
                if !self.get_key(Some(&name), new).is_null() {
                    continue;
                }
                if self.set_key(Some(&name), new, value.clone()).is_err() {
                    if let Some(profile) = self.profiles.get_mut(&name) {
                        profile.extra.insert((*old).to_string(), value);
                    }
                }
            }
        }
    }

    /// 保存配置：先写入临时文件再改名替换，读取者因此不会看到写了一半的文件。
    /// 修改已保存的配置用 [`ConfigStore::update`]：单独调用 `save` 会覆盖其他进程写入的内容。
    /// 在 Unix 上，不论被替换的文件是什么权限，写出的文件都只有所有者能访问（#812）。
    ///
    /// # Errors
    /// 无法创建所在的文件夹或者无法写入文件时。
    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            crate::private_files::create_dir_all(parent)
                .with_context(|| format!("failed to create {}", parent.display()))?;
        }
        let failed = || format!("failed to write {}", path.display());
        let bytes = serde_json::to_vec_pretty(self).with_context(failed)?;
        crate::fs_atomic::write_private(path, &bytes).with_context(failed)
    }

    /// 读取保存的配置，用 `change` 修改后保存，其间持有 `<config>.lock` 的锁，
    /// 同时运行的 `weflow` 进程因此不会互相覆盖修改。文件不存在时从默认配置开始。
    ///
    /// # Errors
    /// 无法加锁、读取或保存配置文件时返回配置错误；`change` 返回错误时原样返回，不保存。
    pub fn update<R>(path: &Path, change: impl FnOnce(&mut Self) -> AppResult<R>) -> AppResult<R> {
        Self::update_or(path, Self::default, change)
    }

    /// 同 [`ConfigStore::update`]，但配置文件还不存在时从 `missing()` 开始。
    ///
    /// # Errors
    /// 同 [`ConfigStore::update`]。
    pub fn update_or<R>(
        path: &Path,
        missing: impl FnOnce() -> Self,
        change: impl FnOnce(&mut Self) -> AppResult<R>,
    ) -> AppResult<R> {
        let config_err = |err: anyhow::Error| AppError::config(format!("{err:#}"));
        let _lock = lock_config(path).map_err(config_err)?;
        let mut config = if path.exists() {
            Self::load(path).map_err(config_err)?
        } else {
            missing()
        };
        let result = change(&mut config)?;
        config.save(path).map_err(config_err)?;
        Ok(result)
    }

    /// 名为 `name` 的档案，没有给出 `name` 时为当前档案；没有这个档案时为 `None`。
    pub fn profile(&self, name: Option<&str>) -> Option<&ProfileConfig> {
        let name = name.unwrap_or(&self.current_profile);
        self.profiles.get(name)
    }

    /// 名为 `name` 的档案，没有给出 `name` 时为当前档案；没有这个档案时新建一个空的档案。
    pub fn profile_mut(&mut self, name: Option<&str>) -> &mut ProfileConfig {
        let name = name.unwrap_or(&self.current_profile).to_string();
        self.profiles.entry(name).or_default()
    }

    /// `key` 的值（`config get`）：先找配置文件本身的设置，再依次找档案 `profile`、
    /// `key` 中写明的档案（如 `work.wxid`）和当前档案；没有设置时为 `null`。
    pub fn get_key(&self, profile: Option<&str>, key: &str) -> Value {
        if key == "current_profile" {
            return Value::String(self.current_profile.clone());
        }
        if key == "lang" {
            return self.lang.clone().map_or(Value::Null, Value::String);
        }
        if let Some(value) = key.strip_prefix("serve_").and_then(|k| self.serve.get(k)) {
            return value;
        }
        if key == "profiles" {
            return serde_json::to_value(&self.profiles).unwrap_or(Value::Null);
        }

        let (profile, key) = self.split_profile_key(profile, key);
        let Some(target) = self.profile(profile.as_deref()) else {
            return Value::Null;
        };
        target.get_key(&key)
    }

    /// 按 [`keys::Setting`] 的读法读取档案 `profile`（没有给出时为当前档案）中的键 `setting`：
    /// 没有设置或者值不符合该键的取值时为默认值。
    pub fn setting<S: keys::Setting>(&self, profile: Option<&str>, setting: &S) -> S::Value {
        setting.read(&self.get_key(profile, setting.name()))
    }

    /// 用命令行给出的文字设置 `key`（`config set`，#813）：保存文字的键（路径、密钥、令牌、名称）按原样保存，
    /// `123456789012345678901234567890`、`1e5` 因此与输入的相同；其他键按 JSON 解析（数字、`true`/`false`，
    /// 以及网页保存的键的数组和对象），解析失败时作为字符串。
    ///
    /// # Errors
    /// 同 [`Self::set_key`]。
    pub fn set_key_from_text(
        &mut self,
        profile: Option<&str>,
        key: &str,
        text: &str,
    ) -> AppResult<()> {
        let (_, bare) = self.split_profile_key(profile, key);
        let value = if holds_text(key) || holds_text(&bare) {
            Value::String(text.to_string())
        } else {
            serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_string()))
        };
        self.set_key(profile, key, value)
    }

    /// `name` 是否为一个档案：文件中已有的档案，或者还没有任何设置的当前档案。
    fn has_profile(&self, name: &str) -> bool {
        self.profiles.contains_key(name) || self.current_profile == name
    }

    /// 把 `key` 设为 `value`（`config set`），按 [`Self::get_key`] 的找法写入配置文件本身或某个档案；
    /// WeFlow 不读取的键写入档案的 `extra`。
    ///
    /// # Errors
    /// 以下情况返回用法错误：`key` 是桌面版的名称（[`refuse_renamed`]），值不符合该键的取值，
    /// `key` 中写明的档案不存在，或者新档案的名称无法用来指定档案（为空，含 `.`、`/`、`\` 或控制字符，
    /// 或者是设置的名称、保留的名称）。
    pub fn set_key(&mut self, profile: Option<&str>, key: &str, value: Value) -> AppResult<()> {
        refuse_renamed(key)?;
        if key == "lang" {
            let lang = as_string(value)?;
            if !matches!(lang.as_str(), "en" | "zh") {
                return Err(AppError::usage(format!(
                    "invalid value '{lang}' for lang; use en or zh"
                )));
            }
            self.lang = Some(lang);
            return Ok(());
        }
        if let Some(name) = key
            .strip_prefix("serve_")
            .filter(|k| ServeSettings::KEYS.contains(k))
        {
            return self.serve.set(name, value);
        }
        if key == "current_profile" {
            let typed = as_string(value)?;
            // 文件中已有的档案不论名称如何都可以切换过去（手写的文件可能有 `config set` 拒绝的名称）；
            // 只检查新档案的名称（#1043）
            let name = if self.profiles.contains_key(&typed) {
                typed
            } else {
                checked_profile_name(&typed)?
            };
            self.profiles.entry(name.clone()).or_default();
            self.current_profile = name;
            return Ok(());
        }

        let named_in_key = profile.is_none();
        let (profile, key) = self.split_profile_key(profile, key);
        if let Some(name) = profile
            .as_deref()
            .filter(|name| named_in_key && !self.has_profile(name))
        {
            // `serve.port` 或 `defualt.wxid`：只有 `current_profile` 会新建档案（#813）
            let mut hints = Vec::new();
            if checked_profile_name(name).is_ok() {
                hints.push(format!("`config set current_profile {name}` makes one"));
            }
            let setting = format!("{name}_{key}");
            if is_known_key(&setting) {
                hints.push(format!("the setting is written {setting}"));
            }
            let mut message = format!("there is no profile named '{name}'");
            if !hints.is_empty() {
                message.push_str(&format!("; {}", hints.join(", and ")));
            }
            return Err(AppError::usage(message));
        }
        let target = self.profile_mut(profile.as_deref());
        match key.as_str() {
            "db_path" => target.db_path = Some(as_string(value)?),
            "decrypt_key" => target.decrypt_key = Some(as_string(value)?),
            "wxid" => target.wxid = Some(as_string(value)?),
            "image_xor_key" => {
                target.image_xor_key = Some(as_bounded(value, &keys::IMAGE_XOR_KEY)?);
            }
            "image_aes_key" => target.image_aes_key = Some(as_string(value)?),
            "cache_path" => target.cache_path = Some(as_string(value)?),
            "http_api_token" => target.http_api_token = Some(as_string(value)?),
            "ai_model_api_format" => {
                let text = as_string(value)?;
                let format = text
                    .parse::<crate::model_api::ModelApiFormat>()
                    .map_err(|_| {
                        AppError::usage(format!(
                            "invalid value '{text}' for {key}; use {}",
                            crate::model_api::ModelApiFormat::NAMES.join(" or ")
                        ))
                    })?;
                target.ai_model_api_format = Some(format.as_str().to_string());
            }
            "ai_model_api_base_url" => target.ai_model_api_base_url = Some(as_string(value)?),
            "ai_model_api_key" => target.ai_model_api_key = Some(as_string(value)?),
            "ai_model_api_model" => target.ai_model_api_model = Some(as_string(value)?),
            "ai_model_api_max_tokens" => {
                let tokens = keys::AI_MODEL_API_MAX_TOKENS;
                target.ai_model_api_max_tokens =
                    Some(as_int_in(value, tokens.name, tokens.min, tokens.max)?);
            }
            "ai_insight_enabled" => target.ai_insight_enabled = Some(as_bool(value, &key)?),
            other => {
                let value = match extra_keys::kind_of(other) {
                    Some(kind) => kind.settle(value, other)?,
                    None => value,
                };
                target.extra.insert(other.to_string(), value);
            }
        }
        Ok(())
    }

    /// 从配置文件中删除档案 `name`（`config remove-profile`）及其中的账号和密钥，WeFlow 的缓存保持不变。
    ///
    /// # Errors
    /// 没有这个档案，或者它是当前档案时返回用法错误：删除当前档案后命令就没有档案可读了。
    pub fn remove_profile(&mut self, name: &str) -> AppResult<()> {
        let shown = name.escape_debug();
        if name == self.current_profile {
            return Err(AppError::usage(format!(
                "'{shown}' is the current profile; switch to another with `config set current_profile` first"
            )));
        }
        if self.profiles.remove(name).is_none() {
            return Err(AppError::usage(format!(
                "there is no profile named '{shown}'; `config profiles` lists them"
            )));
        }
        Ok(())
    }

    /// 删除 `key` 的值（`config unset`），按 [`Self::get_key`] 的找法找到这个键。
    ///
    /// # Errors
    /// `key` 是桌面版的名称时返回用法错误（[`refuse_renamed`]）。
    pub fn unset_key(&mut self, profile: Option<&str>, key: &str) -> AppResult<()> {
        refuse_renamed(key)?;
        if key == "lang" {
            self.lang = None;
            return Ok(());
        }
        if key
            .strip_prefix("serve_")
            .is_some_and(|k| self.serve.unset(k))
        {
            return Ok(());
        }
        if key == "current_profile" {
            self.current_profile = "default".to_string();
            self.profiles
                .entry(self.current_profile.clone())
                .or_default();
            return Ok(());
        }

        let named_in_key = profile.is_none();
        let (profile, key) = self.split_profile_key(profile, key);
        if profile
            .as_deref()
            .is_some_and(|name| named_in_key && !self.has_profile(name))
        {
            // 没有要删除的值，也不为它新建档案
            return Ok(());
        }
        let target = self.profile_mut(profile.as_deref());
        match key.as_str() {
            "db_path" => target.db_path = None,
            "decrypt_key" => target.decrypt_key = None,
            "wxid" => target.wxid = None,
            "image_xor_key" => target.image_xor_key = None,
            "image_aes_key" => target.image_aes_key = None,
            "cache_path" => target.cache_path = None,
            "http_api_token" => target.http_api_token = None,
            "ai_model_api_format" => target.ai_model_api_format = None,
            "ai_model_api_base_url" => target.ai_model_api_base_url = None,
            "ai_model_api_key" => target.ai_model_api_key = None,
            "ai_model_api_model" => target.ai_model_api_model = None,
            "ai_model_api_max_tokens" => target.ai_model_api_max_tokens = None,
            "ai_insight_enabled" => target.ai_insight_enabled = None,
            other => {
                target.extra.remove(other);
            }
        }
        Ok(())
    }

    /// 把 `key` 分成档案名和键：给出了 `explicit_profile` 时用它；否则 `key` 中第一个 `.` 之前是已有的档案，
    /// 或者不是档案字段的键名时（`work.wxid`），取它作档案名；都不是时档案名为 `None`，即当前档案。
    fn split_profile_key(
        &self,
        explicit_profile: Option<&str>,
        key: &str,
    ) -> (Option<String>, String) {
        if explicit_profile.is_some() {
            return (explicit_profile.map(ToString::to_string), key.to_string());
        }
        if let Some((candidate, rest)) = key.split_once('.') {
            if self.profiles.contains_key(candidate) || !is_profile_key(candidate) {
                return (Some(candidate.to_string()), rest.to_string());
            }
        }
        (explicit_profile.map(ToString::to_string), key.to_string())
    }
}

impl ProfileConfig {
    /// 档案中 `key` 的值；没有设置时为 `null`。
    pub fn get_key(&self, key: &str) -> Value {
        match key {
            "db_path" => self
                .db_path
                .as_ref()
                .map(|value| Value::String(value.clone()))
                .unwrap_or(Value::Null),
            "decrypt_key" => self
                .decrypt_key
                .as_ref()
                .map(|value| Value::String(value.clone()))
                .unwrap_or(Value::Null),
            "wxid" => self
                .wxid
                .as_ref()
                .map(|value| Value::String(value.clone()))
                .unwrap_or(Value::Null),
            "image_xor_key" => self
                .image_xor_key
                .map(|value| Value::Number(value.into()))
                .unwrap_or(Value::Null),
            "image_aes_key" => self
                .image_aes_key
                .as_ref()
                .map(|value| Value::String(value.clone()))
                .unwrap_or(Value::Null),
            "cache_path" => self
                .cache_path
                .as_ref()
                .map(|value| Value::String(value.clone()))
                .unwrap_or(Value::Null),
            "http_api_token" => self
                .http_api_token
                .as_ref()
                .map(|value| Value::String(value.clone()))
                .unwrap_or(Value::Null),
            "ai_model_api_format" => self
                .ai_model_api_format
                .as_ref()
                .map(|v| Value::String(v.clone()))
                .unwrap_or(Value::Null),
            "ai_model_api_base_url" => self
                .ai_model_api_base_url
                .as_ref()
                .map(|v| Value::String(v.clone()))
                .unwrap_or(Value::Null),
            "ai_model_api_key" => self
                .ai_model_api_key
                .as_ref()
                .map(|v| Value::String(v.clone()))
                .unwrap_or(Value::Null),
            "ai_model_api_model" => self
                .ai_model_api_model
                .as_ref()
                .map(|v| Value::String(v.clone()))
                .unwrap_or(Value::Null),
            "ai_model_api_max_tokens" => self
                .ai_model_api_max_tokens
                .map(|v| Value::Number(v.into()))
                .unwrap_or(Value::Null),
            "ai_insight_enabled" => self
                .ai_insight_enabled
                .map(Value::Bool)
                .unwrap_or(Value::Null),
            other => self.extra.get(other).cloned().unwrap_or(Value::Null),
        }
    }
}

/// 微信数据目录 `db_path` 下 `wxid` 的账号目录；`db_path` 本身就是账号目录时为它自己。
///
/// 先按配置的 `wxid` 找，再按去掉目录后缀的 id 找（[`clean_account_dir_name`]）。每个 id 先找与它同名的目录，
/// 再按名称顺序找 id 加上微信添加的 `_<4 个字符>` 后缀的目录，所以结果不取决于列出目录的顺序。
/// 找不到账号目录时为 `db_path/<去掉后缀的 id>`。
///
/// `lily_1998` 既可能是一个 id，也可能是 `lily` 的目录名，所以它没有自己的目录时不取 `lily_ab12`：
/// 那可能是另一个账号的（#1652）。知道数据库密钥时用 `resolve_account_dir_opened_by` 分清。
pub fn resolve_account_dir(db_path: &str, wxid: &str) -> PathBuf {
    resolve_account_dir_opened_by(db_path, wxid, |_| false)
}

/// 同 [`resolve_account_dir`]，另外 `opens` 判断配置的密钥能不能打开一个目录的数据库：
/// 去掉后缀的 id 加上别的后缀的目录，打得开的就是这个账号改过名的目录，可以取。
/// 只对分不清是不是别的账号的目录调用它：微信分配的 id（`wxid_` 开头）中没有别的 `_`，不会分不清。
pub(crate) fn resolve_account_dir_opened_by(
    db_path: &str,
    wxid: &str,
    mut opens: impl FnMut(&Path) -> bool,
) -> PathBuf {
    let root = expand_home(db_path);
    if is_account_dir(&root) {
        return root;
    }
    let configured = wxid.trim();
    let cleaned = clean_account_dir_name(wxid);
    let mut folders: Option<Vec<(String, PathBuf)>> = None;
    for id in [configured, cleaned.as_str()] {
        if id.is_empty() {
            continue;
        }
        let direct = root.join(id);
        if is_account_dir(&direct) {
            return direct;
        }
        let own = id == configured || starts_as_assigned(id);
        let folders = folders.get_or_insert_with(|| account_folders(&root));
        let mut named = folders
            .iter()
            .filter(|(name, _)| names_account(name, id))
            .map(|(_, path)| path);
        if let Some(path) = named.find(|path| own || opens(path)) {
            return path.clone();
        }
    }
    root.join(cleaned)
}

/// `root` 下一层的账号目录及其名称，按名称排序。
fn account_folders(root: &Path) -> Vec<(String, PathBuf)> {
    let mut folders: Vec<(String, PathBuf)> = fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| {
            (
                entry.file_name().to_string_lossy().into_owned(),
                entry.path(),
            )
        })
        .filter(|(_, path)| is_account_dir(path))
        .collect();
    folders.sort();
    folders
}

/// 配置的账号没有去过后缀的名称：[`resolve_account_dir`] 找到的目录属于 `wxid`（[`names_account`]）时为目录名，
/// 否则（没有 `db_path`，或没有这样的目录）为配置的 `wxid`；没有配置 `wxid` 时为空。
///
/// `lily_1998` 和 `lily_2000` 去掉后缀都是 `lily`，所以判断一个 id 是不是账号自己时拿这个名称比较：
/// `lily_1998_ab12` 只属于 `lily_1998`，`lily_ab12` 只属于 `lily`。名称是 `lily_1998` 时分不清 id 是
/// `lily_1998` 还是 `lily`，两个都算账号自己。
///
/// `wxid` 写成账号目录的路径（[`is_path`]）时，不比较名称，就是找到的目录的名称（#1663）：读的是它。
///
/// 业务层由 [`Owner`](crate::owner::Owner) 拿它判断。
pub(crate) fn account_name(db_path: Option<&str>, wxid: &str) -> String {
    match db_path.filter(|path| !path.trim().is_empty()) {
        Some(path) => account_name_in(&resolve_account_dir(path, wxid), wxid),
        None => wxid.trim().to_string(),
    }
}

/// 已找到账号目录 `account_dir` 时的 [`account_name`]。
pub(crate) fn account_name_in(account_dir: &Path, wxid: &str) -> String {
    let configured = wxid.trim();
    let name = if is_path(configured) {
        account_folder_name(account_dir).filter(|_| is_account_dir(account_dir))
    } else {
        account_dir
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| names_account(name, configured))
    };
    name.unwrap_or_else(|| configured.to_string())
}

/// 配置的账号的 id（裸 wxid）：账号目录名是 `wxid` 加上后缀（[`account_name`]）时，`wxid` 本身就是 id；
/// 否则 id 是 `wxid` 去掉后缀的部分（[`clean_account_dir_name`]）。`wxid` 写成路径时去掉的是账号目录名的后缀。
pub(crate) fn account_wxid(db_path: Option<&str>, wxid: &str) -> String {
    let cleaned = clean_account_dir_name(wxid);
    if cleaned == wxid.trim() && !is_path(&cleaned) {
        return cleaned;
    }
    account_wxid_named(&account_name(db_path, wxid), wxid)
}

/// 已知账号的名称 `name` 时的 [`account_wxid`]。
pub(crate) fn account_wxid_named(name: &str, wxid: &str) -> String {
    let configured = wxid.trim();
    if is_path(configured) {
        clean_account_dir_name(name)
    } else if name.len() > configured.len() {
        configured.to_string()
    } else {
        clean_account_dir_name(configured)
    }
}

/// 配置的 `wxid` 是否不是一个名字（[`is_plain_name`]），而是写成了路径，如账号目录的完整路径：
/// 它拼在数据目录之后就是账号目录，读取照常。
pub(crate) fn is_path(wxid: &str) -> bool {
    !wxid.is_empty() && !is_plain_name(wxid)
}

/// 账号目录 `account_dir` 的名称；路径以 `..` 结尾、写不出名称时按系统解析后的路径求。
pub(crate) fn account_folder_name(account_dir: &Path) -> Option<String> {
    let name_of = |dir: &Path| Some(dir.file_name()?.to_string_lossy().into_owned());
    name_of(account_dir).or_else(|| name_of(&fs::canonicalize(account_dir).ok()?))
}

/// 把 `path` 开头的 `~` 换成运行它的用户的主目录（在 `sudo` 下为调用者的主目录）。
pub fn expand_home(path: &str) -> PathBuf {
    if path == "~" {
        return crate::sudo_caller::home_dir().unwrap_or_else(|| PathBuf::from(path));
    }
    if let Some(rest) = path.strip_prefix("~/") {
        if let Some(home) = crate::sudo_caller::home_dir() {
            return home.join(rest);
        }
    }
    PathBuf::from(path)
}

/// 配置文件的位置：用 `config set config_path` 选过的路径，否则为主文件夹中的 `config.json`；
/// 找不到主文件夹时为 `None`。
pub fn default_config_path() -> Option<PathBuf> {
    saved_config_path().or_else(|| default_home_dir().ok().map(|dir| dir.join("config.json")))
}

/// 对 `<config>.lock` 加排他锁，返回的文件被丢弃时释放。
fn lock_config(path: &Path) -> Result<fs::File> {
    if let Some(parent) = path.parent() {
        crate::private_files::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    crate::fs_atomic::lock_beside(path)
        .with_context(|| format!("failed to lock {}.lock", path.display()))
}

/// 默认主文件夹中记录 `config set config_path` 所选路径的文件。
fn config_pointer_file() -> Option<PathBuf> {
    default_home_dir().ok().map(|dir| dir.join("config_path"))
}

/// 用 `config set config_path` 选过的配置文件路径；为 `None` 时使用默认位置。
fn saved_config_path() -> Option<PathBuf> {
    let text = fs::read_to_string(config_pointer_file()?).ok()?;
    let text = text.trim();
    (!text.is_empty()).then(|| PathBuf::from(text))
}

/// 恢复使用默认位置的配置文件。
///
/// # Errors
/// 找不到平台配置目录，或者无法删除记录路径的文件时，返回配置错误。
pub fn clear_saved_config_path() -> AppResult<()> {
    let pointer = config_pointer_file()
        .ok_or_else(|| AppError::config("failed to locate platform config directory"))?;
    set_saved_config_path(&pointer.with_file_name("config.json"))
}

/// 记住 `path`，之后的运行使用这个配置文件；`path` 是默认位置时清除这项设置。
///
/// # Errors
/// 找不到平台配置目录，或者无法写入、删除记录路径的文件时，返回配置错误。
pub fn set_saved_config_path(path: &Path) -> AppResult<()> {
    let pointer = config_pointer_file()
        .ok_or_else(|| AppError::config("failed to locate platform config directory"))?;
    let default_path = pointer.with_file_name("config.json");
    if path == default_path {
        return match fs::remove_file(&pointer) {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(AppError::config(
                format!("failed to update {}: {err}", pointer.display()),
            )),
            _ => Ok(()),
        };
    }
    if let Some(parent) = pointer.parent() {
        crate::private_files::create_dir_all(parent).map_err(|err| {
            AppError::config(format!("failed to create {}: {err}", parent.display()))
        })?;
    }
    fs::write(&pointer, path.to_string_lossy().as_bytes())
        .map_err(|err| AppError::config(format!("failed to write {}: {err}", pointer.display())))
}

/// `WEFLOW_HOME`；没有设置或只有空白时为运行它的用户的配置目录下的 `weflow`（在 `sudo` 下为调用者的，#855）。
fn default_home_dir() -> AppResult<PathBuf> {
    if let Ok(home) = env::var("WEFLOW_HOME") {
        if !home.trim().is_empty() {
            return Ok(PathBuf::from(home));
        }
    }
    crate::sudo_caller::config_dir()
        .map(|dir| dir.join("weflow"))
        .ok_or_else(|| AppError::config("failed to locate platform config directory"))
}

/// `name` 是微信分配的 id，或者它的账号目录名：以 `wxid_` 开头，不分大小写。自己取名的微信号不会这样开头。
pub(crate) fn starts_as_assigned(name: &str) -> bool {
    name.get(..5)
        .is_some_and(|head| head.eq_ignore_ascii_case("wxid_"))
}

/// 账号目录名中的账号 id。
///
/// `wxid_abc_1a2b` 为 `wxid_abc`，`name_1a2b` 为 `name`；不带微信添加的 4 个字符后缀的名称本身就是 id。
pub fn clean_account_dir_name(dir_name: &str) -> String {
    let trimmed = dir_name.trim();
    if starts_as_assigned(trimmed) {
        // `wxid_` 加上到下一个下划线为止的部分
        let rest = &trimmed[5..];
        return match rest.find('_') {
            Some(0) => trimmed.to_string(),
            Some(end) => trimmed[..5 + end].to_string(),
            None => trimmed.to_string(),
        };
    }
    match trimmed.rsplit_once('_') {
        Some((head, tail))
            if !head.is_empty()
                && tail.len() == 4
                && tail.bytes().all(|b| b.is_ascii_alphanumeric()) =>
        {
            head.to_string()
        }
        _ => trimmed.to_string(),
    }
}

/// `path` 是否为微信 4.x 的账号目录，即其中有数据库层读取的 `db_storage`。
pub fn is_account_dir(path: &Path) -> bool {
    path.join("db_storage").is_dir()
}

/// 档案（[`ProfileConfig`]）的各个字段在 `config set` 中的键名。
const PROFILE_KEYS: &[&str] = &[
    "db_path",
    "decrypt_key",
    "wxid",
    "image_xor_key",
    "image_aes_key",
    "cache_path",
    "http_api_token",
    "ai_model_api_format",
    "ai_model_api_base_url",
    "ai_model_api_key",
    "ai_model_api_model",
    "ai_model_api_max_tokens",
    "ai_insight_enabled",
];

fn is_profile_key(key: &str) -> bool {
    PROFILE_KEYS.contains(&key)
}

/// `key` 是否为保存文字的键：按输入原样保存，从不读成数字（#813）。
fn holds_text(key: &str) -> bool {
    matches!(
        key,
        "db_path"
            | "decrypt_key"
            | "wxid"
            | "image_aes_key"
            | "cache_path"
            | "http_api_token"
            | "ai_model_api_format"
            | "ai_model_api_base_url"
            | "ai_model_api_key"
            | "ai_model_api_model"
            | "lang"
            | "current_profile"
            | "serve_host"
    ) || extra_keys::holds_text(key)
}

/// 配置文件本身的设置中 `serve_*` 以外的键；`serve_*` 见 [`ServeSettings::KEYS`]。
const FILE_KEYS: &[&str] = &["lang", "current_profile"];

/// `config set --help` 列出的全部键，记录在默认位置旁的 `config_path` 除外：档案的字段、
/// WeFlow 读取的档案中的其他键、配置文件本身的设置和 `serve` 的设置。
pub fn known_keys() -> impl Iterator<Item = String> {
    // 拼错的键与两个键同样接近时，`near_known_key` 取这个顺序中靠前的一个
    PROFILE_KEYS
        .iter()
        .chain(FILE_KEYS)
        .chain(extra_keys::KEYS.iter().map(|(k, _)| k))
        .map(|k| (*k).to_string())
        .chain(ServeSettings::KEYS.iter().map(|k| format!("serve_{k}")))
}

/// `key`（不带档案）是否为 `config set --help` 列出的键。
fn is_known_key(key: &str) -> bool {
    is_profile_key(key)
        || FILE_KEYS.contains(&key)
        || extra_keys::is_extra_key(key)
        || key
            .strip_prefix("serve_")
            .is_some_and(|k| ServeSettings::KEYS.contains(&k))
}

/// `config set` 不认识的 `key` 像是哪个已知键的拼写错误（如 `decrypt_ky`、`dbpath`，#813）；
/// `key` 是已知键或不像任何已知键时为 `None`。
///
/// 这样的键仍然保存在档案的其他设置中，因为网页在那里保存自己的设置。
pub fn near_known_key(key: &str) -> Option<String> {
    let bare = key.split_once('.').map_or(key, |(_, k)| k);
    if is_known_key(bare) {
        return None;
    }
    let plain = |k: &str| -> Vec<char> {
        k.chars()
            .filter(|c| *c != '_')
            .flat_map(char::to_lowercase)
            .collect()
    };
    let typed = plain(bare);
    known_keys()
        .map(|k| {
            let known = plain(&k);
            // 最多容许已知键长度五分之一处的错误（至少一处），自定义的短键（`name`）因此不会被当成 `lang`
            let near = (known.len() / 5).max(1);
            (edit_distance(&typed, &known), near, k)
        })
        .filter(|(d, near, _)| d <= near)
        .min_by_key(|(d, _, _)| *d)
        .map(|(_, _, k)| k)
}

/// 把 `a` 变成 `b` 需要的错误数：多一个、少一个或换了一个字母，或者相邻两个字母互换（`serve_prot`），各算一处，
/// 即最优字符串对齐距离（optimal string alignment distance）。
fn edit_distance(a: &[char], b: &[char]) -> usize {
    let mut two_back: Vec<usize> = vec![0; b.len() + 1];
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut current = vec![i; b.len() + 1];
        for j in 1..=b.len() {
            let changed = usize::from(a[i - 1] != b[j - 1]);
            let mut slips = (previous[j - 1] + changed)
                .min(previous[j] + 1)
                .min(current[j - 1] + 1);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                slips = slips.min(two_back[j - 2] + 1);
            }
            current[j] = slips;
        }
        two_back = std::mem::replace(&mut previous, current);
    }
    previous[b.len()]
}

/// 去掉解析器的报错 `message` 中在需要另一种类型的位置找到的值，因为这个值可能是密钥（#1044）：
/// ``invalid type: integer `42`, expected a string`` 变成 `invalid type, expected a string`。
fn without_found_value(message: &str) -> String {
    for kind in ["invalid type", "invalid value"] {
        let wanted = message
            .strip_prefix(kind)
            .and_then(|rest| rest.strip_prefix(": "))
            .and_then(|rest| rest.rsplit_once(", expected "));
        if let Some((_, expected)) = wanted {
            return format!("{kind}, expected {expected}");
        }
    }
    message.to_string()
}

fn as_string(value: Value) -> AppResult<String> {
    match value {
        Value::String(s) => Ok(s),
        Value::Number(n) => Ok(n.to_string()),
        Value::Bool(b) => Ok(b.to_string()),
        _ => Err(AppError::usage("expected scalar string value")),
    }
}

fn as_i64(value: Value) -> AppResult<i64> {
    match value {
        Value::Number(n) => n
            .as_i64()
            .ok_or_else(|| AppError::usage("expected integer value")),
        Value::String(s) => s
            .parse::<i64>()
            .map_err(|_| AppError::usage("expected integer value")),
        _ => Err(AppError::usage("expected integer value")),
    }
}

/// 键 `key` 的 `min` 到 `max` 之间的整数，转换成它要设置的字段的类型；范围外的值返回用法错误，
/// 不会被之后的 `as` 转换回绕。
fn as_int_in<T: TryFrom<i64>>(value: Value, key: &str, min: i64, max: i64) -> AppResult<T> {
    let n = as_i64(value)?;
    T::try_from(n)
        .ok()
        .filter(|_| (min..=max).contains(&n))
        .ok_or_else(|| {
            AppError::usage(format!(
                "invalid value {n} for {key}; use a whole number from {min} to {max}"
            ))
        })
}

/// `bounds` 范围内的整数，转换成它要设置的字段的类型（[`as_int_in`]）。
fn as_bounded<T: TryFrom<i64>>(value: Value, bounds: &keys::Bounds) -> AppResult<T> {
    as_int_in(value, bounds.name, bounds.min, bounds.max)
}

/// 键 `key` 的开关值：`true`、`false`，或者 `1`/`0`、`yes`/`no`、`on`/`off`，不分大小写；其他值返回用法错误。
fn as_bool(value: Value, key: &str) -> AppResult<bool> {
    let text = match &value {
        Value::Bool(b) => return Ok(*b),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.trim().to_ascii_lowercase(),
        _ => String::new(),
    };
    match text.as_str() {
        "true" | "1" | "yes" | "on" => Ok(true),
        "false" | "0" | "no" | "off" => Ok(false),
        _ => {
            let shown = match &value {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            Err(AppError::usage(format!(
                "invalid value '{shown}' for {key}; use true or false"
            )))
        }
    }
}

/// 键 `key` 的秒数，0 或更大的整数；可以是数字，也可以是含数字的文字。
fn as_seconds(value: Value, key: &str) -> AppResult<u64> {
    let text = match &value {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    crate::output::parse_delay(&text).ok_or_else(|| {
        AppError::usage(format!(
            "invalid value '{text}' for {key}; use a whole number of seconds, 0 or more"
        ))
    })
}

/// `config set` 列出的键名以外，档案不能使用的名称：配置文件本身的顶层键，以及记录在默认位置旁的 `config_path`。
const RESERVED_PROFILE_NAMES: &[&str] = &["profiles", "serve", "config_path"];

/// 用 `typed` 新建档案时的名称，去掉了首尾的空白（#1043）；名称不能用来指定档案时返回用法错误。
///
/// `<档案>.<键>` 在第一个 `.` 处分开，所以含 `.` 的名称无法用来指定档案；与键同名的名称也会混淆：
/// `wxid.db_path` 读作档案 `wxid` 的键，而 `wxid` 本身是当前档案的键。
fn checked_profile_name(typed: &str) -> AppResult<String> {
    let name = typed.trim();
    if name.is_empty() {
        return Err(AppError::usage("a profile name cannot be empty"));
    }
    let shown = name.escape_debug();
    if name
        .chars()
        .any(|c| matches!(c, '.' | '/' | '\\') || c.is_control())
    {
        return Err(AppError::usage(format!(
            "invalid profile name '{shown}'; a name cannot hold a dot, a slash, a backslash or a control character"
        )));
    }
    if is_known_key(name) || RESERVED_PROFILE_NAMES.contains(&name) {
        return Err(AppError::usage(format!(
            "'{shown}' is reserved for the config file's own settings; choose another profile name"
        )));
    }
    Ok(name.to_string())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::json;

    use super::*;

    #[test]
    fn debug_shows_whether_keys_are_set_but_never_their_values() {
        let profile = ProfileConfig {
            db_path: Some("data-dir".into()),
            decrypt_key: Some("db-key-secret".into()),
            image_xor_key: Some(173),
            image_aes_key: Some("aes-key-secret".into()),
            http_api_token: Some("token-secret".into()),
            ai_model_api_key: Some("model-key-secret".into()),
            extra: BTreeMap::from([("kept".to_string(), json!("extra-secret"))]),
            ..ProfileConfig::default()
        };
        let mut store = ConfigStore::default();
        store.profiles.insert("default".into(), profile);
        let shown = format!("{store:?}");
        for secret in [
            "db-key-secret",
            "173",
            "aes-key-secret",
            "token-secret",
            "model-key-secret",
            "extra-secret",
        ] {
            assert!(!shown.contains(secret), "{secret} in {shown}");
        }
        for visible in [
            "data-dir",
            "decrypt_key: Some(..)",
            "wxid: None",
            "\"kept\"",
        ] {
            assert!(shown.contains(visible), "{visible} not in {shown}");
        }
    }

    #[test]
    fn resolves_account_dir_with_wechat_suffix() {
        let dir = temp_dir("weflow-account-dir");
        let account = dir.join("wxid_abc_1234");
        fs::create_dir_all(account.join("db_storage/session")).unwrap();

        let resolved = resolve_account_dir(dir.to_str().unwrap(), "wxid_abc");
        assert_eq!(resolved, account);
    }

    #[test]
    fn account_folder_names_lose_the_suffix_wechat_adds() {
        for (name, id) in [
            ("wxid_abc123_1a2b", "wxid_abc123"),
            ("WXID_abc", "WXID_abc"),
            // `wxid_` 后的 4 个字符是 id 的一部分，不是后缀
            ("wxid_ab12", "wxid_ab12"),
            ("wxid__ab12", "wxid__ab12"),
            ("wxid_", "wxid_"),
            ("alice_9x9z", "alice"),
            ("alice_toolong", "alice_toolong"),
            ("_ab12", "_ab12"),
            ("plain", "plain"),
            ("  someone_a1b2 ", "someone"),
            ("  ", ""),
        ] {
            assert_eq!(clean_account_dir_name(name), id, "{name:?}");
        }
    }

    /// `wxid_` 后只有 4 个字符的 id 对应它自己的目录，而不是每个账号的目录。
    #[test]
    fn a_short_wxid_resolves_to_its_own_folder() {
        let dir = temp_dir("weflow-account-short");
        let other = dir.join("wxid_zz99_1234");
        let own = dir.join("wxid_ab12_5678");
        fs::create_dir_all(other.join("db_storage")).unwrap();
        fs::create_dir_all(own.join("db_storage")).unwrap();
        assert_eq!(resolve_account_dir(dir.to_str().unwrap(), "wxid_ab12"), own);
    }

    /// 自定义的 id 是另一个账号的 id 的开头时，找到的是它自己的目录，而不是那个更长的 id 的目录。
    #[test]
    fn a_custom_id_does_not_resolve_to_a_longer_id_it_starts() {
        let dir = temp_dir("weflow-account-prefix");
        let own = dir.join("john_abcd");
        let other = dir.join("john_smith_wxyz");
        fs::create_dir_all(own.join("db_storage")).unwrap();
        fs::create_dir_all(other.join("db_storage")).unwrap();
        let root = dir.to_str().unwrap();
        assert_eq!(resolve_account_dir(root, "john"), own);
        assert_eq!(resolve_account_dir(root, "john_smith"), other);
    }

    /// 只有更长的 id 的目录时，作为它开头的更短的 id 没有目录。
    #[test]
    fn a_custom_id_without_its_folder_does_not_take_a_longer_ids() {
        let dir = temp_dir("weflow-account-prefix-only");
        fs::create_dir_all(dir.join("john_smith_wxyz/db_storage")).unwrap();
        assert_eq!(
            resolve_account_dir(dir.to_str().unwrap(), "john"),
            dir.join("john")
        );
    }

    /// 以更短的 id 命名的目录，不是在这个 id 后面加上形似后缀的结尾的 id 的目录。
    #[test]
    fn an_id_does_not_resolve_to_a_shorter_id_it_extends() {
        let dir = temp_dir("weflow-account-shorter");
        fs::create_dir_all(dir.join("john/db_storage")).unwrap();
        let own = dir.join("john_ab-c_wxyz");
        fs::create_dir_all(own.join("db_storage")).unwrap();
        assert_eq!(resolve_account_dir(dir.to_str().unwrap(), "john_ab-c"), own);
    }

    /// 结尾形似目录后缀的 id 仍然先找到自己的目录，而不是更短的 id 的目录。
    #[test]
    fn an_id_with_a_suffix_shaped_tail_resolves_to_its_own_folder() {
        let dir = temp_dir("weflow-account-tail");
        let own = dir.join("lily_1998_a1b2");
        fs::create_dir_all(own.join("db_storage")).unwrap();
        fs::create_dir_all(dir.join("lily_wxyz/db_storage")).unwrap();
        assert_eq!(resolve_account_dir(dir.to_str().unwrap(), "lily_1998"), own);
        // 目录本身的名称（包括后缀）也是一个 id
        assert_eq!(
            resolve_account_dir(dir.to_str().unwrap(), "lily_wxyz"),
            dir.join("lily_wxyz")
        );
    }

    /// 数据目录中有 `folders` 这些账号目录、密钥打得开 `opened` 时，配置的 `wxid` 的账号目录名；没有时为 `None`。
    fn folder_of(folders: &[&str], wxid: &str, opened: Option<&str>) -> Option<String> {
        let dir = temp_dir("weflow-account-like");
        for folder in folders {
            fs::create_dir_all(dir.join(folder).join("db_storage")).unwrap();
        }
        let found = resolve_account_dir_opened_by(dir.to_str().unwrap(), wxid, |path| {
            path.file_name().and_then(|name| name.to_str()) == opened
        });
        is_account_dir(&found).then(|| found.file_name().unwrap().to_string_lossy().into_owned())
    }

    /// 配置的 wxid（id 或账号目录名）和数据目录里的账号目录的各种组合：有自己的目录时取自己的；
    /// 没有时，形似的另一个 id 的目录只有密钥打得开才取（#1652）。改过名、但认得出是自己的目录照常使用。
    #[test]
    fn the_folder_of_an_id_like_the_configured_one_is_taken_only_when_the_key_opens_it() {
        for (folders, wxid, own) in [
            // 微信给的目录，写成 id 或目录名，旁边有形似的
            (
                &["lily_1998_ab12", "lily_cd34"][..],
                "lily_1998",
                Some("lily_1998_ab12"),
            ),
            (
                &["lily_1998_ab12", "lily_cd34"],
                "lily_1998_ab12",
                Some("lily_1998_ab12"),
            ),
            (&["lily_1998_ab12", "lily_cd34"], "lily", Some("lily_cd34")),
            (
                &["lily_1998_ab12", "lily_cd34"],
                " lily_cd34 ",
                Some("lily_cd34"),
            ),
            // 改过名的目录：换了结尾，或者去掉了结尾
            (&["lily_2024", "bob_ab12"], "lily", Some("lily_2024")),
            (&["lily", "bob_ab12"], "lily", Some("lily")),
            (&["lily", "bob_ab12"], "lily_ab12", Some("lily")),
            // 微信分配的 id 里没有别的 `_`：目录名只能是它加上结尾
            (&["wxid_abc_9z9z"], "wxid_abc", Some("wxid_abc_9z9z")),
            (&["wxid_abc_9z9z"], "wxid_abc_1a2b", Some("wxid_abc_9z9z")),
            (&["wxid_abc"], "wxid_abc_1a2b", Some("wxid_abc")),
            (&["wxid_abc_9z9z"], "wxid_abc_backup", Some("wxid_abc_9z9z")),
            (&["wxid_abcd_9z9z"], "wxid_abc_1a2b", None),
            // 没有自己的目录
            (&["lily_1998_ab12"], "lily", None),
            (&["bob_ab12"], "lily_1998", None),
            (&[], "lily_1998", None),
        ] {
            let case = format!("{wxid:?} in {folders:?}");
            assert_eq!(folder_of(folders, wxid, None).as_deref(), own, "{case}");
        }
        // `lily_1998` 可能是另一个 id，也可能是 `lily` 的目录名，目录后来改过名
        for (folders, wxid) in [
            (&["lily_ab12"][..], "lily_1998"),
            (&["lily_ab12", "lily_cd34", "bob_ab12"], "lily_1998"),
            (&["lily_1998_ab12"], "lily_1998_cd34"),
        ] {
            let case = format!("{wxid:?} in {folders:?}");
            assert_eq!(folder_of(folders, wxid, None), None, "{case}");
            assert_eq!(folder_of(folders, wxid, Some("bob_ab12")), None, "{case}");
            for like in folders.iter().filter(|name| name.starts_with("lily")) {
                let found = folder_of(folders, wxid, Some(like));
                assert_eq!(found.as_deref(), Some(*like), "{case}");
            }
        }
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(48))]

        /// 数据目录里有任意几个账号的目录（id 加上 `_` 和 4 个字符）时，不论配置写成 id 还是目录名：
        /// 自己的目录在就取它，不在就不取任何别人的。
        #[test]
        fn any_account_takes_its_own_folder_or_none(
            own in "wxid_[a-c0-9]{2}|[a-b]{1,2}(_[a-b0-1]{4})?",
            others in proptest::collection::vec("wxid_[a-c0-9]{2}|[a-b]{1,2}(_[a-b0-1]{4})?", 0..4),
            longer in "[a-b0-1]{4}",
            suffixes in proptest::array::uniform3("[0-9a-f]{4}"),
        ) {
            let own_folder = format!("{own}_{}", suffixes[0]);
            let mut ids = others;
            // 形似自己的 id：自己的去掉结尾、加上结尾
            ids.extend(own.rsplit_once('_').map(|(head, _)| head.to_string()));
            ids.push(format!("{own}_{longer}"));
            let mut folders: Vec<String> = ids
                .iter()
                .filter(|id| **id != own && **id != own_folder)
                .map(|id| format!("{id}_{}", suffixes[1]))
                // 一个账号的目录名恰好是另一个账号的 id 时，只看名字分不清
                .filter(|folder| *folder != own && *folder != own_folder)
                .collect();
            for with_own in [false, true] {
                if with_own {
                    folders.push(own_folder.clone());
                }
                let names: Vec<&str> = folders.iter().map(String::as_str).collect();
                let want = with_own.then(|| own_folder.clone());
                for wxid in [&own, &own_folder] {
                    proptest::prop_assert_eq!(
                        &folder_of(&names, wxid, None), &want, "{:?} in {:?}", wxid, names
                    );
                }
            }
        }
    }

    /// 同一个账号有多个目录时，不论列出目录的顺序如何，都取名称排在最前的一个。
    #[test]
    fn several_folders_of_one_account_resolve_to_the_first_by_name() {
        let dir = temp_dir("weflow-account-several");
        for name in ["john_zz99", "john_ab12", "john_mm55"] {
            fs::create_dir_all(dir.join(name).join("db_storage")).unwrap();
        }
        // 不是账号目录：没有 `db_storage`
        fs::create_dir_all(dir.join("john_aaaa")).unwrap();
        fs::write(dir.join("john_0000"), b"").unwrap();
        assert_eq!(
            resolve_account_dir(dir.to_str().unwrap(), "john"),
            dir.join("john_ab12")
        );
    }

    /// 有 `weflow ffmpeg set baseurl` 的旧版本写的配置文件仍能读取，其中的这个键被丢掉。
    #[test]
    fn a_config_with_the_old_ffmpeg_mirror_still_loads() {
        let dir = temp_dir("weflow-config-ffmpeg");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        fs::write(
            &path,
            json!({
                "current_profile": "default",
                "lang": "zh",
                "ffmpeg_base_url": "https://registry.npmmirror.com/-/binary/ffmpeg-static",
                "profiles": { "default": { "wxid": "wxid_test" } }
            })
            .to_string(),
        )
        .unwrap();
        let store = ConfigStore::load(&path).unwrap();
        assert_eq!(store.lang.as_deref(), Some("zh"));
        assert_eq!(store.get_key(None, "default.wxid"), json!("wxid_test"));
        assert!(!serde_json::to_string(&store).unwrap().contains("ffmpeg"));
    }

    /// WeFlow 7.0.0 及更早版本写的、用了桌面版名称的配置文件，读取时换成键自己的名称（#1021）。
    #[test]
    fn the_desktop_names_of_an_old_config_file_are_read_as_the_keys() {
        let dir = temp_dir("weflow-config-desktop-names");
        let path = dir.join("config.json");
        fs::write(
            &path,
            json!({
                "current_profile": "default",
                "profiles": {
                    "default": { "wxid": "wxid_test", "ai_model_api_model": "kept", "extra": {
                        "aiInsightAllowContext": true,
                        "autoDownloadWhitelist": ["a@chatroom"],
                        "aiInsightApiBaseUrl": "https://api.example.com",
                        "aiInsightApiModel": "old",
                        "aiModelApiMaxTokens": "many",
                        "my_own": 1
                    } },
                    "work": { "extra": { "aiFootprintEnabled": true } }
                }
            })
            .to_string(),
        )
        .unwrap();
        let store = ConfigStore::load(&path).unwrap();
        assert_eq!(store.get_key(None, "ai_insight_allow_context"), json!(true));
        assert_eq!(
            store.get_key(None, "auto_download_whitelist"),
            json!(["a@chatroom"])
        );
        assert_eq!(
            store.get_key(None, "ai_model_api_base_url"),
            json!("https://api.example.com")
        );
        // 已经用自己的名称设置过的键保留原值；不符合该键取值的值留在旧名称下
        assert_eq!(store.get_key(None, "ai_model_api_model"), json!("kept"));
        assert_eq!(store.get_key(None, "ai_model_api_max_tokens"), Value::Null);
        assert_eq!(
            store.profiles["default"].extra.keys().collect::<Vec<_>>(),
            [
                "aiModelApiMaxTokens",
                "ai_insight_allow_context",
                "auto_download_whitelist",
                "my_own"
            ]
        );
        assert_eq!(
            store.get_key(None, "work.ai_footprint_enabled"),
            json!(true)
        );
        // 保存时用键自己的名称
        store.save(&path).unwrap();
        let saved = fs::read_to_string(&path).unwrap();
        assert!(!saved.contains("aiInsightAllowContext"), "{saved}");
        assert!(saved.contains("ai_insight_allow_context"), "{saved}");
    }

    /// 桌面版的名称不是键：设置或删除它时报错，并给出键自己的名称（#1021）。
    #[test]
    fn the_desktop_names_are_refused() {
        let mut store = ConfigStore::default();
        for key in [
            "dbPath",
            "work.myWxid",
            "aiInsightAllowContext",
            "currentProfile",
        ] {
            let err = store.set_key_from_text(None, key, "x").unwrap_err();
            assert_eq!(err.code, "invalid_arguments", "{key}");
            assert!(err.message.contains("it is written"), "{}", err.message);
            assert!(store.unset_key(None, key).is_err(), "{key}");
        }
        assert_eq!(store.get_key(None, "db_path"), Value::Null);
    }

    #[test]
    fn gets_profile_keys_and_extra_values() {
        let mut store = ConfigStore::default();
        store
            .set_key(None, "default.wxid", Value::String("wxid_test".to_string()))
            .unwrap();
        store
            .set_key(
                None,
                "default.custom",
                Value::String("custom_value".to_string()),
            )
            .unwrap();

        assert_eq!(
            store.get_key(None, "default.wxid"),
            Value::String("wxid_test".to_string())
        );
        assert_eq!(
            store.get_key(None, "custom"),
            Value::String("custom_value".to_string())
        );
    }

    #[test]
    fn concurrent_updates_keep_every_key() {
        let dir = temp_dir("weflow-config-concurrent");
        let path = dir.join("config.json");
        std::thread::scope(|s| {
            for i in 0..32 {
                let path = &path;
                s.spawn(move || {
                    ConfigStore::update(path, |c| c.set_key(None, &format!("k{i}"), json!(i)))
                        .unwrap();
                });
            }
        });
        let saved = ConfigStore::load(&path).unwrap();
        for i in 0..32 {
            assert_eq!(
                saved.get_key(None, &format!("k{i}")),
                json!(i),
                "k{i} was lost"
            );
        }
        let names: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            names
                .iter()
                .all(|n| n == "config.json" || n == "config.json.lock"),
            "{names:?}"
        );
    }

    #[test]
    fn failed_update_leaves_the_file_unchanged() {
        let dir = temp_dir("weflow-config-failed-update");
        let path = dir.join("config.json");
        ConfigStore::update(&path, |c| c.set_key(None, "wxid", json!("wxid_a"))).unwrap();
        let before = fs::read(&path).unwrap();
        assert!(
            ConfigStore::update(&path, |c| c.set_key(None, "image_xor_key", json!(256))).is_err()
        );
        assert_eq!(fs::read(&path).unwrap(), before);
    }

    /// 配置文件中有密钥：它的文件夹、文件本身和锁文件创建时只允许所有者访问，
    /// 其他人能读取的文件在下一次保存时收紧（#812）。
    #[cfg(unix)]
    #[test]
    fn the_config_is_its_owners_only() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| fs::metadata(path).map_or(0, |m| m.permissions().mode() & 0o777);
        let dir = temp_dir("weflow-config-mode");
        let path = dir.join("home/config.json");
        ConfigStore::update(&path, |c| c.set_key(None, "wxid", json!("wxid_a"))).unwrap();
        assert_eq!(mode(&dir.join("home")), 0o700);
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(&dir.join("home/config.json.lock")), 0o600);

        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        ConfigStore::update(&path, |c| c.set_key(None, "wxid", json!("wxid_b"))).unwrap();
        assert_eq!(mode(&path), 0o600);
    }

    #[test]
    fn numeric_keys_refuse_out_of_range_values() {
        let mut store = ConfigStore::default();
        for (key, bad) in [
            ("ai_model_api_max_tokens", json!(2_000_001)),
            ("ai_model_api_max_tokens", json!(4294967296_i64)),
            ("ai_model_api_max_tokens", json!(0)),
            ("ai_model_api_max_tokens", json!(-1)),
            ("image_xor_key", json!(256)),
            ("image_xor_key", json!("-1")),
        ] {
            let err = store.set_key(None, key, bad.clone()).unwrap_err();
            assert!(
                err.to_string().contains("use a whole number from"),
                "{key}={bad}: {err}"
            );
            assert_eq!(
                store.get_key(None, key),
                Value::Null,
                "{key}={bad} was saved"
            );
        }
        for (key, good) in [
            ("ai_model_api_max_tokens", 2_000_000_i64),
            ("image_xor_key", 0),
            ("image_xor_key", 255),
        ] {
            store.set_key(None, key, json!(good.to_string())).unwrap();
            assert_eq!(store.get_key(None, key), json!(good));
        }
    }

    #[test]
    fn serve_options_are_settings_of_the_file_and_checked() {
        let mut store = ConfigStore::default();
        store.set_key(None, "serve_port", json!("8080")).unwrap();
        store
            .set_key(None, "serve_host", json!(" 0.0.0.0 "))
            .unwrap();
        store
            .set_key(None, "serve_open_browser", json!("false"))
            .unwrap();
        assert_eq!(store.get_key(None, "serve_port"), json!(8080));
        assert_eq!(store.get_key(None, "serve_host"), json!("0.0.0.0"));
        assert_eq!(store.serve.open_browser, Some(false));
        // 不属于某个档案：其他档案也读到它们
        assert_eq!(store.get_key(Some("work"), "serve_port"), json!(8080));
        assert!(store.profile(None).unwrap().extra.is_empty());

        for (key, bad) in [
            ("serve_port", json!(65536)),
            ("serve_port", json!(-1)),
            ("serve_max_tasks", json!(0)),
            ("serve_max_tasks", json!(65536)),
            ("serve_host", json!("")),
            ("serve_host", json!("a/b")),
            ("serve_host", json!("[::1")),
            ("serve_insight", json!("maybe")),
        ] {
            assert!(
                store.set_key(None, key, bad.clone()).is_err(),
                "{key}={bad}"
            );
        }
        assert_eq!(store.get_key(None, "serve_insight"), Value::Null);
        // 与 `serve --host`、`--port` 接受的值相同（#1265）：主机名、不带方括号的 IPv6 地址、由系统选择的空闲端口
        for (key, good) in [
            ("serve_host", json!("localhost")),
            ("serve_host", json!("::1")),
            ("serve_port", json!(0)),
        ] {
            store.set_key(None, key, good.clone()).unwrap();
            assert_eq!(store.get_key(None, key), good, "{key}");
        }
        store
            .set_key(None, "serve_host", json!(" 0.0.0.0 "))
            .unwrap();
        store.set_key(None, "serve_port", json!(8080)).unwrap();

        store.unset_key(None, "serve_port").unwrap();
        assert_eq!(store.get_key(None, "serve_port"), Value::Null);
        assert_eq!(store.serve.host.as_deref(), Some("0.0.0.0"));
    }

    /// `config set` 把保存文字的键按输入原样保存，其他键按 JSON 解析（#813）。
    #[test]
    fn text_is_kept_as_it_was_typed() {
        let mut store = ConfigStore::default();
        for typed in [
            "123456789012345678901234567890",
            "1e5",
            "1.50",
            "007",
            "0x10",
            "true",
            "null",
            "[1,2]",
            "{\"a\":1}",
        ] {
            for key in [
                "http_api_token",
                "image_aes_key",
                "default.ai_model_api_key",
            ] {
                store.set_key_from_text(None, key, typed).unwrap();
                assert_eq!(store.get_key(None, key), json!(typed), "{key}={typed}");
            }
        }
        store.set_key_from_text(None, "lang", "zh").unwrap();
        store
            .set_key_from_text(None, "serve_host", "127.0.0.1")
            .unwrap();

        store
            .set_key_from_text(None, "image_xor_key", "53")
            .unwrap();
        assert_eq!(store.get_key(None, "image_xor_key"), json!(53));
        store.set_key_from_text(None, "serve_port", "8080").unwrap();
        assert_eq!(store.get_key(None, "serve_port"), json!(8080));
        store
            .set_key_from_text(None, "ai_insight_enabled", "true")
            .unwrap();
        assert_eq!(store.get_key(None, "ai_insight_enabled"), json!(true));
        store
            .set_key_from_text(None, "auto_download_whitelist", "[\"a@chatroom\"]")
            .unwrap();
        assert_eq!(
            store.get_key(None, "auto_download_whitelist"),
            json!(["a@chatroom"])
        );
    }

    /// `<档案>.<键>` 只设置已有档案的键，不新建档案，因为 `serve.port` 像是一项设置，
    /// `defualt.wxid` 像是拼写错误（#813）。
    #[test]
    fn a_profile_is_not_made_by_a_key() {
        let mut store = ConfigStore::default();
        // `serve` 不能作档案名（#1043），所以只提示那项设置
        let err = store
            .set_key_from_text(None, "serve.port", "8080")
            .unwrap_err();
        assert!(
            !err.message.contains("current_profile serve"),
            "{}",
            err.message
        );
        assert!(err.message.contains("serve_port"), "{}", err.message);
        // 可以作档案名的名称会提示新建档案，不论是拼写错误还是还没建立的档案
        let err = store
            .set_key_from_text(None, "work.wxid", "wxid_a")
            .unwrap_err();
        assert!(
            err.message.contains("current_profile work"),
            "{}",
            err.message
        );
        let err = store
            .set_key_from_text(None, "defualt.wxid", "wxid_a")
            .unwrap_err();
        assert!(!err.message.contains("defualt_wxid"), "{}", err.message);
        store.unset_key(None, "serve.port").unwrap();
        assert_eq!(
            store.profiles.keys().collect::<Vec<_>>(),
            ["default"],
            "only the profile every config file starts with"
        );

        // 当前档案在还没有任何设置时就算一个档案；用 `current_profile` 建立的档案可以设置键
        store
            .set_key_from_text(None, "default.wxid", "wxid_a")
            .unwrap();
        store
            .set_key(None, "current_profile", json!("work"))
            .unwrap();
        store
            .set_key_from_text(None, "default.wxid", "wxid_b")
            .unwrap();
        assert_eq!(store.get_key(None, "default.wxid"), json!("wxid_b"));
        assert_eq!(store.get_key(None, "work.wxid"), Value::Null);
    }

    /// 开关接受 `true`/`false`、`1`/`0`、`yes`/`no`、`on`/`off`，不分大小写；
    /// 都不是时报错，给出键名和可以用的值（#1042）。
    #[test]
    fn a_switch_takes_every_spelling_of_yes_and_no() {
        let mut store = ConfigStore::default();
        store
            .set_key(None, "current_profile", json!("work"))
            .unwrap();
        for (typed, on) in [
            ("true", true),
            ("TRUE", true),
            ("1", true),
            ("yes", true),
            ("Yes", true),
            ("on", true),
            (" ON ", true),
            ("false", false),
            ("False", false),
            ("0", false),
            ("no", false),
            ("OFF", false),
        ] {
            for key in [
                "serve_insight",
                "serve_log_requests",
                "serve_open_browser",
                "serve_image_auto_download",
                "ai_insight_enabled",
                "work.ai_insight_enabled",
                "no_progress",
            ] {
                store.set_key_from_text(None, key, typed).unwrap();
                assert_eq!(store.get_key(None, key), json!(on), "{key}={typed}");
            }
        }
        for (key, bad) in [
            ("serve_insight", "maybe"),
            ("serve_log_requests", "2"),
            ("serve_open_browser", "1.5"),
            ("ai_insight_enabled", "[1]"),
            ("no_progress", "null"),
            ("no_progress", ""),
        ] {
            let err = store.set_key_from_text(None, key, bad).unwrap_err();
            assert_eq!(err.code, "invalid_arguments", "{key}={bad}");
            assert!(
                err.message.contains(key) && err.message.contains("use true or false"),
                "{key}={bad}: {}",
                err.message
            );
        }
    }

    /// `no_progress` 和 `progress_delay_seconds` 与其他键一样由 `set_key` 检查，不论值从哪里来；
    /// 不论输入的是哪种写法，都保存为开关和数字（#1042）。
    #[test]
    fn the_progress_settings_are_checked_and_kept_as_one_type() {
        let mut store = ConfigStore::default();
        for typed in ["1", "yes", "on", "TRUE"] {
            store.set_key_from_text(None, "no_progress", typed).unwrap();
            assert_eq!(store.get_key(None, "no_progress"), json!(true), "{typed}");
        }
        store.set_key(None, "no_progress", json!("off")).unwrap();
        assert_eq!(store.get_key(None, "no_progress"), json!(false));
        store.set_key(None, "no_progress", json!(1)).unwrap();
        assert_eq!(store.get_key(None, "no_progress"), json!(true));
        let err = store
            .set_key_from_text(None, "no_progress", "maybe")
            .unwrap_err();
        assert!(err.message.contains("no_progress"), "{}", err.message);
        // 原来的值保留
        assert_eq!(store.get_key(None, "no_progress"), json!(true));

        for typed in ["5", " 5 ", "\"5\""] {
            store
                .set_key_from_text(None, "progress_delay_seconds", typed)
                .unwrap();
            assert_eq!(
                store.get_key(None, "progress_delay_seconds"),
                json!(5),
                "{typed}"
            );
        }
        store
            .set_key(None, "progress_delay_seconds", json!(0))
            .unwrap();
        assert_eq!(store.get_key(None, "progress_delay_seconds"), json!(0));
        for bad in ["-1", "abc", "1.5", "1e3", "true", "[1]", ""] {
            let err = store
                .set_key_from_text(None, "progress_delay_seconds", bad)
                .unwrap_err();
            assert!(
                err.message
                    .contains("use a whole number of seconds, 0 or more")
                    && err.message.contains("progress_delay_seconds"),
                "{bad}: {}",
                err.message
            );
        }
        assert_eq!(store.get_key(None, "progress_delay_seconds"), json!(0));
    }

    /// `set_key` 开始检查进度设置之前写的文件中，`no_progress` 可能是 `1` 或 `yes`：读成 `true`；
    /// 不符合取值的值原样保留，留给文件的所有者查看（#1042）。
    #[test]
    fn the_progress_settings_of_an_old_file_are_read_as_set_keeps_them() {
        let dir = temp_dir("weflow-config-progress");
        let path = dir.join("config.json");
        fs::write(
            &path,
            json!({
                "current_profile": "a",
                "profiles": {
                    "a": { "extra": { "no_progress": 1, "progress_delay_seconds": "9" } },
                    "b": { "extra": { "no_progress": "yes", "progress_delay_seconds": 0 } },
                    "c": { "extra": { "no_progress": "on" } },
                    "d": { "extra": { "no_progress": "maybe", "progress_delay_seconds": "soon" } },
                    "e": { "extra": { "no_progress": false } },
                    "f": {}
                }
            })
            .to_string(),
        )
        .unwrap();
        let store = ConfigStore::load(&path).unwrap();
        assert_eq!(store.get_key(None, "no_progress"), json!(true));
        assert_eq!(store.get_key(None, "progress_delay_seconds"), json!(9));
        assert_eq!(store.get_key(None, "b.no_progress"), json!(true));
        assert_eq!(store.get_key(None, "b.progress_delay_seconds"), json!(0));
        assert_eq!(store.get_key(None, "c.no_progress"), json!(true));
        assert_eq!(store.get_key(None, "d.no_progress"), json!("maybe"));
        assert_eq!(
            store.get_key(None, "d.progress_delay_seconds"),
            json!("soon")
        );
        assert_eq!(store.get_key(None, "e.no_progress"), json!(false));
        assert!(store.profiles["f"].extra.is_empty());
    }

    /// 只有能用 `<档案>.<键>` 指定、又不与键同名的名称才能新建档案（#1043）。
    #[test]
    fn a_profile_is_not_made_under_a_name_that_cannot_be_addressed() {
        let mut store = ConfigStore::default();
        for name in [
            "",
            "  ",
            "a.b",
            ".",
            "a/b",
            "a\\b",
            "a\nb",
            "a\u{7}",
            // `config set` 列出的键名、配置文件本身的顶层键，以及记录在默认位置旁的 `config_path`
            "wxid",
            "lang",
            "db_path",
            "current_profile",
            "serve_port",
            "no_progress",
            "profiles",
            "serve",
            "config_path",
        ] {
            let err = store
                .set_key(None, "current_profile", json!(name))
                .unwrap_err();
            assert_eq!(err.code, "invalid_arguments", "{name:?}");
            // 报错只有一行，名称中的控制字符经过转义
            assert!(!err.message.contains(['\n', '\u{7}']), "{}", err.message);
            assert_eq!(store.current_profile, "default", "{name:?}");
            assert_eq!(store.profiles.len(), 1, "{name:?}: {:?}", store.profiles);
        }
        let err = store
            .set_key_from_text(None, "current_profile", "a.b")
            .unwrap_err();
        assert!(err.message.contains("'a.b'"), "{}", err.message);
        assert!(err.message.contains("dot"), "{}", err.message);

        // 能用来指定档案的名称，首尾的空白被去掉；数字也可以
        for (typed, made) in [
            ("work", "work"),
            ("  home  ", "home"),
            ("家里", "家里"),
            ("my account", "my account"),
            ("1", "1"),
            ("my-profile_2", "my-profile_2"),
            // 只有与键完全相同的名称才算键名
            ("wxid2", "wxid2"),
            ("profile", "profile"),
        ] {
            store
                .set_key_from_text(None, "current_profile", typed)
                .unwrap();
            assert_eq!(store.current_profile, made, "{typed:?}");
            assert!(store.profiles.contains_key(made), "{typed:?}");
            store
                .set_key_from_text(None, &format!("{made}.wxid"), "wxid_a")
                .unwrap_or_else(|err| panic!("{made:?}: {err}"));
            assert_eq!(
                store.get_key(None, &format!("{made}.wxid")),
                json!("wxid_a")
            );
        }
        // 切换到已有的档案，不新建档案
        store
            .set_key(None, "current_profile", json!("default"))
            .unwrap();
        assert_eq!(store.current_profile, "default");
    }

    /// 手写的或旧版本写的文件中可能有 `config set` 不会建立的档案：可以切换到它、读取它，
    /// 也可以用 `remove-profile` 删除（#1043）。
    #[test]
    fn a_profile_with_a_name_set_would_refuse_can_still_be_used_and_removed() {
        let dir = temp_dir("weflow-config-odd-profile");
        let path = dir.join("config.json");
        fs::write(
            &path,
            json!({
                "current_profile": "",
                "profiles": { "": {}, "a.b": { "wxid": "odd" }, "default": {} }
            })
            .to_string(),
        )
        .unwrap();
        let mut store = ConfigStore::load(&path).unwrap();
        assert_eq!(store.current_profile, "");
        store
            .set_key(None, "current_profile", json!("a.b"))
            .unwrap();
        assert_eq!(store.get_key(None, "wxid"), json!("odd"));
        store.set_key(None, "current_profile", json!("")).unwrap();
        assert_eq!(store.current_profile, "");
        store
            .set_key(None, "current_profile", json!("default"))
            .unwrap();
        store.remove_profile("").unwrap();
        store.remove_profile("a.b").unwrap();
        assert_eq!(store.profiles.keys().collect::<Vec<_>>(), ["default"]);
    }

    /// `remove_profile` 从文件中删除档案；当前档案和不存在的档案被拒绝（#1043）。
    #[test]
    fn a_profile_is_removed_unless_it_is_the_current_one() {
        let mut store = ConfigStore::default();
        store
            .set_key(None, "current_profile", json!("work"))
            .unwrap();
        store.set_key(None, "wxid", json!("wxid_work")).unwrap();
        store
            .set_key(None, "current_profile", json!("home"))
            .unwrap();
        store.set_key(None, "wxid", json!("wxid_home")).unwrap();
        let before = store.clone();

        let err = store.remove_profile("home").unwrap_err();
        assert_eq!(err.code, "invalid_arguments");
        assert!(
            err.message.contains("current profile")
                && err.message.contains("config set current_profile"),
            "{}",
            err.message
        );
        let err = store.remove_profile("nobody").unwrap_err();
        assert_eq!(err.code, "invalid_arguments");
        assert!(
            err.message.contains("'nobody'") && err.message.contains("config profiles"),
            "{}",
            err.message
        );
        assert_eq!(
            serde_json::to_value(&store).unwrap(),
            serde_json::to_value(&before).unwrap(),
            "a refusal changes nothing"
        );

        store.remove_profile("work").unwrap();
        assert_eq!(
            store.profiles.keys().collect::<Vec<_>>(),
            ["default", "home"]
        );
        assert_eq!(store.current_profile, "home");
        assert_eq!(store.get_key(None, "wxid"), json!("wxid_home"));
        assert_eq!(store.get_key(None, "work.wxid"), Value::Null);
        // `default` 与其他档案一样：当前档案是别的档案时可以删除
        store.remove_profile("default").unwrap();
        assert_eq!(store.profiles.keys().collect::<Vec<_>>(), ["home"]);
        // 名称按原样使用：这里的 `wxid` 不是档案的键
        assert!(store.remove_profile("home.wxid").is_err());
    }

    /// 无法解析的 JSON 配置由 JSON 解析器报错，带出错处的行号和列号（#1044）。
    #[test]
    fn a_json_config_that_does_not_parse_is_reported_as_json() {
        let dir = temp_dir("weflow-config-bad-json");
        let path = dir.join("config.json");
        fs::write(
            &path,
            "{\n  \"current_profile\": \"default\",\n  \"profiles\": { \"default\": { \"wxid\": \"a\", } }\n}\n",
        )
        .unwrap();
        let err = format!("{:#}", ConfigStore::load(&path).unwrap_err());
        assert!(err.contains("failed to parse"), "{err}");
        assert!(err.contains("line 3"), "{err}");
        assert!(!err.contains("TOML"), "{err}");
    }

    /// 报错不显示出错处的文字：配置文件中有密钥，而且整个文件可能只有一行（#1044）。
    #[test]
    fn a_config_that_does_not_parse_does_not_show_its_keys() {
        let dir = temp_dir("weflow-config-secret");
        let path = dir.join("config.json");
        let secret = "5ecretKeyThatMustNotBeShown";
        let broken = [
            // 语法错误
            format!("{{ \"profiles\": {{ \"default\": {{ \"decrypt_key\": \"{secret}\", }} }} }}"),
            // 类型不对的键，解析器会在报错中写出它的值
            format!("{{ \"profiles\": {{ \"default\": {{ \"decrypt_key\": 123456789, \"wxid\": \"{secret}\" }} }} }}"),
            format!("{{ \"profiles\": {{ \"default\": {{ \"image_xor_key\": \"{secret}\" }} }} }}"),
            format!("{{ \"profiles\": {{ \"default\": {{ \"decrypt_key\": \"{secret}\"  \"wxid\": 1 }} }} }}"),
            // TOML 中的同样错误
            format!("[profiles.default]\ndecrypt_key = \"{secret}\" oops\n"),
            format!("[profiles.default]\ndecrypt_key = 123456789\nimage_xor_key = \"{secret}\"\n"),
            format!("profiles = {{ default = {{ decrypt_key = \"{secret}\", wxid = }} }}\n"),
        ];
        for text in broken {
            fs::write(&path, &text).unwrap();
            let err = format!("{:#}", ConfigStore::load(&path).unwrap_err());
            assert!(err.contains("failed to parse"), "{text}: {err}");
            assert!(!err.contains(secret), "{text}: {err}");
            assert!(!err.contains("123456789"), "{text}: {err}");
            assert!(!err.contains("decrypt_key"), "{text}: {err}");
        }
    }

    /// 解析器在需要另一种类型的位置报出找到的值；报错保留需要的类型和位置，去掉找到的值（#1044）。
    #[test]
    fn what_a_parser_found_is_left_out_of_its_message() {
        let json = serde_json::from_str::<ProfileConfig>("{\n \"decrypt_key\": 123456789\n}")
            .unwrap_err()
            .to_string();
        assert!(json.contains("123456789"), "the reason for the cut: {json}");
        let kept = without_found_value(&json);
        assert!(!kept.contains("123456789"), "{kept}");
        assert!(
            kept.starts_with("invalid type, expected a string"),
            "{kept}"
        );
        assert!(kept.ends_with("at line 2 column 25"), "{kept}");

        let toml = toml::from_str::<ProfileConfig>("decrypt_key = 123456789\n")
            .unwrap_err()
            .message()
            .to_string();
        assert!(!without_found_value(&toml).contains("123456789"));
        for other in [
            "trailing comma at line 3 column 43",
            "invalid length 2, expected a tuple of size 3",
            "",
        ] {
            assert_eq!(without_found_value(other), other);
        }
    }

    /// 不是 JSON 的配置按 TOML 解析，报错写明是 TOML，并带出错处的行号和列号（#1044）。
    #[test]
    fn a_toml_config_that_does_not_parse_is_reported_as_toml() {
        let dir = temp_dir("weflow-config-bad-toml");
        let path = dir.join("config.json");
        fs::write(
            &path,
            "current_profile = \"a\"\n\n[profiles.a\nwxid = \"x\"\n",
        )
        .unwrap();
        let err = format!("{:#}", ConfigStore::load(&path).unwrap_err());
        assert!(err.contains("TOML"), "{err}");
        assert!(err.contains("line 3"), "{err}");
    }

    /// 两种格式都能读取，空文件（默认配置）和以字节顺序标记开头的文件也能读取（#1044）。
    #[test]
    fn json_toml_and_an_empty_file_load() {
        let dir = temp_dir("weflow-config-formats");
        let path = dir.join("config.json");
        let json = "{\"current_profile\": \"work\", \"profiles\": {\"work\": {\"wxid\": \"a\"}}}";
        let toml = "current_profile = \"work\"\n[profiles.work]\nwxid = \"a\"\n";
        for (text, wxid) in [
            (json.to_string(), json!("a")),
            (format!("  \n{json}"), json!("a")),
            (format!("\u{feff}{json}"), json!("a")),
            (toml.to_string(), json!("a")),
            (format!("\u{feff}{toml}"), json!("a")),
        ] {
            fs::write(&path, &text).unwrap();
            let store = ConfigStore::load(&path).unwrap_or_else(|err| panic!("{text:?}: {err:#}"));
            assert_eq!(store.get_key(None, "wxid"), wxid, "{text:?}");
        }
        for empty in ["", "\n", "  \r\n\t"] {
            fs::write(&path, empty).unwrap();
            let store = ConfigStore::load(&path).unwrap();
            assert_eq!(store.current_profile, "default", "{empty:?}");
            assert!(store.profiles.contains_key("default"), "{empty:?}");
        }
    }

    #[test]
    fn a_key_spelt_almost_as_a_known_one_is_named() {
        for (typed, known) in [
            ("decrypt_ky", "decrypt_key"),
            ("dbpath", "db_path"),
            ("work.dbpath", "db_path"),
            ("serve_prot", "serve_port"),
            ("decrpyt_key", "decrypt_key"),
            ("wixd", "wxid"),
            ("progress_delay_second", "progress_delay_seconds"),
            ("decryptKey", "decrypt_key"),
            // `config set --help` 在单独一节列出的其他配置键（#1149）
            ("aiFootprintEnabled", "ai_footprint_enabled"),
            ("ai_insight_silense_days", "ai_insight_silence_days"),
        ] {
            assert_eq!(near_known_key(typed).as_deref(), Some(known), "{typed}");
        }
        for typed in [
            "decrypt_key",
            "work.wxid",
            "ai_insight_silence_days",
            "messagePushEnabled",
            "name",
            "custom",
        ] {
            assert_eq!(near_known_key(typed), None, "{typed}");
        }
    }

    fn temp_dir(prefix: &str) -> weflow_native::fixture::TestDir {
        weflow_native::fixture::TestDir::new(prefix)
    }

    /// 路径开头的 `~` 是运行它的用户的主目录；`~user`、写在中间的 `~` 和其他路径保持原样。
    #[test]
    fn a_leading_tilde_is_the_users_home() {
        let home = crate::sudo_caller::home_dir().expect("the user has a home folder");
        assert_eq!(expand_home("~"), home);
        assert_eq!(expand_home("~/WeChat Files/x"), home.join("WeChat Files/x"));
        for kept in ["~bob/x", "data/~/x", "", "/abs/~"] {
            assert_eq!(expand_home(kept), PathBuf::from(kept), "{kept:?}");
        }
    }

    /// 配置文件顶层手写的 `extra` 与其他不认识的顶层键一样在读取时丢掉：`config get` 不在那里找键，
    /// `config list` 和再次保存的文件中都没有它；档案中的 `extra` 照常读写。
    #[test]
    fn an_extra_written_at_the_top_of_the_file_is_dropped() {
        let dir = temp_dir("weflow-config-top-extra");
        let path = dir.join("config.json");
        fs::write(
            &path,
            r#"{"current_profile":"default","extra":{"theme":"dark","wxid":"wxid_top"},"unknown":1,
                "profiles":{"default":{"wxid":"wxid_me","extra":{"theme":"light"}}}}"#,
        )
        .unwrap();
        let store = ConfigStore::load(&path).unwrap();
        assert_eq!(store.get_key(None, "theme"), json!("light"));
        assert_eq!(store.get_key(None, "wxid"), json!("wxid_me"));
        assert_eq!(store.get_key(None, "unknown"), Value::Null);
        let listed = serde_json::to_value(&store).unwrap();
        assert_eq!(listed.get("extra"), None, "{listed}");
        assert_eq!(listed.get("unknown"), None, "{listed}");
        store.save(&path).unwrap();
        let saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved.get("extra"), None, "{saved}");
        assert_eq!(saved["profiles"]["default"]["extra"]["theme"], "light");
    }

    /// 只在子进程中运行的测试：父测试把 `WEFLOW_HOME` 指向自己的临时文件夹，并设上这个变量。
    const CHILD: &str = "WEFLOW_TEST_CONFIG_CHILD";

    /// 记住 `config set config_path` 选的配置文件：默认的主文件夹中的 `config_path` 记下它，
    /// 之后的运行在它旁边存放文件；选回默认位置或清除这项设置都删掉记录；只有空白的记录等于没有设置。
    #[test]
    fn the_chosen_config_file_is_remembered_in_the_default_home() {
        let home = temp_dir("weflow-config-pointer");
        let status = std::process::Command::new(env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "config::tests::remembers_the_chosen_config_file",
                "--test-threads=1",
            ])
            .env("WEFLOW_HOME", &*home)
            .env(CHILD, "1")
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "the child test failed: {status}");
        assert!(home.join("elsewhere").is_dir(), "the child ran");
    }

    /// 由 [`the_chosen_config_file_is_remembered_in_the_default_home`] 在设了 `WEFLOW_HOME` 的子进程中运行：
    /// 这些函数读环境变量，在这个进程里改它会影响其他测试。
    #[test]
    #[ignore = "另一个测试的子进程"]
    fn remembers_the_chosen_config_file() {
        // 直接运行时没有指向临时文件夹的 `WEFLOW_HOME`：不碰真实的主文件夹
        if env::var_os(CHILD).is_none() {
            return;
        }
        let home = PathBuf::from(env::var_os("WEFLOW_HOME").unwrap());
        let default = home.join("config.json");
        assert_eq!(default_config_path(), Some(default.clone()));
        let chosen = home.join("elsewhere/settings.json");
        set_saved_config_path(&chosen).unwrap();
        assert_eq!(default_config_path(), Some(chosen.clone()));
        let ctx = AppContext::new("1").unwrap();
        assert_eq!(ctx.config_path, chosen);
        assert_eq!(ctx.home_dir, home.join("elsewhere"));
        assert!(ctx.home_dir.is_dir());
        assert_eq!(ctx.cache_dir(), home.join("elsewhere/cache"));

        set_saved_config_path(&default).unwrap();
        assert!(!home.join("config_path").exists());
        set_saved_config_path(&chosen).unwrap();
        clear_saved_config_path().unwrap();
        assert_eq!(default_config_path(), Some(default.clone()));
        clear_saved_config_path().unwrap();
        fs::write(home.join("config_path"), " \n").unwrap();
        assert_eq!(default_config_path(), Some(default.clone()));
        assert_eq!(AppContext::new("1").unwrap().config_path, default);
    }

    /// 账号的名称是属于它的账号目录的名称，id 由名称得出；`wxid` 写成目录名还是 id，结果都一样（#1559）。
    #[test]
    fn the_account_folder_tells_an_id_from_a_folder_name() {
        for (folder, wxid, name, id) in [
            ("lily_1998_ab12", "lily_1998", "lily_1998_ab12", "lily_1998"),
            (
                "lily_1998_ab12",
                "lily_1998_ab12",
                "lily_1998_ab12",
                "lily_1998",
            ),
            ("lily_ab12", "lily", "lily_ab12", "lily"),
            ("lily_ab12", "lily_ab12", "lily_ab12", "lily"),
            ("wxid_me_ab12", " wxid_me ", "wxid_me_ab12", "wxid_me"),
            ("wxid_me_ab12", "wxid_me_ab12", "wxid_me_ab12", "wxid_me"),
            // 后缀里有字母和数字以外的字符时，目录名去不掉它，id 取配置的 wxid
            ("john_ab-c", "john", "john_ab-c", "john"),
            // 目录名就是配置的 wxid：按微信的做法，它是更短的 id 加上后缀
            ("lily_1998", "lily_1998", "lily_1998", "lily"),
            // 没有属于配置的 wxid 的目录
            ("bob_ab12", "lily_1998", "lily_1998", "lily"),
            ("bob_ab12", "wxid_me", "wxid_me", "wxid_me"),
            ("bob_ab12", "  ", "", ""),
        ] {
            let dir = temp_dir("weflow-account-name");
            let account = dir.join(folder);
            fs::create_dir_all(account.join("db_storage")).unwrap();
            // `db_path` 可以是数据目录，也可以是账号目录本身
            for db_path in [dir.path(), &account] {
                let db_path = db_path.to_str();
                assert_eq!(account_name(db_path, wxid), name, "{wxid:?} in {db_path:?}");
                assert_eq!(account_wxid(db_path, wxid), id, "{wxid:?} in {db_path:?}");
            }
        }
        for db_path in [None, Some(""), Some("no-such-folder")] {
            assert_eq!(account_name(db_path, "lily_1998"), "lily_1998");
            assert_eq!(account_wxid(db_path, "lily_1998"), "lily");
        }
    }

    /// `wxid` 写成账号目录的路径时，名称是账号目录的名称，id 是它去掉后缀的部分（#1663）；
    /// 找不到账号目录时不猜，名称是这个路径。
    #[test]
    fn a_path_is_named_by_the_account_folder_it_leads_to() {
        for (folder, id) in [
            ("wxid_me_ab12", "wxid_me"),
            ("wxid_me", "wxid_me"),
            ("lily_1998_ab12", "lily_1998"),
            ("lily_1998", "lily"),
            ("lily", "lily"),
        ] {
            let dir = temp_dir("weflow-account-path");
            let account = dir.join(folder);
            fs::create_dir_all(account.join("db_storage")).unwrap();
            fs::create_dir_all(dir.join("other_cd34/db_storage")).unwrap();
            let full = account.to_str().unwrap();
            let mut paths = vec![
                full.to_string(),
                format!("  {full}/ "),
                format!("./{folder}"),
                format!("{folder}/."),
                format!("{folder}/db_storage/.."),
                format!("other_cd34/../{folder}"),
            ];
            if cfg!(windows) {
                paths.extend([
                    format!("{full}\\"),
                    format!(r"\\?\{full}"),
                    format!(r"{folder}\..\{folder}\"),
                ]);
            }
            for path in paths {
                for db_path in [dir.path(), &account] {
                    let db_path = db_path.to_str();
                    let case = format!("{path:?} in {db_path:?}");
                    assert_eq!(account_name(db_path, &path), folder, "{case}");
                    assert_eq!(account_wxid(db_path, &path), id, "{case}");
                }
                for db_path in [None, Some("")] {
                    assert_eq!(account_name(db_path, &path), path.trim());
                }
            }
            let missing = format!("{}/lily_2000", dir.to_str().unwrap());
            let stripped = missing.strip_suffix("_2000").unwrap();
            if folder != "lily" {
                assert_eq!(account_name(dir.to_str(), &missing), missing);
                assert_eq!(account_wxid(dir.to_str(), &missing), stripped);
            }
            // `db_path` 就是账号目录，`wxid` 写成别处的路径：读的是 `db_path`
            assert_eq!(account_name(Some(full), &missing), folder);
        }
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(64))]

        /// 任意单个名字作 `wxid`（不是路径），账号的名称和 id 只由名字之间的比较得出：
        /// 找到的目录属于它时是目录名，否则是它自己；名称比它长时 id 是它，否则是它去掉后缀的部分。
        #[test]
        fn any_wxid_that_is_a_name_is_compared_with_the_folder_found(
            named in "wxid_[a-c0-9]{2}(_[0-9a-f]{4})?|[a-b]{1,2}(_[a-b0-1]{4}){0,2}",
            other in r"[^/\\:]{0,12}",
            folders in proptest::collection::vec(
                "wxid_[a-c0-9]{2}_[0-9a-f]{4}|[a-b]{1,2}(_[a-b0-1]{4}){0,2}", 0..4
            ),
            space in "[ \n]{0,2}",
        ) {
            let dir = temp_dir("weflow-any-name");
            for folder in &folders {
                fs::create_dir_all(dir.join(folder).join("db_storage")).unwrap();
            }
            let accounts = folders.iter().map(|folder| dir.join(folder));
            let mut db_paths: Vec<Option<String>> = accounts
                .chain([dir.to_path_buf(), PathBuf::new()])
                .map(|path| Some(path.to_string_lossy().into_owned()))
                .collect();
            db_paths.push(None);
            for wxid in [named, other] {
                let configured = wxid.trim();
                if is_path(configured) {
                    continue;
                }
                let wxid = format!("{space}{configured}{space}");
                for db_path in &db_paths {
                    let db_path = db_path.as_deref();
                    let found = db_path
                        .filter(|path| !path.is_empty())
                        .map(|path| resolve_account_dir(path, &wxid));
                    let name = found
                        .and_then(|dir| Some(dir.file_name()?.to_string_lossy().into_owned()))
                        .filter(|name| names_account(name, configured))
                        .unwrap_or_else(|| configured.to_string());
                    let id = if name.len() > configured.len() {
                        configured.to_string()
                    } else {
                        clean_account_dir_name(configured)
                    };
                    let case = format!("{wxid:?} in {db_path:?} of {folders:?}");
                    proptest::prop_assert_eq!(&account_name(db_path, &wxid), &name, "{}", case);
                    proptest::prop_assert_eq!(&account_wxid(db_path, &wxid), &id, "{}", case);
                    let owner = crate::owner::Owner::configured(db_path, &wxid);
                    proptest::prop_assert_eq!(owner.wxid(), id, "{}", case);
                    proptest::prop_assert_eq!(owner.name(), name, "{}", case);
                }
            }
        }
    }
}
