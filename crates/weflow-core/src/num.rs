//! 超出范围时饱和、而不是截断高位的数值转换。
//!
//! 数据库层和配置中的 JSON 数字以 `f64` 到来，调用方用 `f64::floor`、`f64::round` 或向零截断取整，与桌面版用
//! JavaScript 的 `Math.floor`、`Math.round`、`Math.trunc` 取整的结果相同。
//! 两者只在负数的 .5 上不同（`(-2.5f64).round()` 为 -3，`Math.round(-2.5)` 为 -2）：`f64::round`
//! 向远离零的方向取整，`Math.round` 向正无穷取整；现有的调用方只对非负值调用 `f64::round`。
//! Rust 的浮点数转整数的 `as` 本来就在目标类型的边界处饱和，并把 NaN 变成 0，正是这里要的行为，
//! 所以只在一处使用它，而不是在每个调用处各写一遍。
//!
//! 数据库层以 `i32` 接受 limit、offset 和 Unix 秒；请求中的值更宽，整数的 `as` 会让它们回绕，
//! 所以这里用饱和转换。
//!
//! 比例、平均值和缩放把计数和时间戳当作 `f64`，它能精确表示 2^53 以内的每个整数：远大于任何计数，
//! 而毫秒的 Unix 时间约为 2^41。

/// 把 `v` 转成 `i32`，超出范围时饱和到 `i32::MIN` 或 `i32::MAX`。
#[must_use]
pub fn saturating_i32<T>(v: T) -> i32
where
    T: Copy + Default + PartialOrd + TryInto<i32>,
{
    v.try_into()
        .unwrap_or(if v < T::default() { i32::MIN } else { i32::MAX })
}

/// 把计数或长度 `n` 转成数据库层和契约使用的 `i64`：饱和到 `i64::MAX`，不会有计数达到它。
#[must_use]
pub fn count_i64(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

/// 把计数或长度 `n` 转成契约使用的 `u64`：饱和到 `u64::MAX`，不会有计数达到它。
#[must_use]
pub fn count_u64(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

/// 把计数或长度 `n` 转成用于除法或缩放的 `f64`：结果精确，因为没有计数会达到 2^53。
#[must_use]
#[expect(
    clippy::cast_precision_loss,
    reason = "计数小于 2^53，`f64` 能精确表示这个范围内的每个整数"
)]
pub fn count_f64(n: usize) -> f64 {
    n as f64
}

/// 把数据库层以 `i64` 给出的计数、总和或时间戳 `n` 转成 `f64`：±2^53 以内精确，超出时为最接近的 `f64`。
#[must_use]
#[expect(
    clippy::cast_precision_loss,
    reason = "计数、总和和时间戳都在 ±2^53 以内，`f64` 能精确表示这个范围内的每个整数"
)]
pub fn i64_f64(n: i64) -> f64 {
    n as f64
}

/// 把 `f` 向零截断为整数，在 `i64` 的边界处饱和；NaN 变成 0。
///
/// 需要其他取整方式时先取整（`f.floor()`、`f.round()`）。
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    reason = "浮点数转整数的 `as` 会饱和，正是要的转换"
)]
pub fn saturating_i64(f: f64) -> i64 {
    f as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_saturate_into_i64() {
        assert_eq!(count_i64(0), 0);
        assert_eq!(count_i64(1 << 20), 1 << 20);
        assert_eq!(count_i64(usize::MAX), i64::MAX);
    }

    #[test]
    fn integers_below_2_pow_53_are_exact_as_f64() {
        assert_eq!(count_f64(0), 0.0);
        assert_eq!(count_f64(1 << 53), 9_007_199_254_740_992.0);
        assert_eq!(i64_f64(-(1 << 53)), -9_007_199_254_740_992.0);
        assert_eq!(i64_f64(1_700_000_000_123), 1_700_000_000_123.0);
    }

    #[test]
    fn integers_saturate_into_i32() {
        assert_eq!(saturating_i32(5_i64), 5);
        assert_eq!(saturating_i32(9_999_999_999_i64), i32::MAX);
        assert_eq!(saturating_i32(i64::MIN), i32::MIN);
        assert_eq!(saturating_i32(usize::MAX), i32::MAX);
    }

    #[test]
    fn floats_saturate() {
        assert_eq!(saturating_i64(1.9), 1);
        assert_eq!(saturating_i64(-1.9), -1);
        assert_eq!(saturating_i64(f64::NAN), 0);
        assert_eq!(saturating_i64(1e300), i64::MAX);
        assert_eq!(saturating_i64(f64::NEG_INFINITY), i64::MIN);
    }
}
