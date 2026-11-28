//! WebUI 的各个版本（#148），由 `weflow` 自己下载、校验和保存。
//!
//! 每个版本是构建好的网页，作为 OCI artifact 发布在 GHCR（`ghcr.io/334456777/weflow-web:<version>`）；
//! 下载不需要 Docker、ORAS 或 Node.js。
//!
//! - 每个版本与 WeFlow 的其他缓存放在一起，在 `<home>/cache/web/<version>/`（网页和它的 `weflow-web.json`）；
//!   `weflow web use` 选定的版本记在 `<home>/cache/web/current`。
//! - 下载的包按 SHA-256 摘要和大小校验，在限制下解到单独的文件夹（路径不能离开它，不能有链接，大小和文件数有上限），
//!   再检查 `index.html`、元数据、要求的版本和是否适用，之后才用一次重命名放到正式位置。
//!   下载失败或中断时，已有的版本保持不变。
//! - 按 OCI Distribution API 的描述访问仓库：先从 `401` 给出的 realm 匿名取得 token，再取 manifest 和 blob。

use std::cmp::Ordering;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::error::{AppError, AppResult};

mod clear;

/// 发布各个版本的仓库。
pub const REGISTRY: &str = "https://ghcr.io";
const REPOSITORY: &str = "334456777/weflow-web";
/// WebUI 版本的 artifact 类型。
pub const ARTIFACT_TYPE: &str = "application/vnd.weflow.web.v1";
/// 版本唯一的一层的媒体类型：打成 zip 的网页。
pub const LAYER_TYPE: &str = "application/vnd.weflow.web.layer.v1+zip";
/// manifest 中写网页需要的 API 版本的注解，下载前读取。
pub const ANNOTATION_API: &str = "io.weflow.web.api-version";
/// manifest 中写网页能运行的最低 `weflow` 版本的注解。
pub const ANNOTATION_MIN_BACKEND: &str = "io.weflow.web.min-backend-version";

/// 包的大小上限。
const MAX_PACKAGE: u64 = 64 << 20;
/// 解包后的总大小上限。
const MAX_UNPACKED: u64 = 256 << 20;
/// 包中的文件数上限。
const MAX_FILES: usize = 10_000;

/// 构建出的网页对自己的说明（`weflow-web.json`，由 WebUI 的构建写入）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebMeta {
    /// 包名，为 `weflow-web`。
    pub name: String,
    /// 网页的版本。
    pub version: String,
    /// 构建时针对的 API 版本（`weflow.apiVersion`）。
    pub api_version: String,
    /// 能运行它的最低 `weflow` 版本（`weflow.minBackendVersion`）。
    pub min_backend_version: String,
}

/// 网页要适用的后端：命令 API 的版本和这个 `weflow` 的版本。
#[derive(Debug, Clone, Copy)]
pub struct Backend<'a> {
    /// 命令 API 的版本。
    pub api_version: &'a str,
    /// 这个 `weflow` 的版本。
    pub version: &'a str,
}

impl Backend<'_> {
    /// 需要 API `api_version`、最低要求 `weflow` `min_backend_version` 的网页不能在这里运行的原因；
    /// 能运行时为 `None`。
    pub fn refusal(&self, api_version: &str, min_backend_version: &str) -> Option<String> {
        if api_version != self.api_version {
            return Some(format!(
                "it needs API {api_version}, this weflow serves API {}",
                self.api_version
            ));
        }
        (compare_versions(self.version, min_backend_version) == Ordering::Less).then(|| {
            format!(
                "it needs weflow {min_backend_version} or newer, this is {}",
                self.version
            )
        })
    }
}

/// 按 SemVer 比较版本（`5.0.0-rc.2` < `5.0.0-rc.10` < `5.0.0`），开头有没有 `v` 都可以。
/// 开发构建的 `git describe` 版本（`5.0.0-rc.5-3-gabc1234`）排在它所在的 tag 之后、下一个版本之前。
fn compare_versions(a: &str, b: &str) -> Ordering {
    fn parts(v: &str) -> (Vec<u64>, Vec<String>, u64) {
        let v = v.trim().trim_start_matches('v');
        let v = v.split('+').next().unwrap_or("");
        // `<tag>-<n>-g<hash>`：tag 之后的第 n 个提交
        let (v, after) = match v.rsplitn(3, '-').collect::<Vec<_>>()[..] {
            [hash, n, tag] if hash.starts_with('g') && n.chars().all(|c| c.is_ascii_digit()) => {
                (tag, n.parse().unwrap_or(0))
            }
            _ => (v, 0),
        };
        let (core, pre) = v.split_once('-').unwrap_or((v, ""));
        let core = core.split('.').map(|n| n.parse().unwrap_or(0)).collect();
        let pre = if pre.is_empty() {
            Vec::new()
        } else {
            pre.split('.').map(str::to_string).collect()
        };
        (core, pre, after)
    }
    let (ac, ap, aa) = parts(a);
    let (bc, bp, ba) = parts(b);
    let core = (0..ac.len().max(bc.len()))
        .map(|i| ac.get(i).unwrap_or(&0).cmp(bc.get(i).unwrap_or(&0)))
        .find(|o| o.is_ne())
        .unwrap_or(Ordering::Equal);
    let pre = match (ap.is_empty(), bp.is_empty()) {
        (true, true) => Ordering::Equal,
        // 预发布版排在对应的正式版之前
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => ap
            .iter()
            .zip(&bp)
            .map(|(x, y)| match (x.parse::<u64>(), y.parse::<u64>()) {
                (Ok(x), Ok(y)) => x.cmp(&y),
                (Ok(_), Err(_)) => Ordering::Less,
                (Err(_), Ok(_)) => Ordering::Greater,
                (Err(_), Err(_)) => x.cmp(y),
            })
            .find(|o| o.is_ne())
            .unwrap_or_else(|| ap.len().cmp(&bp.len())),
    };
    core.then(pre).then(aa.cmp(&ba))
}

/// 能作文件夹名的版本：以数字开头，只含字母、数字、点、短横线和加号，最长 64 个字符。
fn valid_version(version: &str) -> bool {
    !version.is_empty()
        && version.len() <= 64
        && version.chars().next().is_some_and(|c| c.is_ascii_digit())
        && version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'))
}

/// 去掉首尾空白和开头的 `v` 后的版本；不是有效的版本时返回用法错误。
fn checked_version(version: &str) -> AppResult<&str> {
    let version = version.trim().trim_start_matches('v');
    if valid_version(version) {
        Ok(version)
    } else {
        Err(AppError::usage(format!(
            "`{version}` is not a WebUI version; a version looks like 0.1.0"
        )))
    }
}

/// 本机保存的各个版本：`<home>/cache/web/`。
#[derive(Debug, Clone)]
pub struct WebStore {
    root: PathBuf,
}

impl WebStore {
    /// 以 `root` 为文件夹的存放处。
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    /// 存放各版本的文件夹。
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// 保存某个版本的文件夹，不论它是否存在。
    pub fn dir(&self, version: &str) -> PathBuf {
        self.root.join(version)
    }

    /// 本机保存的某个版本的元数据；只在它完整时（有网页和元数据，且元数据的版本相符）才有。
    pub fn meta(&self, version: &str) -> Option<WebMeta> {
        if !valid_version(version) {
            return None;
        }
        let dir = self.dir(version);
        let meta = read_meta(&dir).ok()?;
        (meta.version == version && dir.join("index.html").is_file()).then_some(meta)
    }

    /// 本机保存的所有版本，最新的在前。
    pub fn installed(&self) -> Vec<WebMeta> {
        let mut found: Vec<WebMeta> = std::fs::read_dir(&self.root)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| self.meta(e.file_name().to_str()?))
            .collect();
        found.sort_by(|a, b| compare_versions(&b.version, &a.version));
        found
    }

    /// `weflow web use` 选定的版本。
    pub fn chosen(&self) -> Option<String> {
        let text = std::fs::read_to_string(self.root.join("current")).ok()?;
        let version = text.trim();
        valid_version(version).then(|| version.to_string())
    }

    /// 选定本机保存的一个版本（先写在旁边再改名，读取的一方不会看到写了一半的文件）。
    ///
    /// # Errors
    /// 无法创建文件夹或写入 `current` 时。
    pub fn choose(&self, version: &str) -> AppResult<()> {
        let fail = |e: std::io::Error| {
            AppError::runtime(format!("cannot write {}: {e}", self.root.display()))
        };
        std::fs::create_dir_all(&self.root).map_err(fail)?;
        let tmp = self.root.join(format!(".current-{}", std::process::id()));
        std::fs::write(&tmp, format!("{version}\n")).map_err(fail)?;
        std::fs::rename(&tmp, self.root.join("current")).map_err(fail)
    }

    /// 删除本机保存的一个版本，它是选定的版本时一并取消选定；返回是否删除了，本机没有这个版本时为 `false`。
    ///
    /// # Errors
    /// 版本号无效，版本正被运行中的 `weflow serve` 显示（见 [`WebStore::hold`]，错误码为 `in_use`，版本保持不变），
    /// 或者无法加锁、删除时。
    pub fn remove(&self, version: &str) -> AppResult<bool> {
        let version = checked_version(version)?;
        let dir = self.dir(version);
        if !dir.exists() {
            return Ok(false);
        }
        let lock = self.lock_file(version)?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(AppError::new(
                    "in_use",
                    format!("WebUI {version} is shown by a running `weflow serve`; stop it first"),
                    1,
                ))
            }
            Err(std::fs::TryLockError::Error(e)) => {
                return Err(AppError::runtime(format!(
                    "cannot lock WebUI {version}: {e}"
                )))
            }
        }
        std::fs::remove_dir_all(&dir)
            .map_err(|e| AppError::runtime(format!("cannot remove {}: {e}", dir.display())))?;
        if self.chosen().as_deref() == Some(version) {
            let _ = std::fs::remove_file(self.root.join("current"));
        }
        let _ = std::fs::remove_file(self.lock_path(version));
        // 这个版本不会正在安装：只有本机没有的版本才会开始安装
        let _ = std::fs::remove_file(self.install_lock_path(version));
        Ok(true)
    }

    /// 让这个存放处中同一版本一次只有一个安装，跨进程有效（#332）：等待并取得 `.install-<version>` 的独占锁，
    /// 返回的守卫丢弃时释放。这个文件不删除：其他进程正在等它时删掉，
    /// 它在 Windows 上会处于「删除挂起」（delete pending）状态，第三个进程就打不开它了。
    ///
    /// # Errors
    /// 无法打开锁文件或加锁时。
    pub async fn installing(&self, version: &str) -> AppResult<std::fs::File> {
        let path = self.install_lock_path(version);
        let file = self.open_lock(&path)?;
        tokio::task::spawn_blocking(move || file.lock().map(|()| file))
            .await
            .map_err(|e| {
                AppError::runtime(format!(
                    "cannot wait for the install of WebUI {version}: {e}"
                ))
            })?
            .map_err(|e| AppError::runtime(format!("cannot lock {}: {e}", path.display())))
    }

    fn install_lock_path(&self, version: &str) -> PathBuf {
        self.root.join(format!(".install-{version}"))
    }

    /// 在返回的文件打开期间防止版本被删除：在旁边的 `.lock-<version>` 上加共享锁，[`WebStore::remove`] 要独占这个锁。
    /// 锁跨进程有效，持有它的进程无论以什么方式结束，锁都随之释放。
    ///
    /// # Errors
    /// 版本号无效，或者无法打开锁文件、加锁时。
    pub fn hold(&self, version: &str) -> AppResult<std::fs::File> {
        let version = checked_version(version)?;
        let lock = self.lock_file(version)?;
        lock.lock_shared()
            .map_err(|e| AppError::runtime(format!("cannot lock WebUI {version}: {e}")))?;
        Ok(lock)
    }

    fn lock_path(&self, version: &str) -> PathBuf {
        self.root.join(format!(".lock-{version}"))
    }

    fn lock_file(&self, version: &str) -> AppResult<std::fs::File> {
        self.open_lock(&self.lock_path(version))
    }

    /// 打开锁文件 `path`，需要时创建它和所在的文件夹，不清空内容。
    fn open_lock(&self, path: &Path) -> AppResult<std::fs::File> {
        std::fs::create_dir_all(&self.root)
            .and_then(|()| {
                std::fs::OpenOptions::new()
                    .create(true)
                    .truncate(false)
                    .write(true)
                    .open(path)
            })
            .map_err(|e| AppError::runtime(format!("cannot open {}: {e}", path.display())))
    }

    /// 删除已经不在的进程留下的 `version` 的下载（#904）：中断的安装（Ctrl-C，或在 `weflow serve` 中取消的作业）
    /// 会留下它的 [`WebStore::scratch`] 文件夹。调用方持有 `version` 的安装锁（[`WebStore::installing`]），
    /// 所以没有其他安装正在写入；检查进程是否存在，也避开了不取这个锁的 weflow 正在进行的下载。
    /// 删不掉的文件夹留给下一次安装。
    fn clear_stale_downloads(&self, version: &str) {
        let Ok(entries) = std::fs::read_dir(&self.root) else {
            return;
        };
        let prefix = format!(".download-{version}-");
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(pid) = name
                .to_str()
                .and_then(|name| name.strip_prefix(&prefix))
                .and_then(download_pid)
            else {
                continue;
            };
            let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
            if is_dir && !crate::process::may_be_running(pid) {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }

    /// 一次下载用的新文件夹，与各版本放在一起（最后一步因此是同一磁盘上的重命名），
    /// 名为 `.download-<version>-<pid>-<nonce>`。
    fn scratch(&self, version: &str) -> AppResult<PathBuf> {
        let nonce: u64 = rand::random();
        let dir = self.root.join(format!(
            ".download-{version}-{}-{nonce:x}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir)
            .map_err(|e| AppError::runtime(format!("cannot create {}: {e}", dir.display())))?;
        Ok(dir)
    }
}

/// 下载文件夹名中版本之后的部分 `<pid>-<nonce>`（十进制和十六进制）中的进程号。
/// 不会把一个版本的下载当成另一个版本的：`<version>-<more>` 的下载在 `<version>-` 之后不止两段。
fn download_pid(rest: &str) -> Option<u32> {
    let (pid, nonce) = rest.split_once('-')?;
    let digits = !pid.is_empty() && pid.bytes().all(|b| b.is_ascii_digit());
    let hex = !nonce.is_empty() && nonce.bytes().all(|b| b.is_ascii_hexdigit());
    if digits && hex {
        pid.parse().ok()
    } else {
        None
    }
}

/// 读取 `dir` 中的 `weflow-web.json`。
fn read_meta(dir: &Path) -> AppResult<WebMeta> {
    let path = dir.join("weflow-web.json");
    let text = std::fs::read_to_string(&path)
        .map_err(|e| AppError::runtime(format!("cannot read {}: {e}", path.display())))?;
    serde_json::from_str(&text)
        .map_err(|e| AppError::runtime(format!("{} is not WebUI metadata: {e}", path.display())))
}

/// 仓库中的一个版本。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Published {
    /// 版本，即 manifest 的 tag。
    pub version: String,
    /// 网页那一层的摘要。
    pub digest: String,
    /// 网页那一层的大小（字节）。
    pub size: u64,
    /// 需要的 API 版本；manifest 中没有写时为 `None`。
    pub api_version: Option<String>,
    /// 能运行它的最低 `weflow` 版本；manifest 中没有写时为 `None`。
    pub min_backend_version: Option<String>,
}

/// OCI manifest 中读取的部分。
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    #[serde(default)]
    artifact_type: Option<String>,
    #[serde(default)]
    config: Option<Descriptor>,
    #[serde(default)]
    layers: Vec<Descriptor>,
    #[serde(default)]
    annotations: std::collections::HashMap<String, String>,
}

/// manifest 中的一个描述符（config 或某一层）。
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Descriptor {
    media_type: String,
    digest: String,
    size: u64,
}

/// 提供各个版本的仓库：GHCR，或者 `WEFLOW_WEB_REGISTRY` 指定的其他仓库（用于测试和镜像）。
pub struct Registry {
    base: String,
    repository: String,
    client: reqwest::Client,
    token: tokio::sync::Mutex<Option<String>>,
}

/// 只显示仓库的地址，不显示 token。
impl std::fmt::Debug for Registry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Registry")
            .field("base", &self.base)
            .field("repository", &self.repository)
            .finish_non_exhaustive()
    }
}

impl Registry {
    /// `base` 处仓库中的存储库 `repository`。
    ///
    /// # Errors
    /// 无法创建 HTTP 客户端时。
    pub fn new(base: &str, repository: &str) -> AppResult<Self> {
        let client = crate::http_client::builder()
            .connect_timeout(Duration::from_secs(20))
            .read_timeout(Duration::from_secs(60))
            .user_agent(concat!("weflow/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| AppError::runtime(format!("{e:#}")))?;
        Ok(Self {
            base: base.trim_end_matches('/').to_string(),
            repository: repository.to_string(),
            client,
            token: Default::default(),
        })
    }

    /// GHCR；`WEFLOW_WEB_REGISTRY` 指定了其他仓库时为那个仓库。
    ///
    /// # Errors
    /// 无法创建 HTTP 客户端时。
    pub fn default_registry() -> AppResult<Self> {
        let named = std::env::var("WEFLOW_WEB_REGISTRY").ok();
        Self::new(registry_base(named.as_deref()), REPOSITORY)
    }

    /// 访问仓库取 `what` 失败时的网络错误（`network_error`）。
    fn failed(&self, what: &str, e: impl std::fmt::Display) -> AppError {
        AppError::new(
            "network_error",
            format!(
                "cannot reach the WebUI registry {} for {what}: {e}",
                self.base
            ),
            1,
        )
    }

    /// 向仓库发 GET 请求，带上 `401` 要求的 token（匿名取得，只取一次）。
    async fn get(&self, path: &str, accept: &str) -> AppResult<reqwest::Response> {
        let url = format!("{}/v2/{}/{path}", self.base, self.repository);
        for attempt in 0..2 {
            let mut req = self
                .client
                .get(&url)
                .header(reqwest::header::ACCEPT, accept);
            if let Some(token) = self.token.lock().await.as_deref() {
                req = req.bearer_auth(token);
            }
            let resp = req.send().await.map_err(|e| self.failed(path, e))?;
            if resp.status() == reqwest::StatusCode::UNAUTHORIZED && attempt == 0 {
                let challenge = resp
                    .headers()
                    .get(reqwest::header::WWW_AUTHENTICATE)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_string();
                let token = self.fetch_token(&challenge).await?;
                *self.token.lock().await = Some(token);
                continue;
            }
            if resp.status() == reqwest::StatusCode::NOT_FOUND {
                return Err(AppError::new(
                    "not_found",
                    format!("not in the WebUI registry: {path}"),
                    1,
                ));
            }
            if !resp.status().is_success() {
                return Err(self.failed(path, resp.status()));
            }
            return Ok(resp);
        }
        Err(self.failed(path, "unauthorized"))
    }

    /// 按 `Bearer realm="…",service="…",scope="…"` 质询取得 token。
    async fn fetch_token(&self, challenge: &str) -> AppResult<String> {
        let params: std::collections::HashMap<String, String> = challenge
            .trim_start_matches("Bearer ")
            .split(',')
            .filter_map(|kv| kv.split_once('='))
            .map(|(k, v)| {
                (
                    k.trim().to_ascii_lowercase(),
                    v.trim().trim_matches('"').to_string(),
                )
            })
            .collect();
        let realm = params
            .get("realm")
            .ok_or_else(|| self.failed("token", format!("unexpected challenge `{challenge}`")))?;
        let mut query = Vec::new();
        for key in ["service", "scope"] {
            if let Some(v) = params.get(key) {
                query.push((key, v.as_str()));
            }
        }
        let resp = self
            .client
            .get(realm)
            .query(&query)
            .send()
            .await
            .map_err(|e| self.failed("token", e))?;
        if !resp.status().is_success() {
            return Err(self.failed("token", resp.status()));
        }
        let body: Value = resp.json().await.map_err(|e| self.failed("token", e))?;
        body["token"]
            .as_str()
            .or(body["access_token"].as_str())
            .map(str::to_string)
            .ok_or_else(|| self.failed("token", "no token in the answer"))
    }

    /// 仓库中是版本号的 tag，最新的在前。
    ///
    /// # Errors
    /// 访问仓库失败，或者回答不是 JSON 时。
    pub async fn versions(&self) -> AppResult<Vec<String>> {
        let resp = self.get("tags/list?n=1000", "application/json").await?;
        let body: Value = resp.json().await.map_err(|e| self.failed("tags", e))?;
        let mut tags: Vec<String> = body["tags"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|t| valid_version(t))
            .map(str::to_string)
            .collect();
        tags.sort_by(|a, b| compare_versions(b, a));
        Ok(tags)
    }

    /// 版本的 manifest：它的包，以及它写明需要的 API 和 `weflow` 版本。
    ///
    /// # Errors
    /// 访问仓库失败、仓库中没有这个版本（`not_found`），或者它不是 WebUI、没有网页那一层时。
    pub async fn published(&self, version: &str) -> AppResult<Published> {
        let resp = self
            .get(
                &format!("manifests/{version}"),
                "application/vnd.oci.image.manifest.v1+json",
            )
            .await?;
        let manifest: Manifest = resp.json().await.map_err(|e| self.failed("manifest", e))?;
        let kind = manifest
            .artifact_type
            .as_deref()
            .or(manifest.config.as_ref().map(|c| c.media_type.as_str()));
        if kind != Some(ARTIFACT_TYPE) {
            return Err(AppError::runtime(format!(
                "{version} in the registry is not a WebUI: its artifact type is {}",
                kind.unwrap_or("none")
            )));
        }
        let layer = manifest
            .layers
            .iter()
            .find(|l| l.media_type == LAYER_TYPE)
            .ok_or_else(|| AppError::runtime(format!("{version} in the registry has no page")))?;
        Ok(Published {
            version: version.to_string(),
            digest: layer.digest.clone(),
            size: layer.size,
            api_version: manifest.annotations.get(ANNOTATION_API).cloned(),
            min_backend_version: manifest.annotations.get(ANNOTATION_MIN_BACKEND).cloned(),
        })
    }

    /// 把包下载到 `file`，边下载边核对大小和摘要。
    async fn download(
        &self,
        published: &Published,
        file: &Path,
        progress: &(dyn Fn(u64, u64) + Send + Sync),
    ) -> AppResult<()> {
        if published.size > MAX_PACKAGE {
            return Err(AppError::runtime(format!(
                "the WebUI package of {} is {} bytes, more than the {MAX_PACKAGE} allowed",
                published.version, published.size
            )));
        }
        let expected = published
            .digest
            .strip_prefix("sha256:")
            .ok_or_else(|| AppError::runtime(format!("unknown digest {}", published.digest)))?
            .to_ascii_lowercase();
        let mut resp = self
            .get(&format!("blobs/{}", published.digest), "*/*")
            .await?;
        let mut out = std::fs::File::create(file)
            .map_err(|e| AppError::runtime(format!("cannot write {}: {e}", file.display())))?;
        let mut hash = Sha256::new();
        let mut got = 0u64;
        while let Some(chunk) = resp.chunk().await.map_err(|e| self.failed("download", e))? {
            got += chunk.len() as u64;
            if got > published.size {
                return Err(AppError::runtime(
                    "the WebUI package is bigger than its manifest says",
                ));
            }
            hash.update(&chunk);
            out.write_all(&chunk)
                .map_err(|e| AppError::runtime(format!("cannot write {}: {e}", file.display())))?;
            progress(got, published.size);
        }
        let digest: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if got != published.size || digest != expected {
            return Err(AppError::runtime(format!(
                "the WebUI package of {} is damaged: expected {} bytes with SHA-256 {expected}, got {got} bytes with {digest}",
                published.version, published.size
            )));
        }
        Ok(())
    }
}

/// 在限制下把包解到 `dir`：路径只能在其中，不能有链接，最多 [`MAX_FILES`] 个文件、共 [`MAX_UNPACKED`] 字节。
fn unpack(package: &Path, dir: &Path) -> AppResult<()> {
    let bad = |what: String| AppError::runtime(format!("the WebUI package is refused: {what}"));
    let file = std::fs::File::open(package)
        .map_err(|e| AppError::runtime(format!("cannot read {}: {e}", package.display())))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| bad(e.to_string()))?;
    if zip.len() > MAX_FILES {
        return Err(bad(format!("{} files, more than {MAX_FILES}", zip.len())));
    }
    let mut total = 0u64;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| bad(e.to_string()))?;
        let name = entry.name().to_string();
        let Some(relative) = entry.enclosed_name() else {
            return Err(bad(format!("`{name}` leads out of the folder")));
        };
        if entry.unix_mode().is_some_and(|m| m & 0o170000 == 0o120000) {
            return Err(bad(format!("`{name}` is a link")));
        }
        let target = dir.join(relative);
        if entry.is_dir() {
            std::fs::create_dir_all(&target).map_err(|e| bad(e.to_string()))?;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| bad(e.to_string()))?;
        }
        let mut out = std::fs::File::create(&target).map_err(|e| bad(e.to_string()))?;
        // 最多读剩下的额度再多一个字节，用来判断是否超出
        let left = MAX_UNPACKED - total;
        let copied = std::io::copy(&mut (&mut entry).take(left + 1), &mut out)
            .map_err(|e| bad(e.to_string()))?;
        total += copied;
        if total > MAX_UNPACKED {
            return Err(bad(format!("it unpacks to more than {MAX_UNPACKED} bytes")));
        }
    }
    Ok(())
}

/// 本机保存的、适用于这个后端的版本；本机没有时为 `None`。
///
/// # Errors
/// 版本号无效，或者本机的这个版本不适用（如由更新的 weflow 下载的，错误码为 `incompatible`）时。
pub fn kept(store: &WebStore, version: &str, backend: Backend<'_>) -> AppResult<Option<WebMeta>> {
    let version = checked_version(version)?;
    match store.meta(version) {
        Some(meta) => match backend.refusal(&meta.api_version, &meta.min_backend_version) {
            Some(why) => Err(incompatible(version, &why)),
            None => Ok(Some(meta)),
        },
        None => Ok(None),
    }
}

/// 为这个后端下载、校验并保存一个版本；本机已有的版本重新检查是否适用，因为它可能是另一个 weflow 下载的。
///
/// # Errors
/// 版本号无效或版本不适用、访问仓库失败、包损坏或超出限制，或者无法写入时。
pub async fn install(
    store: &WebStore,
    registry: &Registry,
    version: &str,
    backend: Backend<'_>,
    progress: &(dyn Fn(u64, u64) + Send + Sync),
) -> AppResult<WebMeta> {
    let version = checked_version(version)?;
    if let Some(meta) = kept(store, version, backend)? {
        return Ok(meta);
    }
    // 另一个 weflow 正在安装同一版本时，等它装完，直接用它保存的（#332）
    let _installing = store.installing(version).await?;
    store.clear_stale_downloads(version);
    if let Some(meta) = kept(store, version, backend)? {
        return Ok(meta);
    }
    let published = registry.published(version).await?;
    if let (Some(api), Some(min)) = (&published.api_version, &published.min_backend_version) {
        if let Some(why) = backend.refusal(api, min) {
            return Err(incompatible(version, &why));
        }
    }
    let scratch = store.scratch(version)?;
    let result = async {
        let package = scratch.join("package.zip");
        registry.download(&published, &package, progress).await?;
        let site = scratch.join("site");
        unpack(&package, &site)?;
        let meta = read_meta(&site)?;
        if meta.name != "weflow-web" || meta.version != version {
            return Err(AppError::runtime(format!(
                "the package of {version} holds {} {}",
                meta.name, meta.version
            )));
        }
        if !site.join("index.html").is_file() {
            return Err(AppError::runtime(format!(
                "the package of {version} has no index.html"
            )));
        }
        if let Some(why) = backend.refusal(&meta.api_version, &meta.min_backend_version) {
            return Err(incompatible(version, &why));
        }
        // 最后一步只有一次重命名；另一次运行先完成时保留它的那份，内容相同
        match std::fs::rename(&site, store.dir(version)) {
            Ok(()) => Ok(meta),
            Err(_) if store.meta(version).is_some() => Ok(meta),
            Err(e) => Err(AppError::runtime(format!(
                "cannot move the WebUI into {}: {e}",
                store.dir(version).display()
            ))),
        }
    }
    .await;
    let _ = std::fs::remove_dir_all(&scratch);
    result
}

/// `WEFLOW_WEB_REGISTRY` 指定的仓库（设置了时为它的值），否则为 GHCR。只有空白算没有设置：
/// PowerShell 的 `$env:X = ''` 和 compose 文件中没有值的 `X: ${X}` 都会留下一个空的变量（#954）。
fn registry_base(named: Option<&str>) -> &str {
    named
        .map(str::trim)
        .filter(|base| !base.is_empty())
        .unwrap_or(REGISTRY)
}

/// `version` 不适用于这个 weflow 的错误（`incompatible`），写明原因 `why`。
fn incompatible(version: &str, why: &str) -> AppError {
    AppError::new(
        "incompatible",
        format!("WebUI {version} cannot run with this weflow: {why}"),
        1,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_blank_registry_variable_is_no_registry() {
        for blank in [None, Some(""), Some("  "), Some("\t\n")] {
            assert_eq!(registry_base(blank), REGISTRY, "{blank:?}");
        }
        assert_eq!(
            registry_base(Some(" http://127.0.0.1:5000 ")),
            "http://127.0.0.1:5000"
        );
    }

    #[test]
    fn versions_compare_as_semver_and_git_describe() {
        let sorted = [
            "4.2.1",
            "5.0.0-rc.3",
            "5.0.0-rc.5",
            "5.0.0-rc.5-3-gabc1234",
            "5.0.0-rc.10",
            "5.0.0",
            "v5.0.1",
            "5.1.0",
        ];
        for pair in sorted.windows(2) {
            assert_eq!(
                compare_versions(pair[0], pair[1]),
                Ordering::Less,
                "{pair:?}"
            );
            assert_eq!(
                compare_versions(pair[1], pair[0]),
                Ordering::Greater,
                "{pair:?}"
            );
        }
        assert_eq!(compare_versions("0.1.0", "v0.1.0"), Ordering::Equal);
        assert!(valid_version("0.1.0-rc.1"));
        for bad in ["", "latest", "../x", "1/2", "0.1.0 ", "a1"] {
            assert!(!valid_version(bad), "{bad}");
        }
    }

    #[test]
    fn a_download_names_its_process() {
        assert_eq!(download_pid("1234-9f0a"), Some(1234));
        // 5.0.0-rc.1 或 5.0.0-rc.5-3-gabc1234 的下载名中 `5.0.0-` 之后的部分
        for other in [
            "rc.1-1234-9f0a",
            "rc.5-3-gabc1234-1234-9f0a",
            "3-gabc-1234-9f0a",
        ] {
            assert_eq!(download_pid(other), None, "{other}");
        }
        for bad in [
            "1234",
            "1234-",
            "-9f0a",
            "+1234-9f0a",
            "1234-xyz",
            "99999999999-9f0a",
        ] {
            assert_eq!(download_pid(bad), None, "{bad}");
        }
    }

    #[test]
    fn compatibility_is_the_api_and_the_lowest_weflow() {
        let backend = Backend {
            api_version: "1",
            version: "5.0.0-rc.5-2-gabc",
        };
        assert!(backend.refusal("1", "5.0.0-rc.5").is_none());
        assert!(backend
            .refusal("2", "5.0.0-rc.5")
            .unwrap()
            .contains("API 2"));
        assert!(backend
            .refusal("1", "5.0.0")
            .unwrap()
            .contains("5.0.0 or newer"));
    }
}
