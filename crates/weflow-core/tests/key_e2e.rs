//! 不依赖微信的取钥：各平台上不支持的命令怎样报错、参数怎样检查，以及等待微信时的超时和中断。
//!
//! 中断 `key db` 的标记对整个进程有效，所以只有 [`key_db_ends_on_its_timeout_or_when_interrupted`] 调用 `key_db`，
//! 并且最后才中断。

mod common;

/// `key processes` 只在 macOS 上列出微信的进程，其他平台上说明这一点。
#[cfg(not(target_os = "macos"))]
#[test]
fn listing_wechat_processes_is_for_macos() {
    let (_root, hub) = common::mock_hub("key-processes");
    let err = hub.key_processes().unwrap_err();
    assert_eq!(err.code, "native_error");
    assert!(
        err.message.contains("only available on macOS"),
        "{}",
        err.message
    );
}

/// `key image-mem` 在 Linux x64 和 macOS 上读微信的内存，先检查密文是不是一个块的 32 个十六进制字符，
/// 读不了进程的内存时说明是哪个进程；其他平台上说明不支持。
#[test]
fn the_image_key_memory_scan_checks_its_input_before_it_reads_memory() {
    let (_root, hub) = common::mock_hub("key-image-mem");
    let supported = cfg!(any(
        all(target_os = "linux", target_arch = "x86_64"),
        target_os = "macos"
    ));
    let bad = hub.key_image_mem(Some(1), Some("not hex")).unwrap_err();
    if !supported {
        assert_eq!(bad.code, "native_error");
        assert!(
            bad.message
                .contains("only available on Linux x64 and macOS"),
            "{}",
            bad.message
        );
        return;
    }
    assert_eq!(bad.code, "invalid_arguments", "{}", bad.message);
    assert!(bad.message.contains("32 hex characters"), "{}", bad.message);
    // 没有这个进程
    let gone = hub
        .key_image_mem(Some(u32::MAX - 7), Some(&"00".repeat(16)))
        .unwrap_err();
    assert_eq!(gone.code, "native_error", "{}", gone.message);
    assert!(
        gone.message.contains(&(u32::MAX - 7).to_string()),
        "{}",
        gone.message
    );
}

/// `key db` 等到超时就结束并说明怎么办；给了进程 ID 时不必等微信重新启动。Linux 上系统不让附加到其他进程时，
/// 在等待之前就说明 `ptrace_scope` 的限制。从别的线程中断时以 `user_interrupt` 结束。
/// Linux 和 Windows 上只有 x64 能取数据库密钥，其他架构不等待，直接说明（#1507）。
#[test]
fn key_db_ends_on_its_timeout_or_when_interrupted() {
    let (_root, hub) = common::mock_hub("key-db");
    let me = std::process::id();
    if cfg!(any(target_os = "linux", windows)) && !cfg!(target_arch = "x86_64") {
        for err in [hub.key_db(Some(me), 0), hub.key_db(None, 60)].map(Result::unwrap_err) {
            assert_eq!(err.code, "native_error", "{}", err.message);
            assert!(
                err.message
                    .ends_with("database-key extraction requires x64"),
                "{}",
                err.message
            );
        }
        return;
    }
    let ended = |err: &weflow_core::AppError| {
        assert_eq!(err.code, "native_error", "{}", err.message);
        let timed_out = err
            .message
            .starts_with("timed out after 0 s without getting the key");
        let not_allowed = cfg!(target_os = "linux") && err.message.contains("ptrace_scope");
        assert!(timed_out || not_allowed, "{}", err.message);
    };
    ended(&hub.key_db(Some(me), 0).unwrap_err());
    let waited = hub.key_db(None, 0).unwrap_err();
    if cfg!(target_os = "macos") {
        // macOS 挂钩正在运行的微信，不等它重新启动
        assert_eq!(waited.code, "runtime_error", "{}", waited.message);
    } else {
        ended(&waited);
    }

    weflow_core::services::interrupt_key_db();
    let interrupted = hub.key_db(Some(me), 60).unwrap_err();
    if !interrupted.message.contains("ptrace_scope") {
        assert_eq!(
            interrupted.code, "user_interrupt",
            "{}",
            interrupted.message
        );
        assert_eq!(interrupted.exit_code, 130);
    }
}
