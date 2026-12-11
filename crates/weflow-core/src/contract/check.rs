//! 未识别项（#1532）：读取和导出遇到的、WeFlow 不认识的消息类型和表结构，以及 `db check` 扫描整个账号的结果。
//!
//! 这些类型只有形状和次数，不含账号的数据（wxid、会话名、真实的表名、消息的文字和时间），可以直接贴到公开的 issue 里。

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// 扫描整个账号的结果（`db check`）：不认识的消息类型、缺少的表和列，以及读不出的内容。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DbCheck {
    /// 读过的会话消息表数。
    pub tables: u64,
    /// 读过的消息条数。
    pub messages: u64,
    /// 未识别项，按种类和值排列；都认识时为空。
    pub items: Vec<UnrecognizedItem>,
    /// 认不出、但不列为未识别项的消息，按种类和值排列，不进报告；要求了全部（`all`）时才列出，没有时省略。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unreported: Vec<UnreportedItem>,
    /// 这些未识别项的报告；没有要求（`report`）或者没有未识别项时省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report: Option<UnrecognizedReport>,
}

/// `weflow serve` 从启动到现在遇到的未识别项（`db unrecognized`），包括它在后台运行的命令遇到的。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct UnrecognizedSummary {
    /// 未识别项，按种类和值排列；没有时为空。
    pub items: Vec<UnrecognizedItem>,
    /// 这些未识别项的报告；没有未识别项时省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report: Option<UnrecognizedReport>,
}

/// 未识别项的报告（#1533），按程序的语言写。由用户在浏览器里看过之后自己提交，WeFlow 不发送它。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct UnrecognizedReport {
    /// issue 的标题。
    pub title: String,
    /// 报告的全文，Markdown。
    pub body: String,
    /// 在 GitHub 上新建 issue 的链接，预填了标题和正文，最长约 8 KB。
    pub url: String,
    /// 链接放不下报告的全文：其中的正文只有开头的部分，要由用户把全文粘贴进去。
    pub truncated: bool,
}

/// 一种未识别项：它的形状和遇到的次数。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct UnrecognizedItem {
    /// 哪一类。
    pub kind: UnrecognizedKind,
    /// `localType`：消息的 `local_type`；`messageXml`：消息的基本类型，即 `local_type` 的低 32 位。其他种类省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_type: Option<i64>,
    /// `missingTable`、`missingColumn`：表名，会话的消息表写作 `Msg_*`。其他种类省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub table: Option<String>,
    /// `missingColumn`：列名。其他种类省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<String>,
    /// `localType`、`messageXml`：这些消息的 XML 中出现过的标签名，不含值，按字母排列，最多 64 个。
    /// 没有时省略。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// `localType`、`messageXml`：这些消息的 XML 根元素（`<msg>` 等）上出现过的属性名，不含值，
    /// 按字母排列，最多 64 个。名片这类只有一个带属性的根元素的消息靠它们看出是什么。没有时省略。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attributes: Vec<String>,
    /// `localType`、`messageXml`：这些消息的内容是什么样子，只有类别，不含内容，
    /// 按 [`ContentForm`] 的顺序排列。没有时省略。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forms: Vec<ContentForm>,
    /// `localType`、`messageXml`：内容为文字（`text`）的消息，文字是什么样子，按字母排列，最多 8 种。
    /// 与 `forms` 一样先去掉群消息开头的发送者，再把每个字符换成它的类别（数字为 `9`，ASCII 字母为 `a`，
    /// 其他文字为 `字`，换行为 `↵`，其他空白为空格，竖线和反引号以外的 ASCII 标点照写，其余为 `·`），
    /// 连续相同的只留一个，最长 24 个字符，更长的以 `…` 结尾；不含内容本身。如 `bob_x:3240:0` 写作 `a_a:9:9`。
    /// 没有时省略。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub text_patterns: Vec<String>,
    /// 遇到的次数。`db check` 中，消息类为消息的条数，表和列为缺它的表数，读不出的内容为单元格数；
    /// 读取和导出中为遇到的次数，同一条消息读几次就计几次。
    pub count: u64,
}

/// 未识别项的种类。
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase")]
pub enum UnrecognizedKind {
    /// 不认识的 `local_type`，显示为「其他消息」；内容为空的不算，见 `emptyContent`。
    LocalType,
    /// 内容应当是 XML，却没有字段所在的元素，或者读不出 app 消息的 `<type>`，各字段读作空。
    MessageXml,
    /// 缺少的表。
    MissingTable,
    /// 表中缺少的列。
    MissingColumn,
    /// 消息中以 zstd 帧开头、却解压不出来的内容，按原样的字节读出。
    CompressedContent,
    /// 消息的整数列中存了其他类型的值，读作缺失。
    OddCell,
}

/// 认不出、但不列为未识别项的一种消息（#1712）：它的形状和条数。只在 `db check` 要求了全部（`all`）时列出，
/// 不进报告，读取和导出遇到时也不提示。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct UnreportedItem {
    /// 哪一类。
    pub kind: UnreportedKind,
    /// `emptyContent`：消息的 `local_type`。其他种类省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_type: Option<i64>,
    /// `appType`：app 消息的 `<type>`。其他种类省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_type: Option<i64>,
    /// `appType`：这些消息的 XML 中出现过的标签名，不含值，按字母排列，最多 64 个。没有时省略。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// 消息的条数。
    pub count: u64,
}

/// 不列为未识别项的消息的种类。
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase")]
pub enum UnreportedKind {
    /// `local_type` 不在类型表中、内容为空或只有空白的消息：没有内容可读，看不出它是什么。
    EmptyContent,
    /// `<type>` 不在 app 消息类型表中、种类也判不出来的 app 消息：按链接显示，写它的标题。
    AppType,
}

/// 未识别的消息的内容是什么样子（#1712）：只是类别，不含内容本身。
/// 去掉群消息开头的发送者、解开整段的转义之后判断。
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase")]
pub enum ContentForm {
    /// 内容为空，或者只有空白。
    Empty,
    /// 只有群消息开头的发送者（`<用户名>:`），后面没有内容。
    SenderOnly,
    /// 含有换行和制表符以外的控制字符，像是二进制数据（如 protobuf），不是文字。
    Binary,
    /// 以 `<` 开头的标记，包括不完整、读不出元素的 XML；标签名见 `tags`。
    Markup,
    /// 不以 `<` 开头的文字。
    Text,
}
