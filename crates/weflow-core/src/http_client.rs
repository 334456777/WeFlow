//! weflow 的所有 HTTP 客户端都在这里创建（#371），TLS 的加密后端（provider）用 ring。
//!
//! reqwest 0.13 为 rustls 自带的后端是 aws-lc-rs，它在 weflow 发布的每个目标平台上都需要 C 工具链（x86-64 Windows
//! 上还要 NASM）；weflow 用 ring 代替它，在创建第一个客户端之前把 ring 安装为 rustls 的进程级后端。
//! 没有先安装后端就创建客户端时，build 会 panic。证书按系统的证书库校验（rustls-platform-verifier）。

use std::sync::Once;

/// 微信表情 CDN 中 `https:` 证书不是签给自己域名的主机：通过 `https:` 请求它们每次都校验失败（`NotValidForName`），
/// 而它们的 `http:` 地址（几乎每个表情都有）和不校验证书的 `https:` 请求都能成功（#814，在真实账号上实测）。
/// 在真实账号上，这两个主机提供了六成的表情；其他主机（`wxapp.tc.qq.com`、`mmbiz.qpic.cn`、
/// `snsvideo.hk.wechat.com`）能通过校验。
const STICKER_HOSTS_WITH_A_WRONG_NAME: &[&str] = &["vweixinf.tc.qq.com", "snsvideo.c2c.wechat.com"];

/// 下载 `url` 处的表情时是否不校验证书：只有证书写的是别的主机名的那几个主机（`STICKER_HOSTS_WITH_A_WRONG_NAME`）
/// 不校验，其他地址都校验。
pub fn sticker_certificate_unchecked(url: &str) -> bool {
    reqwest::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
        .is_some_and(|host| STICKER_HOSTS_WITH_A_WRONG_NAME.contains(&host.as_str()))
}

/// 已把 ring 安装为 TLS 后端的 `reqwest::Client::builder()`。
pub fn builder() -> reqwest::ClientBuilder {
    static PROVIDER: Once = Once::new();
    PROVIDER.call_once(|| {
        // 返回 Err 表示已经装过后端（由使用这个库的程序安装），reqwest 照用它
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
    reqwest::Client::builder()
}

/// 请求失败的原因，文字中不含请求的地址（#811）。
///
/// reqwest 的错误中带有完整的地址，而地址里可能有机密，例如 Telegram 地址中的机器人令牌、朋友圈图片地址中的签名。
/// 剩下的是失败的种类和原因，如 `error sending request: client error (Connect): tcp connect error: …`。
pub fn failure(err: reqwest::Error) -> String {
    format!("{:#}", anyhow::Error::from(err.without_url()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 发不出去的请求，报错中不含地址里的令牌，并写明失败的原因。
    #[tokio::test]
    async fn a_failure_leaves_the_address_out() {
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = closed.local_addr().unwrap().port();
        drop(closed);
        let err = builder()
            .build()
            .unwrap()
            .post(format!(
                "http://127.0.0.1:{port}/bot123456:SECRET-TOKEN/sendMessage?sign=SECRET-SIGN"
            ))
            .send()
            .await
            .unwrap_err();
        assert!(err.to_string().contains("SECRET-TOKEN"), "{err}");
        let text = failure(err);
        assert!(!text.contains("SECRET"), "{text}");
        assert!(text.starts_with("error sending request: "), "{text}");
    }

    #[test]
    fn only_the_hosts_with_a_wrong_name_go_unchecked() {
        for url in [
            "https://vweixinf.tc.qq.com/110/20402/stodownload?m=1",
            "http://snsvideo.c2c.wechat.com/x",
            "https://VWEIXINF.TC.QQ.COM/x",
        ] {
            assert!(sticker_certificate_unchecked(url), "{url}");
        }
        for url in [
            "https://wxapp.tc.qq.com/262/20304/stodownload?m=1",
            "https://mmbiz.qpic.cn/x",
            "https://vweixinf.tc.qq.com.example.com/x",
            "https://example.com/vweixinf.tc.qq.com",
            "https://user@example.com/?h=snsvideo.c2c.wechat.com",
            "not an address",
        ] {
            assert!(!sticker_certificate_unchecked(url), "{url}");
        }
    }
}
