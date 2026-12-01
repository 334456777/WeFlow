//! 取钥的中断标志：`interrupt` 从另一个线程设置，`Hook` 和 `DTraceHook` 等待密钥时检查。

use std::sync::atomic::{AtomicBool, Ordering};

static INTERRUPTED: AtomicBool = AtomicBool::new(false);

/// 从另一个线程结束正在进行的捕获，效果与 Ctrl+C 相同。
pub fn interrupt() {
    INTERRUPTED.store(true, Ordering::Release);
}

pub(super) fn interrupted() -> bool {
    INTERRUPTED.load(Ordering::Acquire)
}
