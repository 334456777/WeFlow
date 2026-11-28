//! 把 `std::sync` 的锁中毒当作致命错误的加锁方法。
//!
//! 线程持有锁时 panic，锁就中毒了，受保护的状态可能只更新了一半。WeFlow 无法修复这样的状态，
//! 所以锁都通过这些方法获取，用同一条消息 panic，不必在每个调用处各写一遍 `.expect("lock poisoned")`；
//! 只有中毒后仍能放心继续的少数地方（如 [`crate::status`] 的输出行）自己处理。

use std::sync::{Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};

/// 锁中毒时 panic 的消息。
const POISONED: &str = "lock poisoned: a thread panicked while holding it";

/// [`Mutex`] 的加锁方法，锁中毒时 panic。
pub trait MutexExt<T: ?Sized> {
    /// 加锁，阻塞到锁空闲为止。
    ///
    /// # Panics
    ///
    /// 其他线程持有这个锁时 panic 过（锁中毒）时。
    fn lock_or_panic(&self) -> MutexGuard<'_, T>;

    /// 消耗这个互斥锁，返回受保护的值。
    ///
    /// # Panics
    ///
    /// 其他线程持有这个锁时 panic 过（锁中毒）时。
    fn into_inner_or_panic(self) -> T
    where
        Self: Sized,
        T: Sized;
}

#[expect(clippy::expect_used, reason = "中毒的锁保护的状态不可信")]
impl<T: ?Sized> MutexExt<T> for Mutex<T> {
    fn lock_or_panic(&self) -> MutexGuard<'_, T> {
        self.lock().expect(POISONED)
    }

    fn into_inner_or_panic(self) -> T
    where
        T: Sized,
    {
        self.into_inner().expect(POISONED)
    }
}

/// [`RwLock`] 的加锁方法，锁中毒时 panic。
pub trait RwLockExt<T: ?Sized> {
    /// 加共享的读锁，阻塞到没有写者持有锁为止。
    ///
    /// # Panics
    ///
    /// 其他线程持有写锁时 panic 过（锁中毒）时。
    fn read_or_panic(&self) -> RwLockReadGuard<'_, T>;

    /// 加独占的写锁，阻塞到没有读者和写者持有锁为止。
    ///
    /// # Panics
    ///
    /// 其他线程持有写锁时 panic 过（锁中毒）时。
    fn write_or_panic(&self) -> RwLockWriteGuard<'_, T>;
}

#[expect(clippy::expect_used, reason = "中毒的锁保护的状态不可信")]
impl<T: ?Sized> RwLockExt<T> for RwLock<T> {
    fn read_or_panic(&self) -> RwLockReadGuard<'_, T> {
        self.read().expect(POISONED)
    }

    fn write_or_panic(&self) -> RwLockWriteGuard<'_, T> {
        self.write().expect(POISONED)
    }
}
