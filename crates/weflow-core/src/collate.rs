//! 按语言区域排序字符串，对应 JavaScript 的 `Intl.Collator('zh-CN')`。
//!
//! 桌面版用 ICU 排序器给联系人和群成员的名字排序（中文按拼音，拉丁字母先不分大小写比较，相同时再区分大小写）。
//! 这里用同一套 ICU 排序数据，列表的顺序与桌面版显示的一致。

use std::cmp::Ordering;
use std::sync::OnceLock;

use icu_collator::options::CollatorOptions;
use icu_collator::{Collator, CollatorBorrowed, CollatorPreferences};
use icu_locale_core::locale;

/// 用编译进来的排序数据创建 `prefs` 的排序器。
#[expect(clippy::expect_used, reason = "排序数据编译在二进制中")]
fn build(prefs: CollatorPreferences) -> CollatorBorrowed<'static> {
    Collator::try_new(prefs, CollatorOptions::default())
        .expect("compiled collation data is always available")
}

/// 与 `new Intl.Collator('zh-CN').compare(a, b)` 相同：中文按拼音排序；
/// 先数字，再汉字（CLDR 对 zh 把汉字排在拉丁字母之前），最后是拉丁字母。
pub fn compare_zh(a: &str, b: &str) -> Ordering {
    static ZH: OnceLock<CollatorBorrowed<'static>> = OnceLock::new();
    ZH.get_or_init(|| build(CollatorPreferences::from(&locale!("zh-CN"))))
        .compare(a, b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sorted(mut v: Vec<&'static str>, f: fn(&str, &str) -> Ordering) -> Vec<&'static str> {
        v.sort_by(|a, b| f(a, b));
        v
    }

    #[test]
    fn chinese_names_sort_by_pinyin_between_digits_and_latin() {
        let names = vec![
            "张三", "李四", "王五", "Alice", "bob", "123", "陈明", "阿里", "赵六",
        ];
        assert_eq!(
            sorted(names, compare_zh),
            ["123", "阿里", "陈明", "李四", "王五", "张三", "赵六", "Alice", "bob"]
        );
    }

    #[test]
    fn same_pinyin_is_ordered_by_tone_and_then_by_character() {
        // 马（mǎ）、妈（mā）、麻（má）：按一声、二声、三声排列
        assert_eq!(
            sorted(vec!["马", "妈", "麻"], compare_zh),
            ["妈", "麻", "马"]
        );
    }

    #[test]
    fn latin_ordering_ignores_case_first_and_punctuation_comes_first() {
        assert_eq!(
            sorted(vec!["b", "B", "a", "A", "_x", "1"], compare_zh),
            ["_x", "1", "a", "A", "b", "B"]
        );
        assert_eq!(compare_zh("wxid_a", "wxid_a"), Ordering::Equal);
        assert_eq!(compare_zh("wxid_a", "wxid_b"), Ordering::Less);
    }
}
