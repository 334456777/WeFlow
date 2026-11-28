//! 网页版本（#148）：从本机一个回答方式与 GHCR 相同的 OCI 仓库下载，仓库在 `401` 之后发匿名 token，
//! 提供 tag、manifest 和 blob。
#![expect(clippy::unwrap_used, reason = "测试辅助函数用 panic 让测试失败")]

use std::collections::HashMap;
use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use serde_json::json;
use sha2::{Digest, Sha256};
use weflow_core::webui::{self, Backend, Registry, WebStore, ARTIFACT_TYPE, LAYER_TYPE};
use weflow_native::fixture::TestDir;

const REPO: &str = "334456777/weflow-web";
const BACKEND: Backend<'_> = Backend {
    api_version: "1",
    version: "5.0.0-rc.5",
};

/// 发布的一个版本：它的 zip 包、manifest 给出的大小和摘要，以及它的注解（annotations）。
#[derive(Clone)]
struct Version {
    package: Vec<u8>,
    size: u64,
    digest: String,
    annotations: serde_json::Value,
}

/// 本机的 OCI 仓库：发布的各个版本，以及发出 token 和 blob 的次数。
#[derive(Default)]
struct Registry_ {
    versions: Mutex<HashMap<String, Version>>,
    tokens: AtomicUsize,
    blobs: AtomicUsize,
}

fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// 一个 zip 包：页面、一个资源文件和元数据，再加上 `extra` 中的条目（名字，内容）。
fn package(version: &str, api: &str, min: &str, extra: &[(&str, &str)]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default();
    let meta = json!({ "name": "weflow-web", "version": version, "apiVersion": api, "minBackendVersion": min });
    for (name, content) in [
        (
            "index.html",
            "<!doctype html><title>WeFlow</title>".to_string(),
        ),
        ("assets/index-a1.js", "console.log(1)".to_string()),
        ("weflow-web.json", meta.to_string()),
    ] {
        zip.start_file(name, opts).unwrap();
        zip.write_all(content.as_bytes()).unwrap();
    }
    for (name, content) in extra {
        zip.start_file(*name, opts).unwrap();
        zip.write_all(content.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn publish(reg: &Registry_, version: &str, package: Vec<u8>, api: &str, min: &str) {
    let v = Version {
        size: package.len() as u64,
        digest: format!("sha256:{}", sha(&package)),
        annotations: json!({ webui::ANNOTATION_API: api, webui::ANNOTATION_MIN_BACKEND: min }),
        package,
    };
    reg.versions.lock().unwrap().insert(version.to_string(), v);
}

fn authorized(headers: &HeaderMap) -> bool {
    headers.get("authorization").and_then(|v| v.to_str().ok()) == Some("Bearer t0k")
}

fn challenge(addr: &str) -> Response {
    Response::builder()
        .status(StatusCode::UNAUTHORIZED)
        .header(
            "www-authenticate",
            format!("Bearer realm=\"http://{addr}/token\",service=\"test\",scope=\"repository:{REPO}:pull\""),
        )
        .body(Body::empty())
        .unwrap()
}

async fn serve(reg: Arc<Registry_>) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let base = format!("/v2/{REPO}");
    let a1 = addr.clone();
    let a2 = addr.clone();
    let a3 = addr.clone();
    let app = Router::new()
        .route(
            "/token",
            get(|State(reg): State<Arc<Registry_>>| async move {
                reg.tokens.fetch_add(1, Ordering::SeqCst);
                axum::Json(json!({ "token": "t0k" }))
            }),
        )
        .route(
            &format!("{base}/tags/list"),
            get(move |State(reg): State<Arc<Registry_>>, headers: HeaderMap| async move {
                if !authorized(&headers) {
                    return challenge(&a1);
                }
                let mut tags: Vec<String> = reg.versions.lock().unwrap().keys().cloned().collect();
                tags.push("latest".into());
                Response::new(Body::from(json!({ "name": REPO, "tags": tags }).to_string()))
            }),
        )
        .route(
            &format!("{base}/manifests/{{tag}}"),
            get(move |State(reg): State<Arc<Registry_>>, Path(tag): Path<String>, headers: HeaderMap| async move {
                if !authorized(&headers) {
                    return challenge(&a2);
                }
                let Some(v) = reg.versions.lock().unwrap().get(&tag).cloned() else {
                    return Response::builder().status(404).body(Body::empty()).unwrap();
                };
                let manifest = json!({
                    "schemaVersion": 2,
                    "mediaType": "application/vnd.oci.image.manifest.v1+json",
                    "artifactType": ARTIFACT_TYPE,
                    "config": { "mediaType": "application/vnd.oci.empty.v1+json", "digest": "sha256:44136fa355b3678a1146ad16f7e8649e94fb4fc21fe77e8310c060f61caaff8a", "size": 2 },
                    "layers": [{ "mediaType": LAYER_TYPE, "digest": v.digest, "size": v.size }],
                    "annotations": v.annotations,
                });
                Response::new(Body::from(manifest.to_string()))
            }),
        )
        .route(
            &format!("{base}/blobs/{{digest}}"),
            get(move |State(reg): State<Arc<Registry_>>, Path(digest): Path<String>, headers: HeaderMap| async move {
                if !authorized(&headers) {
                    return challenge(&a3);
                }
                reg.blobs.fetch_add(1, Ordering::SeqCst);
                let found = reg.versions.lock().unwrap().values().find(|v| v.digest == digest).cloned();
                match found {
                    Some(v) => Response::new(Body::from(v.package)),
                    None => Response::builder().status(404).body(Body::empty()).unwrap(),
                }
            }),
        )
        .with_state(reg);
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}")
}

/// 网页版本的存储（`WebStore`），放在测试自己的目录下一个还不存在的文件夹里。
///
/// 每个测试都在第一次安装之前取得存储，所以也在这里固定语言。
fn temp_store(tag: &str) -> (TestDir, WebStore) {
    // 测试比较的是英文的文字，不能随运行测试的机器的语言而变
    weflow_core::locale::set(weflow_core::locale::Lang::En);
    let dir = TestDir::new_in(
        std::path::Path::new(env!("CARGO_TARGET_TMPDIR")),
        &format!("webui-{tag}"),
    );
    let store = WebStore::new(dir.join("store"));
    (dir, store)
}

/// 存储文件夹中的名字（各个版本、`current` 和留下的下载），不含一直保留的安装锁（`WebStore::installing`）。
fn entries(store: &WebStore) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(store.root())
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| !name.starts_with(".install-"))
        .collect();
    names.sort();
    names
}

const QUIET: &(dyn Fn(u64, u64) + Send + Sync) = &|_, _| {};

#[tokio::test]
async fn a_version_is_downloaded_checked_and_kept() {
    let reg = Arc::new(Registry_::default());
    publish(
        &reg,
        "0.1.0",
        package("0.1.0", "1", "5.0.0-rc.5", &[]),
        "1",
        "5.0.0-rc.5",
    );
    publish(
        &reg,
        "0.2.0-rc.1",
        package("0.2.0-rc.1", "1", "5.0.0-rc.5", &[]),
        "1",
        "5.0.0-rc.5",
    );
    let base = serve(reg.clone()).await;
    let registry = Registry::new(&base, REPO).unwrap();
    let (_dir, store) = temp_store("install");

    // tag：只列版本，最新的在前；所有请求共用一个匿名 token
    assert_eq!(registry.versions().await.unwrap(), ["0.2.0-rc.1", "0.1.0"]);
    let meta = webui::install(&store, &registry, "v0.1.0", BACKEND, QUIET)
        .await
        .unwrap();
    assert_eq!(meta.version, "0.1.0");
    assert_eq!(reg.tokens.load(Ordering::SeqCst), 1);
    assert!(store.dir("0.1.0").join("index.html").is_file());
    assert_eq!(
        std::fs::read_to_string(store.dir("0.1.0").join("assets/index-a1.js")).unwrap(),
        "console.log(1)"
    );
    assert_eq!(store.meta("0.1.0").unwrap(), meta);
    assert_eq!(entries(&store), ["0.1.0"]);

    // 已经保存：不下载第二次
    webui::install(&store, &registry, "0.1.0", BACKEND, QUIET)
        .await
        .unwrap();
    assert_eq!(reg.blobs.load(Ordering::SeqCst), 1);

    // 选定、列出、删除
    webui::install(&store, &registry, "0.2.0-rc.1", BACKEND, QUIET)
        .await
        .unwrap();
    store.choose("0.2.0-rc.1").unwrap();
    assert_eq!(store.chosen().as_deref(), Some("0.2.0-rc.1"));
    let listed: Vec<String> = store.installed().into_iter().map(|m| m.version).collect();
    assert_eq!(listed, ["0.2.0-rc.1", "0.1.0"]);
    assert!(store.remove("0.2.0-rc.1").unwrap());
    assert_eq!(store.chosen(), None);
    assert_eq!(entries(&store), ["0.1.0"]);

    // 没有发布的版本
    let err = webui::install(&store, &registry, "9.9.9", BACKEND, QUIET)
        .await
        .unwrap_err();
    assert_eq!(err.code, "not_found");
    let err = webui::install(&store, &registry, "../x", BACKEND, QUIET)
        .await
        .unwrap_err();
    assert_eq!(err.code, "invalid_arguments");
}

#[tokio::test]
async fn installs_of_one_version_at_once_download_it_once() {
    let reg = Arc::new(Registry_::default());
    publish(
        &reg,
        "0.1.0",
        package("0.1.0", "1", "5.0.0-rc.5", &[]),
        "1",
        "5.0.0-rc.5",
    );
    let base = serve(reg.clone()).await;
    let registry = Registry::new(&base, REPO).unwrap();
    let (_dir, store) = temp_store("at-once");
    // 同一文件夹上的两个存储：它们的锁是两个打开的文件，与两个进程时一样（#332）
    let other = WebStore::new(store.root().to_path_buf());

    let (a, b) = tokio::join!(
        webui::install(&store, &registry, "0.1.0", BACKEND, QUIET),
        webui::install(&other, &registry, "0.1.0", BACKEND, QUIET),
    );
    assert_eq!(a.unwrap().version, "0.1.0");
    assert_eq!(b.unwrap().version, "0.1.0");
    assert_eq!(reg.blobs.load(Ordering::SeqCst), 1);
    assert_eq!(entries(&store), ["0.1.0"]);
    // 删除版本时连同它的安装锁一起删掉
    assert!(store.remove("0.1.0").unwrap());
    assert!(std::fs::read_dir(store.root()).unwrap().next().is_none());
}

#[tokio::test]
async fn an_install_clears_the_downloads_of_its_version_left_by_gone_processes() {
    let reg = Arc::new(Registry_::default());
    publish(
        &reg,
        "0.1.0",
        package("0.1.0", "1", "5.0.0-rc.5", &[]),
        "1",
        "5.0.0-rc.5",
    );
    let base = serve(reg.clone()).await;
    let registry = Registry::new(&base, REPO).unwrap();
    let (_dir, store) = temp_store("stale-downloads");
    // 依次是：pid 比任何系统的最大值都大的、本进程自己的、另一个版本的、不是下载目录名的
    let me = std::process::id();
    let left = [
        ".download-0.1.0-2147483647-9f0a".to_string(),
        format!(".download-0.1.0-{me}-9f0b"),
        ".download-0.1.0-rc.1-2147483647-9f0c".to_string(),
        ".download-0.1.0-2147483647".to_string(),
    ];
    for name in &left {
        let dir = store.root().join(name).join("site");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("index.html"), "half").unwrap();
    }

    webui::install(&store, &registry, "0.1.0", BACKEND, QUIET)
        .await
        .unwrap();
    let mut kept = vec!["0.1.0".to_string()];
    kept.extend(left[1..].iter().cloned());
    kept.sort();
    assert_eq!(entries(&store), kept);
}

#[tokio::test]
async fn damaged_and_incompatible_versions_change_nothing() {
    let reg = Arc::new(Registry_::default());
    publish(
        &reg,
        "0.1.0",
        package("0.1.0", "1", "5.0.0-rc.5", &[]),
        "1",
        "5.0.0-rc.5",
    );
    // manifest 的摘要与 zip 包对不上
    publish(
        &reg,
        "0.2.0",
        package("0.2.0", "1", "5.0.0-rc.5", &[]),
        "1",
        "5.0.0-rc.5",
    );
    reg.versions
        .lock()
        .unwrap()
        .get_mut("0.2.0")
        .unwrap()
        .digest = format!("sha256:{}", sha(b"something else"));
    // 比 manifest 所说的短的 zip 包
    let mut cut = package("0.2.1", "1", "5.0.0-rc.5", &[]);
    let full = cut.len() as u64;
    publish(&reg, "0.2.1", cut.clone(), "1", "5.0.0-rc.5");
    cut.truncate(cut.len() / 2);
    {
        let mut versions = reg.versions.lock().unwrap();
        let v = versions.get_mut("0.2.1").unwrap();
        v.package = cut;
        v.size = full;
    }
    // 适用于另一个 API 版本，写在 manifest 里：下载之前就拒绝
    publish(
        &reg,
        "1.0.0",
        package("1.0.0", "2", "5.0.0-rc.5", &[]),
        "2",
        "5.0.0-rc.5",
    );
    // 需要更新的 weflow，只写在 zip 包里
    publish(
        &reg,
        "0.3.0",
        package("0.3.0", "1", "6.0.0", &[]),
        "1",
        "5.0.0-rc.5",
    );
    // 包里装的是另一个版本
    publish(
        &reg,
        "0.4.0",
        package("0.3.9", "1", "5.0.0-rc.5", &[]),
        "1",
        "5.0.0-rc.5",
    );
    let base = serve(reg.clone()).await;
    let registry = Registry::new(&base, REPO).unwrap();
    let (_dir, store) = temp_store("damaged");
    webui::install(&store, &registry, "0.1.0", BACKEND, QUIET)
        .await
        .unwrap();
    store.choose("0.1.0").unwrap();

    for (version, code, text) in [
        ("0.2.0", "runtime_error", "damaged"),
        ("0.2.1", "runtime_error", "damaged"),
        ("1.0.0", "incompatible", "API 2"),
        ("0.3.0", "incompatible", "6.0.0 or newer"),
        ("0.4.0", "runtime_error", "0.3.9"),
    ] {
        let blobs = reg.blobs.load(Ordering::SeqCst);
        let err = webui::install(&store, &registry, version, BACKEND, QUIET)
            .await
            .unwrap_err();
        assert_eq!(err.code, code, "{version}: {}", err.message);
        assert!(err.message.contains(text), "{version}: {}", err.message);
        if version == "1.0.0" {
            assert_eq!(
                reg.blobs.load(Ordering::SeqCst),
                blobs,
                "downloaded although refused"
            );
        }
        // 原有的保留，这次尝试什么都没留下
        assert_eq!(entries(&store), ["0.1.0", "current"], "{version}");
        assert_eq!(store.chosen().as_deref(), Some("0.1.0"));
    }
}

#[tokio::test]
async fn packages_reaching_out_of_their_folder_are_refused() {
    let reg = Arc::new(Registry_::default());
    publish(
        &reg,
        "0.1.0",
        package("0.1.0", "1", "5.0.0-rc.5", &[("../escaped.txt", "x")]),
        "1",
        "5.0.0-rc.5",
    );
    publish(
        &reg,
        "0.1.1",
        package("0.1.1", "1", "5.0.0-rc.5", &[("/abs.txt", "x")]),
        "1",
        "5.0.0-rc.5",
    );
    let mut linked = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default();
    linked
        .add_symlink("index.html", "../../secret", opts)
        .unwrap();
    linked.start_file("weflow-web.json", opts).unwrap();
    linked
        .write_all(json!({ "name": "weflow-web", "version": "0.1.2", "apiVersion": "1", "minBackendVersion": "5.0.0" }).to_string().as_bytes())
        .unwrap();
    publish(
        &reg,
        "0.1.2",
        linked.finish().unwrap().into_inner(),
        "1",
        "5.0.0-rc.5",
    );
    let base = serve(reg.clone()).await;
    let registry = Registry::new(&base, REPO).unwrap();
    let (_dir, store) = temp_store("escape");
    for version in ["0.1.0", "0.1.1", "0.1.2"] {
        let err = webui::install(&store, &registry, version, BACKEND, QUIET)
            .await
            .unwrap_err();
        assert!(
            err.message.contains("refused"),
            "{version}: {}",
            err.message
        );
    }
    assert!(entries(&store).is_empty());
    assert!(!store.root().parent().unwrap().join("escaped.txt").exists());
}

#[tokio::test]
async fn two_installs_at_once_keep_one_copy() {
    let reg = Arc::new(Registry_::default());
    publish(
        &reg,
        "0.1.0",
        package("0.1.0", "1", "5.0.0-rc.5", &[]),
        "1",
        "5.0.0-rc.5",
    );
    let base = serve(reg.clone()).await;
    let (_dir, store) = temp_store("race");
    let (a, b) = (
        Registry::new(&base, REPO).unwrap(),
        Registry::new(&base, REPO).unwrap(),
    );
    let (x, y) = tokio::join!(
        webui::install(&store, &a, "0.1.0", BACKEND, QUIET),
        webui::install(&store, &b, "0.1.0", BACKEND, QUIET),
    );
    assert_eq!(x.unwrap().version, "0.1.0");
    assert_eq!(y.unwrap().version, "0.1.0");
    assert_eq!(entries(&store), ["0.1.0"]);
}
