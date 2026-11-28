//! 为基准测试（#259）统计程序的内存分配（#513）：启用 `alloc-stats` feature 时，全局分配器是套上计数器的 mimalloc；
//! `WEFLOW_ALLOC_STATS` 指定了文件时，`main` 返回时把计数以 JSON 写进这个文件。
//! 计数器让每次调用多出几个原子操作，所以计时用不带这个 feature 的构建，这个构建只提供计数。

use std::alloc::{GlobalAlloc, Layout};
use std::sync::atomic::{AtomicU64, Ordering};

/// 指定计数写到哪个文件的环境变量。
const REPORT_ENV: &str = "WEFLOW_ALLOC_STATS";

static ALLOCATIONS: AtomicU64 = AtomicU64::new(0);
static REALLOCATIONS: AtomicU64 = AtomicU64::new(0);
static DEALLOCATIONS: AtomicU64 = AtomicU64::new(0);
/// 申请的字节数：每次分配的大小，加上重新分配变大时增加的部分。
static ALLOCATED_BYTES: AtomicU64 = AtomicU64::new(0);
/// 当前仍在使用的字节数。
static LIVE_BYTES: AtomicU64 = AtomicU64::new(0);
/// [`LIVE_BYTES`] 达到过的最大值。
static PEAK_LIVE_BYTES: AtomicU64 = AtomicU64::new(0);

/// 统计每次调用的 mimalloc。
#[derive(Debug)]
pub struct Counting;

/// 记下使用中的内存增加了 `by` 字节。
fn grew(by: u64) {
    ALLOCATED_BYTES.fetch_add(by, Ordering::Relaxed);
    let live = LIVE_BYTES.fetch_add(by, Ordering::Relaxed) + by;
    PEAK_LIVE_BYTES.fetch_max(live, Ordering::Relaxed);
}

/// 记下使用中的内存减少了 `by` 字节。
fn shrank(by: u64) {
    LIVE_BYTES.fetch_sub(by, Ordering::Relaxed);
}

// SAFETY: 每个调用都原样转给 mimalloc 这个可靠的全局分配器，计数器只做观察。
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: 调用者遵守 `GlobalAlloc::alloc` 的约定，这正是 mimalloc 的要求。
        let ptr = unsafe { mimalloc::MiMalloc.alloc(layout) };
        if !ptr.is_null() {
            ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
            grew(layout.size() as u64);
        }
        ptr
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: 同 `alloc`。
        let ptr = unsafe { mimalloc::MiMalloc.alloc_zeroed(layout) };
        if !ptr.is_null() {
            ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
            grew(layout.size() as u64);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: 调用者传入的是这个分配器分配出的块和它的布局。
        unsafe { mimalloc::MiMalloc.dealloc(ptr, layout) };
        DEALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        shrank(layout.size() as u64);
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: 调用者遵守 `GlobalAlloc::realloc` 的约定，这正是 mimalloc 的要求。
        let new = unsafe { mimalloc::MiMalloc.realloc(ptr, layout, new_size) };
        if !new.is_null() {
            REALLOCATIONS.fetch_add(1, Ordering::Relaxed);
            let (old, new_size) = (layout.size() as u64, new_size as u64);
            if new_size >= old {
                grew(new_size - old);
            } else {
                shrank(old - new_size);
            }
        }
        new
    }
}

/// 在 `main` 结束时丢弃，把计数写进 `WEFLOW_ALLOC_STATS` 指定的文件，没有指定时不写。
/// 以其他方式结束的进程（`std::process::exit`、被强行终止）什么也不写。
#[derive(Debug)]
pub struct Report;

impl Drop for Report {
    fn drop(&mut self) {
        let Some(path) = std::env::var_os(REPORT_ENV) else {
            return;
        };
        // 在格式化报告引起分配之前读取
        let counts = [
            ("allocations", ALLOCATIONS.load(Ordering::Relaxed)),
            ("reallocations", REALLOCATIONS.load(Ordering::Relaxed)),
            ("deallocations", DEALLOCATIONS.load(Ordering::Relaxed)),
            ("allocatedBytes", ALLOCATED_BYTES.load(Ordering::Relaxed)),
            ("peakLiveBytes", PEAK_LIVE_BYTES.load(Ordering::Relaxed)),
            ("liveBytesAtExit", LIVE_BYTES.load(Ordering::Relaxed)),
        ];
        let doc: serde_json::Map<String, serde_json::Value> = counts
            .into_iter()
            .map(|(name, n)| (name.to_string(), n.into()))
            .collect();
        // 尽力而为：写不出时，基准测试找不到文件，会报告缺少计数
        let _ = std::fs::write(path, serde_json::Value::Object(doc).to_string());
    }
}
