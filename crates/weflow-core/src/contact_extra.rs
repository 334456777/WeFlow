//! 联系人的扩展字段：标签、签名和地区。
//!
//! 微信把它们存在联系人行的 protobuf 列 `extra_buffer` 中（字段 4 为签名，5 为国家，6 为省份，7 为城市，
//! 30 为标签 ID），另有 `contact_label` 表；地区名用与桌面版相同的对照表译成中文（`data/contact_region.json`）。

use std::cell::OnceCell;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::OnceLock;

use regex::Regex;
use serde::Deserialize;
use serde_json::Value;

/// `contact_region.json` 中的地区对照表。
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RegionData {
    country_name_by_key: HashMap<String, String>,
    province_name_by_key: HashMap<String, String>,
    province_key_by_name: HashMap<String, String>,
    city_name_by_province_key: HashMap<String, HashMap<String, String>>,
    city_name_by_key: HashMap<String, String>,
}

/// 内置的地区对照表，第一次使用时解析。
#[expect(clippy::expect_used, reason = "地区对照表在编译时内置，并有测试覆盖")]
fn data() -> &'static RegionData {
    static DATA: OnceLock<RegionData> = OnceLock::new();
    DATA.get_or_init(|| {
        serde_json::from_str(include_str!("../data/contact_region.json"))
            .expect("bundled region table is valid JSON")
    })
}

/// 编译一次并缓存在 `cell` 中的正则 `pattern`。
#[expect(clippy::expect_used, reason = "调用方只传固定的正则")]
fn rx(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("static pattern"))
}

// ── 通用的小函数 ──

/// 大致与 JavaScript 的 `String(raw || '')` 相同：`null` 和 `false` 为空，字符串原样，其他值写成 JSON。
fn value_text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Bool(false) => String::new(),
        other => other.to_string(),
    }
}

/// 行中 `names` 里第一个存在的列的值（先按原名找，再不分大小写找）。
fn field<'a>(row: &'a Value, names: &[&str]) -> Option<&'a Value> {
    let obj = row.as_object()?;
    names.iter().find_map(|n| {
        obj.get(*n).or_else(|| {
            obj.iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(n))
                .map(|(_, v)| v)
        })
    })
}

/// 地区的一个部分，去掉 NUL 字符和 `-`、`null` 这类占位的值。
fn normalize_part(raw: &str) -> String {
    let text = raw.replace('\0', "");
    let text = text.trim();
    match text.to_lowercase().as_str() {
        "" | "-" | "--" | "—" | "null" | "undefined" | "none" => String::new(),
        _ => text.to_string(),
    }
}

/// `s` 是否含常用汉字（U+4E00～U+9FA5）。
fn has_cjk(s: &str) -> bool {
    s.chars().any(|c| ('\u{4e00}'..='\u{9fa5}').contains(&c))
}

// ── protobuf 的 extra_buffer ──

/// 行中 `extra_buffer` 的十六进制文字解码出的字节；没有或不是十六进制时为 `None`。
fn extra_buffer_bytes(row: &Value) -> Option<Vec<u8>> {
    let text = value_text(field(row, &["extra_buffer", "extraBuffer"])?);
    let compact: String = text.split_whitespace().collect();
    if compact.len() < 2
        || !compact.len().is_multiple_of(2)
        || !compact.chars().all(|c| c.is_ascii_hexdigit())
    {
        return None;
    }
    let bytes: Vec<u8> = (0..compact.len())
        .step_by(2)
        .filter_map(|i| u8::from_str_radix(&compact[i..i + 2], 16).ok())
        .collect();
    Some(bytes).filter(|b| !b.is_empty())
}

/// 从 `offset` 读一个 protobuf varint，返回它的值和之后的位置；被截断或过长时为 `None`。
fn read_varint(buf: &[u8], mut offset: usize) -> Option<(u64, usize)> {
    let (mut value, mut shift) = (0u64, 0u32);
    while offset < buf.len() {
        let byte = buf[offset];
        offset += 1;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some((value, offset));
        }
        shift += 7;
        if shift > 56 {
            return None;
        }
    }
    None
}

/// 联系人行的 `extra_buffer` 中顶层的长度前缀字段，读到第一个解析不了的为止。
#[derive(Debug, Default)]
struct ExtraBuffer {
    bytes: Vec<u8>,
    /// 每个字段的编号和字节范围，按顺序排列。
    fields: Vec<(u64, Range<usize>)>,
}

impl ExtraBuffer {
    /// 解码 `row` 的 `extra_buffer`；没有时为空。
    fn of(row: &Value) -> Self {
        let Some(bytes) = extra_buffer_bytes(row) else {
            return Self::default();
        };
        let mut fields = Vec::new();
        let mut offset = 0;
        while offset < bytes.len() {
            let Some((tag, next)) = read_varint(&bytes, offset) else {
                break;
            };
            offset = next;
            let (field_no, wire) = (tag / 8, tag & 7);
            match wire {
                0 => match read_varint(&bytes, offset) {
                    Some((_, n)) => offset = n,
                    None => break,
                },
                1 => {
                    if offset + 8 > bytes.len() {
                        break;
                    }
                    offset += 8;
                }
                2 => {
                    let Some((len, n)) = read_varint(&bytes, offset) else {
                        break;
                    };
                    let Ok(len) = usize::try_from(len) else {
                        break;
                    };
                    offset = n;
                    if offset + len > bytes.len() {
                        break;
                    }
                    fields.push((field_no, offset..offset + len));
                    offset += len;
                }
                5 => {
                    if offset + 4 > bytes.len() {
                        break;
                    }
                    offset += 4;
                }
                _ => break,
            }
        }
        Self { bytes, fields }
    }

    /// 编号为 `target` 的字段，按 UTF-8 读成文字，去掉 NUL 和首尾空白，空的不要。
    fn strings(&self, target: u64) -> impl Iterator<Item = String> + '_ {
        self.fields
            .iter()
            .filter(move |(field_no, _)| *field_no == target)
            .filter_map(|(_, range)| {
                let text = String::from_utf8_lossy(&self.bytes[range.clone()]).replace('\0', "");
                let text = text.trim();
                (!text.is_empty()).then(|| text.to_string())
            })
    }
}

/// 联系人的一行；读标签、签名和地区时，`extra_buffer` 在第一次用到时解码，只解码一次。
#[derive(Debug)]
pub struct ContactRow<'row> {
    row: &'row Value,
    extra: OnceCell<ExtraBuffer>,
}

impl<'row> ContactRow<'row> {
    /// 包装 `row`，`extra_buffer` 还没有解码。
    pub fn new(row: &'row Value) -> Self {
        Self {
            row,
            extra: OnceCell::new(),
        }
    }

    /// `extra_buffer` 中编号为 `target` 的字段（见 [`ExtraBuffer::strings`]）。
    fn extra_strings(&self, target: u64) -> impl Iterator<Item = String> + '_ {
        self.extra
            .get_or_init(|| ExtraBuffer::of(self.row))
            .strings(target)
    }
}

// ── 标签 ──

/// 在 `columns` 中找第一个存在的候选列（不分大小写），返回它的实际名称。
pub fn pick_column(columns: &[String], candidates: &[&str]) -> Option<String> {
    candidates
        .iter()
        .find_map(|c| columns.iter().find(|n| n.eq_ignore_ascii_case(c)).cloned())
}

impl ContactRow<'_> {
    /// 联系人的标签名：直接的标签列，其次是名称含 `label` 或 `tag` 的列（含 `img`、`head` 的除外），
    /// 再次是 `extra_buffer` 字段 30 中的标签 ID 在 `label_names`（ID → 名称）中查到的名称。
    pub fn labels(&self, label_names: &HashMap<i64, String>) -> Vec<String> {
        let row = self.row;
        fn split(value: &Value) -> Vec<String> {
            let items: Vec<String> = match value {
                Value::Array(a) => a.iter().map(|v| value_text(v).trim().to_string()).collect(),
                other => {
                    static SEP: OnceLock<Regex> = OnceLock::new();
                    let text = value_text(other);
                    rx(&SEP, "[；;、|]+")
                        .replace_all(text.trim(), ",")
                        .split(',')
                        .map(|s| s.trim().to_string())
                        .collect()
                }
            };
            let mut seen = Vec::new();
            for i in items.into_iter().filter(|s| !s.is_empty()) {
                if !seen.contains(&i) {
                    seen.push(i);
                }
            }
            seen
        }
        if let Some(raw) = field(
            row,
            &[
                "label_list",
                "labelList",
                "labels",
                "label_names",
                "labelNames",
                "tags",
                "tag_list",
                "tagList",
            ],
        ) {
            let direct = split(raw);
            if !direct.is_empty() {
                return direct;
            }
        }
        if let Some(obj) = row.as_object() {
            for (key, value) in obj {
                let k = key.to_lowercase();
                if !(k.contains("label") || k.contains("tag"))
                    || k.contains("img")
                    || k.contains("head")
                {
                    continue;
                }
                let fallback = split(value);
                if !fallback.is_empty() {
                    return fallback;
                }
            }
        }
        static DIGITS: OnceLock<Regex> = OnceLock::new();
        let digits = rx(&DIGITS, r"\d+");
        let mut names: Vec<String> = Vec::new();
        for text in self.extra_strings(30) {
            for m in digits.find_iter(&text) {
                let Ok(id) = m.as_str().parse::<i64>() else {
                    continue;
                };
                if id <= 0 {
                    continue;
                }
                if let Some(name) = label_names.get(&id) {
                    if !names.contains(name) {
                        names.push(name.clone());
                    }
                }
            }
        }
        names
    }

    /// 联系人的签名：签名或描述列，其次是名称像这类列的列，再次是 `extra_buffer` 的字段 4。
    pub fn signature(&self) -> String {
        let row = self.row;
        let normalize = |raw: &str| -> String {
            let text = raw.replace('\0', "");
            let text = text.trim();
            match text.to_lowercase().as_str() {
                "-" | "--" | "—" | "null" | "undefined" | "none" => String::new(),
                _ => text.to_string(),
            }
        };
        let names = [
            "signature",
            "sign",
            "personal_signature",
            "personalSignature",
            "profile",
            "introduction",
            "detail_description",
            "detailDescription",
            "description",
            "desc",
            "contact_description",
            "contactDescription",
        ];
        if let Some(v) = field(row, &names) {
            let direct = normalize(&value_text(v));
            if !direct.is_empty() {
                return direct;
            }
        }
        if let Some(obj) = row.as_object() {
            for (key, value) in obj {
                let k = key.to_lowercase();
                let candidate = [
                    "sign",
                    "signature",
                    "profile",
                    "intro",
                    "description",
                    "detail",
                    "desc",
                ]
                .iter()
                .any(|t| k.contains(t));
                if !candidate
                    || ["avatar", "img", "head", "label", "tag"]
                        .iter()
                        .any(|t| k.contains(t))
                {
                    continue;
                }
                let text = normalize(&value_text(value));
                if !text.is_empty() {
                    return text;
                }
            }
        }
        self.extra_strings(4)
            .map(|s| normalize(&s))
            .find(|s| !s.is_empty())
            .unwrap_or_default()
    }
}

// ── 地区 ──

/// 查对照表用的键：转成小写，只留 ASCII 字母、数字和常用汉字。
fn lookup_key(raw: &str) -> String {
    static RE: OnceLock<Regex> = OnceLock::new();
    rx(&RE, r"[^a-z0-9\u{4e00}-\u{9fa5}]+")
        .replace_all(&raw.to_lowercase(), "")
        .into_owned()
}

/// 查对照表时依次尝试的键：[`lookup_key`]，以及去掉末尾数字后的键。
fn lookup_candidates(raw: &str) -> Vec<String> {
    let normalized = lookup_key(raw);
    if normalized.is_empty() {
        return Vec::new();
    }
    let mut out = vec![normalized.clone()];
    let trimmed = normalized
        .trim_end_matches(|c: char| c.is_ascii_digit())
        .to_string();
    if !trimmed.is_empty() && trimmed != normalized {
        out.push(trimmed);
    }
    out
}

/// 依次去掉 `suffixes` 中的后缀。
fn strip_suffixes(raw: &str, suffixes: &[&str]) -> String {
    let mut text = raw.trim().to_string();
    for s in suffixes {
        if let Some(t) = text.strip_suffix(s) {
            text = t.to_string();
        }
    }
    text.trim().to_string()
}

/// 去掉中文省份名的「省」「自治区」等后缀。
fn chinese_province(raw: &str) -> String {
    strip_suffixes(
        raw,
        &[
            "特别行政区",
            "维吾尔自治区",
            "壮族自治区",
            "回族自治区",
            "自治区",
            "省",
            "市",
        ],
    )
}

/// 去掉中文城市名的「市」「自治州」等后缀。
fn chinese_city(raw: &str) -> String {
    strip_suffixes(raw, &["特别行政区", "自治州", "地区", "盟", "林区", "市"])
}

/// 省份在对照表中的键；查不到时为第一个候选键。
fn province_lookup_key(raw: &str) -> String {
    let d = data();
    let candidates = lookup_candidates(raw);
    for c in &candidates {
        if let Some(k) = d.province_key_by_name.get(c) {
            return k.clone();
        }
        if d.province_name_by_key.contains_key(c) {
            return c.clone();
        }
    }
    candidates.into_iter().next().unwrap_or_default()
}

/// 国家的中文名；查不到时原样返回。
fn country_name(raw: &str) -> String {
    let text = normalize_part(raw);
    if text.is_empty() {
        return text;
    }
    lookup_candidates(&text)
        .iter()
        .find_map(|c| data().country_name_by_key.get(c).cloned())
        .unwrap_or(text)
}

/// 省份的中文名；查不到时，中文名去掉行政区划的后缀，其他原样返回。
fn province_name(raw: &str) -> String {
    let text = normalize_part(raw);
    if text.is_empty() {
        return text;
    }
    let candidates = lookup_candidates(&text);
    if candidates.is_empty() {
        return text;
    }
    let d = data();
    let key = province_lookup_key(&text);
    let mapped = d.province_name_by_key.get(&key).cloned().or_else(|| {
        candidates
            .iter()
            .find_map(|c| d.province_name_by_key.get(c).cloned())
    });
    if let Some(m) = mapped {
        return m;
    }
    if has_cjk(&text) {
        let stripped = chinese_province(&text);
        return if stripped.is_empty() { text } else { stripped };
    }
    text
}

/// 城市的中文名，先在省份 `province_raw` 下查，再在所有城市中查；查不到时，中文名去掉行政区划的后缀，
/// 其他原样返回。
fn city_name(raw: &str, province_raw: &str) -> String {
    let text = normalize_part(raw);
    if text.is_empty() {
        return text;
    }
    let candidates = lookup_candidates(&text);
    if candidates.is_empty() {
        return text;
    }
    let d = data();
    let key = province_lookup_key(province_raw);
    if !key.is_empty() {
        if let Some(by_province) = d.city_name_by_province_key.get(&key) {
            if let Some(m) = candidates.iter().find_map(|c| by_province.get(c)) {
                return m.clone();
            }
        }
    }
    if let Some(m) = candidates.iter().find_map(|c| d.city_name_by_key.get(c)) {
        return m.clone();
    }
    if has_cjk(&text) {
        let stripped = chinese_city(&text);
        return if stripped.is_empty() { text } else { stripped };
    }
    text
}

/// 把一段地区文字拆开，逐个译成国家、省份或城市的中文名，再用空格连起来。
fn region_text(raw: &str) -> String {
    let text = normalize_part(raw);
    if text.is_empty() {
        return text;
    }
    static SPLIT: OnceLock<Regex> = OnceLock::new();
    let tokens: Vec<String> = rx(&SPLIT, r"[\s,，、/|·]+")
        .split(&text)
        .map(normalize_part)
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.is_empty() {
        return text;
    }
    let mut province_context = String::new();
    let mapped: Vec<String> = tokens
        .iter()
        .map(|token| {
            let country = country_name(token);
            if country != *token {
                return country;
            }
            let province = province_name(token);
            if province != *token {
                province_context = province.clone();
                return province;
            }
            let city = city_name(token, &province_context);
            if city != *token {
                return city;
            }
            token.clone()
        })
        .collect();
    mapped.join(" ").trim().to_string()
}

/// 是否不显示国家：国家为空，或者是中国且有省份或城市。
fn hide_country(country: &str, has_province_or_city: bool) -> bool {
    if country.is_empty() {
        return true;
    }
    match country.to_lowercase().as_str() {
        "cn" | "chn" | "china" | "中国" => has_province_or_city,
        _ => false,
    }
}

impl ContactRow<'_> {
    /// 联系人的地区，写法如 `"广东 深圳"`；什么都不知道时为空。
    pub fn region(&self) -> String {
        let row = self.row;
        let pick_by_tokens = |tokens: &[&str]| -> String {
            let Some(obj) = row.as_object() else {
                return String::new();
            };
            for (key, value) in obj {
                let k = key.to_lowercase();
                if k.is_empty()
                    || k.contains("avatar")
                    || k.contains("img")
                    || k.contains("head")
                    || !tokens.iter().any(|t| k.contains(t))
                {
                    continue;
                }
                let text = normalize_part(&value_text(value));
                if !text.is_empty() {
                    return text;
                }
            }
            String::new()
        };
        let direct = |names: &[&str], tokens: &[&str]| -> String {
            let first = field(row, names)
                .map(|v| normalize_part(&value_text(v)))
                .unwrap_or_default();
            if first.is_empty() {
                pick_by_tokens(tokens)
            } else {
                first
            }
        };
        let (direct_country, direct_province, direct_city) = (
            direct(&["country", "Country"], &["country"]),
            direct(&["province", "Province"], &["province"]),
            direct(&["city", "City"], &["city"]),
        );
        let direct_region = direct(
            &["region", "Region", "location", "area"],
            &["region", "location", "area", "addr", "address"],
        );
        if !direct_region.is_empty() {
            let normalized = region_text(&direct_region);
            let parts: Vec<String> = normalized
                .split_whitespace()
                .map(normalize_part)
                .filter(|p| !p.is_empty())
                .collect();
            if parts.len() > 1 && hide_country(&parts[0], true) {
                return parts[1..].join(" ").trim().to_string();
            }
            return normalized;
        }
        let extra = |n: u64| normalize_part(self.extra_strings(n).next().as_deref().unwrap_or(""));
        let pick = |direct: &str, fallback: String| {
            if direct.is_empty() {
                fallback
            } else {
                direct.to_string()
            }
        };
        let country = country_name(&pick(&direct_country, extra(5)));
        let province_raw = pick(&direct_province, extra(6));
        let province = province_name(&province_raw);
        let city = city_name(&pick(&direct_city, extra(7)), &province_raw);
        let has_province_or_city = !province.is_empty() || !city.is_empty();
        let mut parts: Vec<String> = Vec::new();
        if !hide_country(&country, has_province_or_city) {
            parts.push(country);
        }
        if !province.is_empty() {
            parts.push(province.clone());
        }
        if !city.is_empty() && city != province {
            parts.push(city);
        }
        parts.join(" ").trim().to_string()
    }
}

#[cfg(test)]
#[expect(
    clippy::cast_possible_truncation,
    reason = "测试的值都在范围内，或者本来就要回绕"
)]
mod tests {
    use super::*;
    use serde_json::json;

    fn extra_buffer_strings(row: &Value, target: u64) -> Vec<String> {
        ExtraBuffer::of(row).strings(target).collect()
    }

    fn contact_labels(row: &Value, label_names: &HashMap<i64, String>) -> Vec<String> {
        ContactRow::new(row).labels(label_names)
    }

    fn contact_signature(row: &Value) -> String {
        ContactRow::new(row).signature()
    }

    fn contact_region(row: &Value) -> String {
        ContactRow::new(row).region()
    }

    /// 把（字段，文字）对编成 protobuf 字节，写成微信的行中那样的小写十六进制。
    fn buffer(fields: &[(u64, &str)]) -> String {
        let mut out = Vec::new();
        for (n, text) in fields {
            let mut tag = (n << 3) | 2;
            while tag >= 0x80 {
                out.push((tag & 0x7f) as u8 | 0x80);
                tag >>= 7;
            }
            out.push(tag as u8);
            out.push(text.len() as u8);
            out.extend_from_slice(text.as_bytes());
        }
        out.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn protobuf_strings_are_read_by_field_number() {
        let row = json!({ "extra_buffer": buffer(&[(4, "  hello  "), (5, "CN"), (4, "second"), (30, "1,2")]) });
        assert_eq!(extra_buffer_strings(&row, 4), ["hello", "second"]);
        assert_eq!(extra_buffer_strings(&row, 5), ["CN"]);
        assert_eq!(extra_buffer_strings(&row, 30), ["1,2"]);
        assert!(extra_buffer_strings(&row, 9).is_empty());
        assert!(extra_buffer_strings(&json!({}), 4).is_empty());
        assert!(extra_buffer_strings(&json!({ "extra_buffer": "zz" }), 4).is_empty());
        // 跳过 varint（wire type 0）和定长字段；数据被截断时停止扫描
        let mut hex = String::from("0801"); // 字段 1，varint 值为 1
        hex.push_str(&buffer(&[(4, "kept")]));
        assert_eq!(
            extra_buffer_strings(&json!({ "extra_buffer": hex }), 4),
            ["kept"]
        );
        assert!(
            extra_buffer_strings(&json!({ "extra_buffer": "2205ab" }), 4).is_empty(),
            "length runs past the end"
        );
    }

    #[test]
    fn one_decoding_of_extra_buffer_serves_labels_signature_and_region() {
        let names: HashMap<i64, String> = [(2, "Work".to_string())].into();
        let row = json!({
            "extra_buffer": buffer(&[(4, "hi"), (5, "CN"), (6, "Guangdong"), (7, "Shenzhen"), (30, "2")])
        });
        let contact = ContactRow::new(&row);
        assert!(contact.extra.get().is_none(), "decoded on first use");
        assert_eq!(contact.signature(), "hi");
        assert_eq!(contact.extra.get().map(|e| e.fields.len()), Some(5));
        assert_eq!(contact.labels(&names), ["Work"]);
        assert_eq!(contact.region(), "广东 深圳");
        // 列中已经有答案的行不会解码它
        let direct =
            json!({ "signature": "s", "labels": "a", "region": "JP", "extra_buffer": "zz" });
        let contact = ContactRow::new(&direct);
        assert_eq!(
            (
                contact.signature(),
                contact.labels(&names),
                contact.region()
            ),
            ("s".to_string(), vec!["a".to_string()], "日本".to_string())
        );
        assert!(contact.extra.get().is_none());
    }

    #[test]
    fn signature_prefers_the_description_column_then_extra_buffer() {
        assert_eq!(contact_signature(&json!({ "description": " hi \0" })), "hi");
        assert_eq!(
            contact_signature(
                &json!({ "description": "-", "extra_buffer": buffer(&[(4, "from buffer")]) })
            ),
            "from buffer"
        );
        assert_eq!(
            contact_signature(&json!({ "extra_buffer": buffer(&[(4, "null"), (4, "second")]) })),
            "second"
        );
        assert_eq!(
            contact_signature(&json!({ "remark": "x", "big_head_url": "http://sign" })),
            ""
        );
        assert_eq!(
            contact_signature(
                &json!({ "detail_text": "found by key scan", "description_img": "no" })
            ),
            "found by key scan"
        );
        assert_eq!(
            contact_signature(&json!({ "description_img": "no", "label_desc": "no" })),
            "",
            "image, label and tag columns never count"
        );
        assert_eq!(
            contact_signature(&json!({ "my_signature_text": "scanned" })),
            "scanned"
        );
    }

    #[test]
    fn labels_come_from_columns_or_extra_buffer_ids() {
        let names: HashMap<i64, String> = [
            (1, "Family".to_string()),
            (2, "Work".to_string()),
            (3, "Gym".to_string()),
        ]
        .into();
        assert_eq!(
            contact_labels(&json!({ "labels": "A；B,A、C" }), &names),
            ["A", "B", "C"]
        );
        assert_eq!(
            contact_labels(&json!({ "label_list": ["x", "x", " y "] }), &names),
            ["x", "y"]
        );
        assert_eq!(
            contact_labels(
                &json!({ "extra_buffer": buffer(&[(30, "2,1,2,99,0")]) }),
                &names
            ),
            ["Work", "Family"]
        );
        assert_eq!(
            contact_labels(&json!({ "extra_buffer": buffer(&[(30, "7")]) }), &names),
            Vec::<String>::new()
        );
        assert!(
            contact_labels(&json!({ "username": "x", "head_img_md5": "abc" }), &names).is_empty()
        );
        assert_eq!(contact_labels(&json!({ "tag_x": "t1" }), &names), ["t1"]);
    }

    #[test]
    fn column_picking_ignores_case() {
        let cols = vec!["Label_ID_".to_string(), "label_name_".to_string()];
        assert_eq!(
            pick_column(&cols, &["label_id_", "id"]).as_deref(),
            Some("Label_ID_")
        );
        assert_eq!(pick_column(&cols, &["name"]), None);
    }

    #[test]
    fn regions_are_translated_and_the_domestic_country_is_hidden() {
        let r = |country: &str, province: &str, city: &str| {
            contact_region(
                &json!({ "extra_buffer": buffer(&[(5, country), (6, province), (7, city)]) }),
            )
        };
        assert_eq!(r("CN", "Guangdong", "Shenzhen"), "广东 深圳");
        assert_eq!(r("CN", "Beijing", ""), "北京");
        assert_eq!(
            r("CN", "北京", "北京市"),
            "北京",
            "a city equal to its province appears once"
        );
        assert_eq!(r("US", "California", ""), "美国 California");
        assert_eq!(r("JP", "", ""), "日本");
        assert_eq!(r("", "", ""), "");
        assert_eq!(
            r("CN", "", ""),
            "中国",
            "a bare domestic country is kept: nothing else says where"
        );
        assert_eq!(r("-", "null", "Hangzhou"), "杭州");
    }

    #[test]
    fn direct_region_columns_win_over_extra_buffer() {
        assert_eq!(
            contact_region(
                &json!({ "region": "CN Guangdong Shenzhen", "extra_buffer": buffer(&[(5, "JP")]) })
            ),
            "广东 深圳"
        );
        assert_eq!(contact_region(&json!({ "country": "JP" })), "日本");
        assert_eq!(
            contact_region(&json!({ "province": "浙江省", "city": "杭州市" })),
            "浙江 杭州"
        );
        assert_eq!(contact_region(&json!({ "username": "x" })), "");
    }

    #[test]
    fn chinese_names_lose_their_administrative_suffixes() {
        assert_eq!(chinese_province("新疆维吾尔自治区"), "新疆");
        assert_eq!(chinese_province("上海市"), "上海");
        assert_eq!(chinese_city("延边朝鲜族自治州"), "延边朝鲜族");
        assert_eq!(lookup_candidates("Shenzhen2"), ["shenzhen2", "shenzhen"]);
        assert!(lookup_candidates("---").is_empty());
    }
}
