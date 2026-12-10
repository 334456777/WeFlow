//! `GET /openapi.json`：命令 API 的 OpenAPI 3.1 描述，与路由一样从命令树和 [`METHODS`] 生成，
//! 所以总与运行中的程序一致。帮助文字与其他回答一样用服务端的语言（#433）。
//! 契约（#399）也在这里生成，测试把它的快照和样本写在 `web/contract/` 里。

use std::any::TypeId;

use clap::builder::StyledStr;
use clap::{Arg, Command, CommandFactory};
use serde_json::{json, Map, Value};

use super::endpoints::{api_args, param_of, Kind};
use super::rules::{Rule, Verb, HIDDEN, METHODS};
use super::{files, in_process, API_VERSION};

/// `zh` 时取中文 `cn`，否则取英文 `en`。
fn pick(zh: bool, en: &str, cn: &str) -> String {
    if zh { cn } else { en }.to_string()
}

/// clap 的帮助文字，去掉首尾的空白；没有时为空。
fn text(s: Option<&StyledStr>) -> String {
    s.map(|s| s.to_string().trim().to_string())
        .unwrap_or_default()
}

fn verb_name(verb: Verb) -> &'static str {
    match verb {
        Verb::Get => "GET",
        Verb::Post => "POST",
        Verb::Put => "PUT",
        Verb::Delete => "DELETE",
    }
}

/// `/openapi.json` 的内容，`zh` 时用中文。
pub(super) fn document(zh: bool) -> Value {
    let mut cmd = crate::cli::Cli::command();
    if zh {
        cmd = crate::i18n::localize_command(cmd);
    }
    cmd.build();
    let mut paths = Map::new();
    fixed_paths(zh, &mut paths);
    let mut tags = vec![json!({
        "name": "server",
        "description": pick(zh, "The server's own endpoints", "服务器自身的接口"),
    })];
    for sub in cmd
        .get_subcommands()
        .filter(|c| c.get_name() != "help" && !HIDDEN.contains(&c.get_name()))
    {
        tags.push(json!({ "name": sub.get_name(), "description": text(sub.get_about()) }));
        walk(sub, &mut vec![sub.get_name().to_string()], zh, &mut paths);
    }
    json!({
        "openapi": "3.1.0",
        "info": {
            "title": "WeFlow",
            "version": env!("WEFLOW_VERSION"),
            "x-weflow-api-version": API_VERSION,
            "description": pick(
                zh,
                "Every `weflow` command over HTTP: the path is the command path, the parameters are its long \
                 option names (or argument names), and the answer is its `--json` document. `GET` and `DELETE` \
                 take parameters in the query string, the other methods in a JSON body; every method but `GET` \
                 reads both, and body keys win, while the body of a `GET` is not read. See \
                 https://github.com/334456777/WeFlow/wiki/命令-API",
                "通过 HTTP 调用每个 `weflow` 命令：路径就是命令路径，参数是命令的长选项名（或参数名），回复是命令的 \
                 `--json` 文档。`GET` 和 `DELETE` 的参数写在查询字符串里，其他方法写在 JSON 请求体里；除 `GET` 外的方法\
                 两处都读，同名时以请求体为准，`GET` 的请求体不读。说明见 \
                 https://github.com/334456777/WeFlow/wiki/命令-API",
            ),
        },
        "tags": tags,
        "security": [{ "bearer": [] }, { "accessToken": [] }],
        "paths": paths,
        "components": components(zh),
    })
}

/// 把 `cmd` 下每个叶子命令的路由加进 `paths`：不带 `/api/` 的路由，以及 `/api/` 下的读取或媒体路由（如果有）。
fn walk(cmd: &Command, path: &mut Vec<String>, zh: bool, paths: &mut Map<String, Value>) {
    let subs: Vec<&Command> = cmd
        .get_subcommands()
        .filter(|c| c.get_name() != "help")
        .collect();
    if subs.is_empty() {
        let name = path.join(" ");
        if let Some((_, rule)) = METHODS.iter().find(|(p, _)| *p == name) {
            let item = path_item(cmd, path, *rule, zh);
            if in_process::COMMANDS.contains(&name.as_str()) {
                paths.insert(
                    format!("/api/{}", path.join("/")),
                    in_process_item(&item, &name, zh),
                );
            }
            if in_process::MEDIA.contains(&name.as_str()) {
                paths.insert(
                    format!("/api/{}", path.join("/")),
                    media_item(cmd, path, zh),
                );
            }
            paths.insert(format!("/{}", path.join("/")), item);
        }
        return;
    }
    for sub in subs {
        path.push(sub.get_name().to_string());
        walk(sub, path, zh, paths);
        path.pop();
    }
}

/// 命令的路径项在 `/api/` 下的对应项：参数和回答相同，去掉只有子进程才做的部分（`std`、`return=file`、作业）。
fn in_process_item(item: &Value, name: &str, zh: bool) -> Value {
    let mut item = item.clone();
    for op in item
        .as_object_mut()
        .into_iter()
        .flat_map(|ops| ops.values_mut())
    {
        if let Some(id) = op["operationId"].as_str().map(|id| format!("api_{id}")) {
            op["operationId"] = id.into();
        }
        let mut note = pick(
            zh,
            "Runs in the server's process on databases it keeps open: much faster than the route without \
             `/api/`, with the same parameters and answer.",
            "在服务进程内执行，数据库保持打开：比不带 `/api/` 的路由快得多，参数和回复相同。",
        );
        if let Some((_, en, cn)) = in_process::IN_PART.iter().find(|(n, ..)| *n == name) {
            note = format!("{note}{}{}", if zh { "" } else { " " }, pick(zh, en, cn));
        }
        op["description"] = match op["description"].as_str() {
            Some(d) => format!("{note}\n\n{d}").into(),
            None => note.into(),
        };
        if let Some(params) = op["parameters"].as_array_mut() {
            // 每个路由都有的参数中，只有 `fields` 适用于 `/api/`
            params.retain(|p| {
                p.get("$ref")
                    .is_none_or(|r| r == "#/components/parameters/fields")
            });
        }
        if let Some(responses) = op["responses"].as_object_mut() {
            responses.remove("202");
        }
    }
    item
}

/// 媒体命令的 `/api/` 路由：带命令除 `out` 以外的参数的 `GET`，回答文件本身。
fn media_item(cmd: &Command, path: &[String], zh: bool) -> Value {
    let mut op = operation(cmd, path, Verb::Get, &Variant::All, false, None, zh);
    if let Some(id) = op["operationId"].as_str().map(|id| format!("api_{id}")) {
        op["operationId"] = id.into();
    }
    if let Some(params) = op["parameters"].as_array_mut() {
        params.retain(|p| p.get("$ref").is_none() && p["name"] != "out");
    }
    op["description"] = pick(
        zh,
        "Runs in the server's process and answers the file itself, for a page to show; counted with the other \
         media requests (`--max-media`), which wait in line for a place. The answer has an `ETag` and may be kept \
         for an hour; ask again with `If-None-Match` to get `304` when it has not changed. `Range: bytes=…` asks \
         for a part (`206`, or `416` past the end). Errors are the command's `--json` document, in the server's \
         language.",
        "在服务进程内执行，直接返回文件本身，供网页显示；计入媒体请求的上限（`--max-media`），超出时排队等待。\
         回复带 `ETag`，可以缓存一小时；带 `If-None-Match` 再次请求时，内容没变就返回 `304`。`Range: bytes=…` \
         只取一部分（`206`；起点超出末尾时 `416`）。出错时返回命令的 `--json` 文档，语言为服务端的语言。",
    )
    .into();
    let content = match path.last().map(String::as_str) {
        Some("voice-data") => json!({ "audio/wav": {} }),
        Some("video-data" | "media") => json!({ "video/mp4": {}, "image/*": {} }),
        _ => json!({ "image/*": {} }),
    };
    let what = match path.last().map(String::as_str) {
        Some("voice-data") => pick(zh, "The voice as WAV", "WAV 格式的语音"),
        Some("video-data") => pick(
            zh,
            "The video as WeChat keeps it; with `thumb=true`, its thumbnail or cover",
            "微信保存的视频；带 `thumb=true` 时为缩略图或封面",
        ),
        Some("media") => pick(
            zh,
            "The image or video of a Moments post, fetched from WeChat's media servers (https only) and decrypted \
             with `key`; kept in the cache after the first time",
            "朋友圈的图片或视频：从微信的媒体服务器取回（只接受 https 地址），用 `key` 解密；第一次之后从缓存读取",
        ),
        _ => pick(zh, "The decrypted image", "解密后的图片"),
    };
    op["responses"] = json!({
        "200": {
            "description": what,
            "headers": {
                "ETag": { "schema": { "type": "string" } },
                "Cache-Control": { "schema": { "type": "string" } },
            },
            "content": content,
        },
        "206": {
            "description": pick(zh, "The part asked for in `Range`", "`Range` 请求的那一部分"),
            "headers": { "Content-Range": { "schema": { "type": "string" } } },
            "content": content,
        },
        "304": { "description": pick(zh, "Unchanged since the `ETag` sent in `If-None-Match`", "自 `If-None-Match` 中的 `ETag` 以来没有变化") },
        "416": { "description": pick(zh, "The range starts past the end of the file", "请求的区间起点超出文件末尾") },
        "4XX": { "$ref": "#/components/responses/Error" },
        "5XX": { "$ref": "#/components/responses/Error" },
    });
    let mut item = Map::new();
    item.insert("get".into(), op);
    Value::Object(item)
}

/// 方法取决于某个参数的命令，一个操作（operation）覆盖的情形。
#[derive(Clone)]
enum Variant {
    /// 命令只有一种方法。
    All,
    /// 没有给这个参数。
    Without(&'static str),
    /// 给了这个参数。
    With(&'static str),
}

/// 命令的路径项：每种方法一个操作。
fn path_item(cmd: &Command, path: &[String], rule: Rule, zh: bool) -> Value {
    let (variants, note) = match rule {
        Rule::Fixed(v) => (vec![(v, Variant::All)], None),
        Rule::Arg { arg, without, with } => (
            vec![(without, Variant::Without(arg)), (with, Variant::With(arg))],
            Some(pick(
                zh,
                &format!(
                    "{} when `{arg}` is given, {} otherwise.",
                    verb_name(with),
                    verb_name(without)
                ),
                &format!(
                    "给出 `{arg}` 时用 {}，否则用 {}。",
                    verb_name(with),
                    verb_name(without)
                ),
            )),
        ),
    };
    let many = variants.len() > 1;
    let mut item = Map::new();
    for (verb, variant) in variants {
        item.insert(
            verb_name(verb).to_ascii_lowercase(),
            operation(cmd, path, verb, &variant, many, note.as_deref(), zh),
        );
    }
    Value::Object(item)
}

/// 命令用 `verb` 方法时的操作：参数（`POST`、`PUT` 写在 JSON 请求体里，其他方法写在查询字符串里）、摘要、说明和回答；
/// `variant` 说明这个操作覆盖哪种情形，`many` 表示命令有不止一种方法，`note` 加在说明的末尾。
fn operation(
    cmd: &Command,
    path: &[String],
    verb: Verb,
    variant: &Variant,
    many: bool,
    note: Option<&str>,
    zh: bool,
) -> Value {
    let name = path.join(" ");
    let in_body = matches!(verb, Verb::Post | Verb::Put);
    let mut parameters = Vec::new();
    let mut properties = Map::new();
    let mut required = Vec::new();
    for arg in api_args(cmd) {
        let param = param_of(arg);
        let mut schema = schema_of(arg, param.kind);
        let mut needed = arg.is_required_set();
        match variant {
            Variant::Without(a) if param.name == *a => continue,
            Variant::With(a) if param.name == *a => needed = true,
            _ => {}
        }
        let help = text(arg.get_long_help().or(arg.get_help()));
        if in_body {
            if !help.is_empty() {
                schema["description"] = help.into();
            }
            if needed {
                required.push(param.name.clone());
            }
            properties.insert(param.name, schema);
        } else {
            let mut p = json!({ "name": param.name, "in": "query", "schema": schema });
            if needed {
                p["required"] = true.into();
            }
            if !help.is_empty() {
                p["description"] = help.into();
            }
            parameters.push(p);
        }
    }
    let file = files::file_command(&name).is_some();
    for common in ["std", "fields", "Prefer"] {
        parameters.push(json!({ "$ref": format!("#/components/parameters/{common}") }));
    }
    if file {
        parameters.push(json!({ "$ref": "#/components/parameters/return" }));
    }

    let mut id = name.replace([' ', '-'], "_");
    if many {
        id = format!("{id}_{}", verb_name(verb).to_ascii_lowercase());
    }
    let mut op = json!({
        "operationId": id,
        "tags": [path[0]],
        "summary": text(cmd.get_about()),
        "x-weflow-command": name,
        "parameters": parameters,
        "responses": command_responses(&name, file, zh),
    });
    let description: Vec<String> = [text(cmd.get_long_about())]
        .into_iter()
        .chain(note.map(str::to_string))
        .filter(|s| !s.is_empty())
        .collect();
    if !description.is_empty() {
        op["description"] = description.join("\n\n").into();
    }
    if in_body && !properties.is_empty() {
        let mut schema = json!({
            "type": "object",
            "properties": properties,
            "additionalProperties": false,
        });
        if !required.is_empty() {
            schema["required"] = json!(required);
        }
        op["requestBody"] = json!({
            "required": !required.is_empty(),
            "content": { "application/json": { "schema": schema } },
        });
    }
    op
}

/// 参数的一个值的 schema，按它的值解析器确定。
fn value_schema(arg: &Arg) -> Value {
    let id = arg.get_value_parser().type_id();
    let is = |types: &[TypeId]| types.iter().any(|t| id == *t);
    let integers = [
        TypeId::of::<i8>(),
        TypeId::of::<i16>(),
        TypeId::of::<i32>(),
        TypeId::of::<i64>(),
        TypeId::of::<isize>(),
        TypeId::of::<u8>(),
        TypeId::of::<u16>(),
        TypeId::of::<u32>(),
        TypeId::of::<u64>(),
        TypeId::of::<usize>(),
    ];
    let ty = if is(&integers) {
        "integer"
    } else if is(&[TypeId::of::<f32>(), TypeId::of::<f64>()]) {
        "number"
    } else if is(&[TypeId::of::<bool>()]) {
        "boolean"
    } else {
        "string"
    };
    let values: Vec<String> = arg
        .get_possible_values()
        .into_iter()
        .filter(|v| !v.is_hide_set())
        .map(|v| v.get_name().to_string())
        .collect();
    if ty == "string" && !values.is_empty() {
        return json!({ "type": "string", "enum": values });
    }
    json!({ "type": ty })
}

/// 参数的 schema：开关是布尔值，接受多个值的参数是数组；单值参数带上它的默认值。
fn schema_of(arg: &Arg, kind: Kind) -> Value {
    let mut schema = match kind {
        Kind::Flag => json!({ "type": "boolean" }),
        Kind::Single => value_schema(arg),
        Kind::Multi | Kind::MultiOrBare => json!({ "type": "array", "items": value_schema(arg) }),
    };
    if kind == Kind::Single {
        if let Some(default) = arg.get_default_values().first() {
            let default = default.to_string_lossy();
            schema["default"] = match schema["type"].as_str() {
                Some("string") => Value::from(default.as_ref()),
                _ => serde_json::from_str(&default).unwrap_or_else(|_| default.as_ref().into()),
            };
        }
    }
    schema
}

/// 命令的回答：`200` 的 `--json` 文档（`file` 时还可以是 `multipart/form-data`）、`202` 的作业和错误。
fn command_responses(name: &str, file: bool, zh: bool) -> Value {
    // 契约（#399）描述了的命令，`data` 的内容按契约写
    let schema = match contract(zh).data.get(name) {
        Some(data) => {
            json!({ "oneOf": [success_of(data.clone()), { "$ref": "#/components/schemas/Failure" }] })
        }
        None => json!({ "$ref": "#/components/schemas/Result" }),
    };
    let mut ok = json!({
        "description": pick(
            zh,
            "The command's `--json` document (`std` asks for other shapes)",
            "命令的 `--json` 文档（`std` 可以要求其他形式）",
        ),
        "headers": { "X-WeFlow-Exit-Code": { "$ref": "#/components/headers/ExitCode" } },
        "content": { "application/json": { "schema": schema } },
    });
    if file {
        ok["content"]["multipart/form-data"] = json!({
            "schema": { "$ref": "#/components/schemas/FileResult" },
            "encoding": { "result": { "contentType": "application/json" } },
        });
    }
    json!({
        "200": ok,
        "202": { "$ref": "#/components/responses/Accepted" },
        "4XX": { "$ref": "#/components/responses/Error" },
        "5XX": { "$ref": "#/components/responses/Error" },
    })
}

/// 契约（#399）：契约描述的命令的 `data` 是什么，以及这些 schema 引用的、放进 `components/schemas` 的类型。
/// 类型就是 `weflow_core::contract` 中的类型，命令也用它们回答。
pub(super) struct Contract {
    /// 命令名到它的 `data` 的 schema。
    pub data: std::collections::BTreeMap<&'static str, Value>,
    /// 这些 schema 引用的类型，按名字排列。
    pub schemas: Map<String, Value>,
}

/// 契约，每种语言第一次用到时生成；`zh` 时 `data` 和 `Row` 的说明用中文。
pub(super) fn contract(zh: bool) -> &'static Contract {
    static CONTRACT: [std::sync::OnceLock<Contract>; 2] =
        [std::sync::OnceLock::new(), std::sync::OnceLock::new()];
    CONTRACT[usize::from(zh)].get_or_init(|| {
        use schemars::generate::SchemaSettings;
        use weflow_core::contract::{
            AnnualReport, BizMessages, CacheUsage, ChatStatus, Contact, DbAccounts, DbCandidates, DbConnection, DualReport, ExportStats, Footprint, ContactRank, ExcludeCandidate, GroupChat, GroupHours, GroupMedia, GroupMembers, GroupRank, ImageInfo, InsightCleared, InsightLookup, InsightMarked, InsightRecords, InsightReply, InsightScan, InsightTodayStat,
            MemberAnalytics, ModelList, MemberMessages, MessageLookup, MessageRow, OverallStatistics, ParsedMessage, PayRecords, ProfileSummary, ReportYears,
            ResourcePage, SearchHit, Session, SnsStats, SnsTimeline, SnsUsers, TransferNames, UserPosts,
            SessionDateCounts, SessionDates, SessionDetail, SessionFacts, SessionTables, TabCounts,
            TimeDistribution,
        };
        let mut generator = SchemaSettings::draft2020_12()
            .for_serialize()
            .with(|s| s.definitions_path = "/components/schemas".into())
            .into_generator();
        let of = |schema: schemars::Schema| schema.to_value();
        let rows = json!({ "type": "array", "items": { "$ref": "#/components/schemas/Row" } });
        let parsed_or = |description: String, parsed: Value, raw: Value| {
            json!({ "description": description, "anyOf": [parsed, raw] })
        };
        let mut data = std::collections::BTreeMap::new();
        data.insert("chat sessions", of(generator.subschema_for::<Vec<Session>>()));
        let messages = of(generator.subschema_for::<Vec<ParsedMessage>>());
        let message_rows = of(generator.subschema_for::<Vec<MessageRow>>());
        data.insert(
            "chat messages",
            parsed_or(
                pick(
                    zh,
                    "With `parsed=true`, the messages as the chat window shows them; else as WeChat keeps them, \
                     each with its `_cursor`",
                    "带 `parsed=true` 时为聊天窗口显示的消息；否则为微信保存的原样，每条带 `_cursor`",
                ),
                messages.clone(),
                message_rows,
            ),
        );
        data.insert(
            "chat search",
            parsed_or(
                pick(
                    zh,
                    "With `parsed=true`, the hits, each with its `_session_id`, as the chat window shows them; \
                     else as WeChat keeps them, each with its `_cursor`",
                    "搜到的消息，每条带 `_session_id`：带 `parsed=true` 时为聊天窗口显示的样子；\
                     否则为微信保存的原样，每条带 `_cursor`",
                ),
                messages,
                of(generator.subschema_for::<Vec<SearchHit>>()),
            ),
        );
        data.insert(
            "chat message",
            json!({
                "description": pick(
                    zh,
                    "With `parsed=true`, the message as the chat window shows it; else its row and the message as \
                     the query commands list it",
                    "带 `parsed=true` 时为聊天窗口显示的这条消息；否则为微信保存的这条消息，以及查询命令列出它时的样子",
                ),
                "anyOf": [
                    of(generator.subschema_for::<ParsedMessage>()),
                    of(generator.subschema_for::<MessageLookup>()),
                ],
            }),
        );
        let contacts = of(generator.subschema_for::<Vec<Contact>>());
        data.insert(
            "chat contacts",
            json!({
                "description": pick(
                    zh,
                    "With `parsed=true`, the contacts sorted and classified; else the rows of WeChat's table",
                    "带 `parsed=true` 时为排好序、分好类的联系人；否则为微信的联系人表中的行",
                ),
                "anyOf": [contacts, rows],
            }),
        );
        data.insert("chat resources", of(generator.subschema_for::<ResourcePage>()));
        // 以请求的 ID 为键的对象
        let by_id = |value: Value, what: String| {
            json!({ "type": "object", "description": what, "additionalProperties": value })
        };
        data.insert(
            "chat statuses",
            by_id(
                of(generator.subschema_for::<ChatStatus>()),
                pick(
                    zh,
                    "Each conversation asked for, with whether it is folded, muted and pinned",
                    "请求的每个会话，以及它是否折叠、免打扰和置顶",
                ),
            ),
        );
        data.insert(
            "chat counts",
            by_id(
                json!({ "type": "integer" }),
                pick(
                    zh,
                    "Each conversation asked for, with how many messages it has",
                    "请求的每个会话，以及它有多少条消息",
                ),
            ),
        );
        data.insert("chat tab-counts", of(generator.subschema_for::<TabCounts>()));
        data.insert("chat dates", of(generator.subschema_for::<SessionDates>()));
        data.insert("chat date-counts", of(generator.subschema_for::<SessionDateCounts>()));
        data.insert(
            "chat detail",
            json!({
                "description": pick(
                    zh,
                    "The conversation's details; with `fast`, only its facts; with `extra`, only where its messages \
                     are kept",
                    "会话的详情；带 `fast` 时只有对方是谁、有多少条消息；带 `extra` 时只有消息存放在哪里",
                ),
                "anyOf": [
                    of(generator.subschema_for::<SessionDetail>()),
                    of(generator.subschema_for::<SessionFacts>()),
                    of(generator.subschema_for::<SessionTables>()),
                ],
            }),
        );
        data.insert("chat image-info", of(generator.subschema_for::<ImageInfo>()));
        data.insert("group list", of(generator.subschema_for::<Vec<GroupChat>>()));
        data.insert("group members", of(generator.subschema_for::<GroupMembers>()));
        data.insert("group ranking", of(generator.subschema_for::<Vec<GroupRank>>()));
        data.insert("group hours", of(generator.subschema_for::<GroupHours>()));
        data.insert("group media", of(generator.subschema_for::<GroupMedia>()));
        data.insert("group member", of(generator.subschema_for::<MemberAnalytics>()));
        data.insert("group member-messages", of(generator.subschema_for::<MemberMessages>()));
        data.insert("analytics overall", of(generator.subschema_for::<OverallStatistics>()));
        data.insert("analytics rankings", of(generator.subschema_for::<Vec<ContactRank>>()));
        data.insert("analytics time", of(generator.subschema_for::<TimeDistribution>()));
        data.insert(
            "analytics excluded",
            json!({
                "description": pick(
                    zh,
                    "The usernames left out of the analytics, as saved",
                    "统计时排除的用户名，即保存的排除列表",
                ),
                "type": "array",
                "items": { "type": "string" },
            }),
        );
        data.insert(
            "analytics exclude-candidates",
            of(generator.subschema_for::<Vec<ExcludeCandidate>>()),
        );
        data.insert("sns timeline", of(generator.subschema_for::<SnsTimeline>()));
        data.insert("sns users", of(generator.subschema_for::<SnsUsers>()));
        data.insert("sns stats", of(generator.subschema_for::<SnsStats>()));
        data.insert(
            "sns post-counts",
            json!({
                "description": pick(
                    zh,
                    "How many posts each poster has, by username; with `user`, that one's",
                    "每个发过朋友圈的人有多少条动态，以用户名为键；带 `user` 时为这一个人的",
                ),
                "anyOf": [
                    by_id(
                        json!({ "type": "integer" }),
                        pick(
                            zh,
                            "Each poster, with how many posts they have",
                            "每个发过朋友圈的人，以及发过多少条动态",
                        ),
                    ),
                    of(generator.subschema_for::<UserPosts>()),
                ],
            }),
        );
        data.insert("report annual years", of(generator.subschema_for::<ReportYears>()));
        data.insert("report annual generate", of(generator.subschema_for::<AnnualReport>()));
        data.insert("report dual generate", of(generator.subschema_for::<DualReport>()));
        data.insert(
            "biz accounts",
            json!({
                "type": "object",
                "description": pick(
                    zh,
                    "The official accounts followed: the rows of WeChat's contact table, each with `lastTime`, the \
                     time of its conversation's last message (null without one)",
                    "关注的公众号：微信的联系人表中的行，每行带 `lastTime`，即它的会话中最后一条消息的时间（没有消息时为 null）",
                ),
                "required": ["accounts"],
                "properties": { "accounts": rows },
            }),
        );
        data.insert("biz messages", of(generator.subschema_for::<BizMessages>()));
        data.insert("biz pay-records", of(generator.subschema_for::<PayRecords>()));
        data.insert("config profiles", of(generator.subschema_for::<Vec<ProfileSummary>>()));
        data.insert("cache list", of(generator.subschema_for::<Vec<CacheUsage>>()));
        // `cache clear`、`cache clear-account` 和 `insight clear` 的回答
        let removed = pick(
            zh,
            "What was removed; with `dry-run`, what would be",
            "删除了什么；带 `dry-run` 时为将要删除什么",
        );
        {
            use weflow_core::contract::{
                AccountCleared, CacheCleared, Cancelled, ConfigWritten, LangSaved, RemovalPlan,
            };
            let plan = of(generator.subschema_for::<RemovalPlan>());
            let cancelled = of(generator.subschema_for::<Cancelled>());
            data.insert(
                "cache clear",
                json!({
                    "description": removed,
                    "anyOf": [of(generator.subschema_for::<CacheCleared>()), plan, cancelled],
                }),
            );
            data.insert(
                "cache clear-account",
                json!({
                    "description": removed,
                    "anyOf": [of(generator.subschema_for::<AccountCleared>()), plan, cancelled],
                }),
            );
            for command in ["config set", "config unset", "config clear"] {
                data.insert(command, of(generator.subschema_for::<ConfigWritten>()));
            }
            data.insert(
                "config remove-profile",
                json!({
                    "description": pick(
                        zh,
                        "The config file the profile was removed from; `cancelled` when it was not confirmed",
                        "删除了档案的配置文件；没有确认时为 `cancelled`",
                    ),
                    "anyOf": [of(generator.subschema_for::<ConfigWritten>()), cancelled],
                }),
            );
            data.insert("config list", of(generator.subschema_for::<weflow_core::config::ConfigStore>()));
            data.insert(
                "config path",
                json!({
                    "description": pick(zh, "Where the config file is", "配置文件的路径"),
                    "type": "string",
                }),
            );
            data.insert("lang", of(generator.subschema_for::<LangSaved>()));
            use weflow_core::contract::{
                BackupCreated, BackupRestored, ExportWritten, GroupExported, SnsExported,
            };
            for command in ["export sessions", "export contacts", "export footprint"] {
                data.insert(command, of(generator.subschema_for::<ExportWritten>()));
            }
            for command in ["group export-members", "group export-member-messages"] {
                data.insert(command, of(generator.subschema_for::<GroupExported>()));
            }
            data.insert("sns export", of(generator.subschema_for::<SnsExported>()));
            use weflow_core::contract::{MediaExport, MessagesBundle, MessagesExported};
            data.insert(
                "export messages",
                json!({
                    "description": pick(
                        zh,
                        "The file written; with several formats or `zip`, the folder or zip and each format's file",
                        "写出的文件；给了几种格式或 `zip` 时，为文件夹或 zip，以及每种格式的文件",
                    ),
                    "anyOf": [
                        of(generator.subschema_for::<MessagesExported>()),
                        of(generator.subschema_for::<MessagesBundle>()),
                    ],
                }),
            );
            data.insert("export media", of(generator.subschema_for::<MediaExport>()));
            use weflow_core::contract::{AutoDownloadStatus, AutoDownloadStopped, VideoMd5};
            use weflow_core::services::{ImageBatch, ImageResult};
            for command in ["image decrypt", "image resolve-cache"] {
                data.insert(command, of(generator.subschema_for::<ImageResult>()));
            }
            data.insert("image resolve-batch", of(generator.subschema_for::<ImageBatch>()));
            data.insert(
                "image auto-download start",
                of(generator.subschema_for::<AutoDownloadStopped>()),
            );
            data.insert(
                "image auto-download status",
                of(generator.subschema_for::<AutoDownloadStatus>()),
            );
            data.insert(
                "video info",
                of(generator.subschema_for::<weflow_core::video::VideoInfo>()),
            );
            data.insert("video parse-md5", of(generator.subschema_for::<VideoMd5>()));
            use weflow_core::contract::{
                WebChosen, WebInfo, WebInstalled, WebPruned, WebPublished, WebUpdated,
            };
            data.insert("web info", of(generator.subschema_for::<WebInfo>()));
            data.insert(
                "web list",
                json!({
                    "description": pick(
                        zh,
                        "The versions downloaded; with `remote`, the ones published",
                        "已下载的版本；带 `remote` 时为已发布的版本",
                    ),
                    "anyOf": [
                        of(generator.subschema_for::<Vec<WebInstalled>>()),
                        of(generator.subschema_for::<Vec<WebPublished>>()),
                    ],
                }),
            );
            data.insert("web install", of(generator.subschema_for::<WebInstalled>()));
            data.insert("web use", of(generator.subschema_for::<WebChosen>()));
            data.insert("web update", of(generator.subschema_for::<WebUpdated>()));
            data.insert("web prune", of(generator.subschema_for::<WebPruned>()));
            use weflow_core::contract::{
                DbCheck, DbKey, DbScan, ImageKeys, ImageMemKey, UnrecognizedSummary,
                WeChatProcesses,
            };
            data.insert("db check", of(generator.subschema_for::<DbCheck>()));
            data.insert("db scan", of(generator.subschema_for::<DbScan>()));
            data.insert(
                "db unrecognized",
                of(generator.subschema_for::<UnrecognizedSummary>()),
            );
            data.insert("key db", of(generator.subschema_for::<DbKey>()));
            data.insert("key image", of(generator.subschema_for::<ImageKeys>()));
            data.insert(
                "key image-mem",
                of(generator.subschema_for::<ImageMemKey>()),
            );
            data.insert(
                "key processes",
                of(generator.subschema_for::<WeChatProcesses>()),
            );
            use weflow_core::contract::{
                ChatImages, EmojisDownloaded, GroupHint, MediaStream, MediaWritten,
                SnsMediaFetched, VoiceCache, VoiceData, VoiceMessages, VoicesPrepared,
            };
            data.insert("chat images", of(generator.subschema_for::<ChatImages>()));
            data.insert("chat voice-messages", of(generator.subschema_for::<VoiceMessages>()));
            data.insert("chat media-stream", of(generator.subschema_for::<MediaStream>()));
            data.insert("chat voice-cache", of(generator.subschema_for::<VoiceCache>()));
            data.insert("chat voice-preload", of(generator.subschema_for::<VoicesPrepared>()));
            data.insert("chat emoji", of(generator.subschema_for::<EmojisDownloaded>()));
            data.insert("chat group-hint", of(generator.subschema_for::<GroupHint>()));
            // 媒体命令不带 `/api/` 的路由；`/api/` 的路由直接回答文件本身
            for command in ["chat image-data", "chat video-data"] {
                data.insert(command, of(generator.subschema_for::<MediaWritten>()));
            }
            data.insert(
                "chat voice-data",
                json!({
                    "description": pick(
                        zh,
                        "The WAV written to `out`; without it, the WAV in base64",
                        "写到 `out` 的 WAV；没有 `out` 时为 base64 编码的 WAV",
                    ),
                    "anyOf": [
                        of(generator.subschema_for::<MediaWritten>()),
                        of(generator.subschema_for::<VoiceData>()),
                    ],
                }),
            );
            data.insert("sns media", of(generator.subschema_for::<SnsMediaFetched>()));
            use weflow_core::contract::{SnsEmojiSaved, SnsImageDownload, SnsResourceProbe};
            data.insert("sns debug-resource", of(generator.subschema_for::<SnsResourceProbe>()));
            data.insert("sns download-emoji", of(generator.subschema_for::<SnsEmojiSaved>()));
            data.insert("sns download-image", of(generator.subschema_for::<SnsImageDownload>()));
            data.insert("backup create", of(generator.subschema_for::<BackupCreated>()));
            data.insert(
                "backup inspect",
                of(generator.subschema_for::<weflow_core::backup::BackupManifest>()),
            );
            data.insert("backup restore", of(generator.subschema_for::<BackupRestored>()));
        }
        data.insert("db detect", of(generator.subschema_for::<DbCandidates>()));
        data.insert("db wxid", of(generator.subschema_for::<DbAccounts>()));
        data.insert("db test", of(generator.subschema_for::<DbConnection>()));
        data.insert("insight footprint", of(generator.subschema_for::<Footprint>()));
        data.insert("chat export-stats", of(generator.subschema_for::<ExportStats>()));
        data.insert("chat transfer-names", of(generator.subschema_for::<TransferNames>()));
        data.insert("insight get", of(generator.subschema_for::<InsightLookup>()));
        data.insert("insight records", of(generator.subschema_for::<InsightRecords>()));
        data.insert("insight today-stats", of(generator.subschema_for::<Vec<InsightTodayStat>>()));
        data.insert("insight mark-read", of(generator.subschema_for::<InsightMarked>()));
        data.insert(
            "insight clear",
            json!({
                "description": removed,
                "anyOf": [
                    of(generator.subschema_for::<InsightCleared>()),
                    of(generator.subschema_for::<weflow_core::contract::InsightClearPlan>()),
                    of(generator.subschema_for::<weflow_core::contract::Cancelled>()),
                ],
            }),
        );
        data.insert("insight scan", of(generator.subschema_for::<InsightScan>()));
        data.insert("insight models", of(generator.subschema_for::<ModelList>()));
        for command in ["insight test", "insight trigger", "insight footprint-summary"] {
            data.insert(command, of(generator.subschema_for::<InsightReply>()));
        }
        // 服务自己的路由和 Failure 引用的类型
        generator.subschema_for::<super::jobs::JobView>();
        generator.subschema_for::<super::jobs::ProgressView>();
        generator.subschema_for::<weflow_core::error::ErrorPayload>();
        let mut schemas = generator.take_definitions(true);
        for schema in schemas.values_mut() {
            left_out_not_null(schema);
        }
        schemas.insert(
            "Row".into(),
            json!({
                "type": "object",
                "description": pick(
                    zh,
                    "A row of one of WeChat's tables, with its columns; not described further, as WeChat decides them",
                    "微信的某张表中的一行，带它的各列；列由微信决定，这里不再细述",
                ),
            }),
        );
        Contract { data, schemas }
    })
}

/// 契约中的可选字段没有值时不写出（`skip_serializing_if`），而不是写成 `null`；
/// schemars 仍会为它的 `Option` 写上 `null`，这里把它去掉。
fn left_out_not_null(schema: &mut Value) {
    let required: Vec<String> = schema["required"]
        .as_array()
        .map(|r| {
            r.iter()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    let Some(properties) = schema.get_mut("properties").and_then(Value::as_object_mut) else {
        return;
    };
    for (name, property) in properties.iter_mut() {
        if required.contains(name) {
            continue;
        }
        if let Some(kinds) = property.get_mut("type").and_then(Value::as_array_mut) {
            kinds.retain(|k| k != "null");
            if let [one] = kinds.as_slice() {
                property["type"] = one.clone();
            }
        }
        if let Some(any) = property.get_mut("anyOf").and_then(Value::as_array_mut) {
            any.retain(|s| s != &json!({ "type": "null" }));
            if let [one] = any.as_slice() {
                let one = one.clone();
                if let Some(object) = property.as_object_mut() {
                    object.remove("anyOf");
                    for (k, v) in one.as_object().into_iter().flatten() {
                        object.insert(k.clone(), v.clone());
                    }
                }
            }
        }
    }
}

/// 只含契约的文档（#399），即 `web/contract/openapi.json` 为网页的类型保存的内容：
/// 契约描述的每条命令的路由（有 `/api/` 路由的写 `/api/` 路由）、`/jobs/{id}` 和它们的类型。
/// 其中没有帮助文字，也没有与构建相关的内容，所以只随契约变化；契约用中文的说明，与契约类型的文档注释相同。
#[cfg(test)]
fn contract_document() -> Value {
    let c = contract(true);
    let mut paths = Map::new();
    for (name, data) in &c.data {
        let path = name.replace(' ', "/");
        let route = if in_process::COMMANDS.contains(name) {
            format!("/api/{path}")
        } else {
            format!("/{path}")
        };
        paths.insert(
            route,
            json!({ "get": {
                "operationId": format!("api_{}", name.replace([' ', '-'], "_")),
                "x-weflow-command": name,
                "responses": {
                    "200": { "description": "Its `--json` document", "content": json_content(success_of(data.clone())) },
                    "default": {
                        "description": "A failure",
                        "content": json_content(json!({ "$ref": "#/components/schemas/Failure" })),
                    },
                },
            } }),
        );
    }
    paths.insert(
        "/jobs/{id}".into(),
        json!({ "get": {
            "operationId": "job",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string" } }],
            "responses": {
                "200": { "description": "The job", "content": json_content(success_of(json!({ "$ref": "#/components/schemas/Job" }))) },
            },
        } }),
    );
    let mut schemas = c.schemas.clone();
    schemas.insert(
        "Failure".into(),
        components(true)["schemas"]["Failure"].clone(),
    );
    json!({
        "openapi": "3.1.0",
        "info": {
            "title": "WeFlow command API contract",
            "version": API_VERSION,
            "description": "The types of the answers of the command API that the WeFlow WebUI reads (#399); `/openapi.json` of `weflow serve` describes every route. Generated by a test of weflow-cli, see the wiki's command API page.",
        },
        "paths": paths,
        "components": { "schemas": schemas },
    })
}

fn json_content(schema: Value) -> Value {
    json!({ "application/json": { "schema": schema } })
}

/// `data` 的 schema 为 `data` 的成功回答。
fn success_of(data: Value) -> Value {
    json!({
        "type": "object",
        "required": ["success", "data"],
        "properties": { "success": { "const": true }, "data": data },
    })
}

/// 服务自己的路由：`/health`、`/health/events`、`/openapi.json`、`/jobs` 及其下的路由和 `/api/push/messages`。
fn fixed_paths(zh: bool, paths: &mut Map<String, Value>) {
    let error = json!({ "$ref": "#/components/responses/Error" });
    let job = json!({ "$ref": "#/components/schemas/Job" });
    let job_id = json!({
        "name": "id",
        "in": "path",
        "required": true,
        "schema": { "type": "string" },
    });
    paths.insert(
        "/health".into(),
        json!({ "get": {
            "operationId": "health",
            "tags": ["server"],
            "summary": pick(zh, "Whether the server is up, and its versions", "服务器是否在运行，以及版本号"),
            "security": [],
            "responses": {
                "200": {
                    "description": pick(zh, "The server is up", "服务器在运行"),
                    "content": json_content(json!({
                        "type": "object",
                        "required": ["status", "apiVersion", "version"],
                        "properties": {
                            "status": { "const": "ok" },
                            "apiVersion": {
                                "type": "string",
                                "description": pick(
                                    zh,
                                    "Version of the API's rules; raised only by changes that break clients",
                                    "API 规则的版本；只有会让现有客户端出错的改动才会提升",
                                ),
                            },
                            "version": {
                                "type": "string",
                                "description": pick(zh, "Version of weflow", "weflow 的版本"),
                            },
                            "data": {
                                "type": "string",
                                "description": pick(
                                    zh,
                                    "Changes with each start of the server and with its configuration (so with the account); records read before it changed may be another account's",
                                    "每次启动服务器、配置改变（包括切换账号）时都会变化；变化之前读到的记录可能属于另一个账号",
                                ),
                            },
                            "lang": {
                                "type": "string",
                                "enum": ["zh", "en"],
                                "description": pick(
                                    zh,
                                    "The language of the server's answers, which the WebUI shows itself in too",
                                    "服务端回复所用的语言，WebUI 也按它显示",
                                ),
                            },
                            "platform": {
                                "type": "string",
                                "enum": ["windows", "macos", "linux"],
                                "description": pick(
                                    zh,
                                    "The system of the server's computer, as the WebUI names it too",
                                    "服务端所在计算机的系统，WebUI 也按它区分平台",
                                ),
                            },
                            "limits": {
                                "type": "object",
                                "description": pick(
                                    zh,
                                    "What may run at once: --max-tasks, --max-reads, --max-media",
                                    "可同时运行的数量：--max-tasks、--max-reads、--max-media",
                                ),
                                "properties": {
                                    "maxTasks": { "type": "integer" },
                                    "maxReads": { "type": "integer" },
                                    "maxMedia": { "type": "integer" },
                                },
                            },
                            "insight": {
                                "type": "boolean",
                                "description": pick(zh, "Whether the insight engine runs beside (--insight)", "是否同时运行灵感引擎（--insight）"),
                            },
                        },
                    })),
                },
                "4XX": error,
            },
        }}),
    );
    paths.insert(
        "/health/events".into(),
        json!({ "get": {
            "operationId": "health_events",
            "tags": ["server"],
            "summary": pick(zh, "The server's state as a stream: hello, then a heartbeat every 15 s", "以事件流提供服务器状态：先发 hello，之后每 15 秒一次心跳"),
            "description": pick(
                zh,
                "Server-sent events. `hello` carries what `/health` answers; `heartbeat` carries `{\"data\": …}`; `bye` ends the stream when the server is asked to stop (Ctrl+C, SIGTERM, SIGHUP, a closed console window, Windows logging off or shutting down). No event for 37.5 s means the connection is dead.",
                "服务器发送事件（SSE）。`hello` 的数据就是 `/health` 的响应；`heartbeat` 的数据为 `{\"data\": …}`；服务端被要求停止时（Ctrl+C、SIGTERM、SIGHUP、关闭控制台窗口、Windows 注销或关机），以 `bye` 结束这条流。37.5 秒收不到任何事件，说明连接已经断开。",
            ),
            "security": [],
            "responses": {
                "200": {
                    "description": pick(zh, "The event stream", "事件流"),
                    "content": { "text/event-stream": { "schema": { "type": "string" } } },
                },
                "4XX": error,
            },
        }}),
    );
    paths.insert(
        "/openapi.json".into(),
        json!({ "get": {
            "operationId": "openapi",
            "tags": ["server"],
            "summary": pick(zh, "This description", "本描述文档"),
            "responses": {
                "200": {
                    "description": pick(zh, "An OpenAPI 3.1 document", "OpenAPI 3.1 文档"),
                    "content": json_content(json!({ "type": "object" })),
                },
                "4XX": error,
            },
        }}),
    );
    paths.insert(
        "/jobs".into(),
        json!({ "get": {
            "operationId": "jobs_list",
            "tags": ["server"],
            "summary": pick(
                zh,
                "Jobs started with `Prefer: respond-async`, oldest first",
                "用 `Prefer: respond-async` 启动的作业，按时间先后排列",
            ),
            "responses": {
                "200": {
                    "description": pick(zh, "The jobs, without their results", "作业列表，不含结果"),
                    "content": json_content(success_of(json!({ "type": "array", "items": job }))),
                },
                "4XX": error,
            },
        }}),
    );
    paths.insert(
        "/jobs/events".into(),
        json!({ "get": {
            "operationId": "jobs_all_events",
            "tags": ["server"],
            "summary": pick(
                zh,
                "The progress of every job as server-sent events",
                "以服务器发送事件（SSE）推送所有作业的进度",
            ),
            "description": pick(
                zh,
                "First a `progress` event for each running job, with its last progress, then each new `progress` \
                 event of any job, and `finished` when a job finishes. `progress` carries a `JobProgressEvent`; \
                 `finished` carries the job as `GET /jobs` lists it, without its result. Events have no id: a \
                 client that connects again gets the progress of the running jobs again, and reads `GET /jobs` for \
                 the jobs that finished meanwhile. While it is quiet a `heartbeat`, with empty data, every 15 s; \
                 `bye` ends the stream when the server is asked to stop.",
                "先为每个运行中的作业发送一个 `progress` 事件，带它最后的进度，之后是任何作业的每个新进度，作业结束时发送 \
                 `finished`。`progress` 的数据是 `JobProgressEvent`；`finished` 的数据是 `GET /jobs` 列出的作业，不含结果。\
                 事件不带 id：重新连接的客户端会再次收到运行中作业的进度，期间结束的作业从 `GET /jobs` 读取。没有事件时每 \
                 15 秒一次数据为空的 `heartbeat`；服务端被要求停止时，以 `bye` 结束这条流。",
            ),
            "responses": {
                "200": {
                    "description": pick(
                        zh,
                        "Events named `progress`, `finished`, `heartbeat` and `bye`",
                        "事件名为 `progress`、`finished`、`heartbeat` 和 `bye`",
                    ),
                    "content": { "text/event-stream": { "schema": { "type": "string" } } },
                },
                "4XX": error,
            },
        }}),
    );
    paths.insert(
        "/jobs/{id}".into(),
        json!({
            "parameters": [job_id],
            "get": {
                "operationId": "jobs_get",
                "tags": ["server"],
                "summary": pick(zh, "A job, with its result once it has finished", "一个作业，结束后带上结果"),
                "responses": {
                    "200": {
                        "description": pick(zh, "The job", "作业"),
                        "content": json_content(success_of(job.clone())),
                    },
                    "4XX": error,
                },
            },
            "delete": {
                "operationId": "jobs_delete",
                "tags": ["server"],
                "summary": pick(
                    zh,
                    "Cancels a queued or running job, or forgets a finished one",
                    "取消排队中或运行中的作业，或删除已结束的作业",
                ),
                "responses": {
                    "200": {
                        "description": pick(zh, "The job as it ended", "作业结束时的状态"),
                        "content": json_content(success_of(job)),
                    },
                    "4XX": error,
                },
            },
        }),
    );
    paths.insert(
        "/jobs/{id}/events".into(),
        json!({ "get": {
            "operationId": "jobs_events",
            "tags": ["server"],
            "summary": pick(
                zh,
                "The job's progress as server-sent events, ending with `result`",
                "以服务器发送事件（SSE）推送作业进度，最后一个事件是 `result`",
            ),
            "parameters": [
                job_id,
                {
                    "name": "Last-Event-ID",
                    "in": "header",
                    "schema": { "type": "integer" },
                    "description": pick(
                        zh,
                        "Resume after this event",
                        "从这个事件之后继续",
                    ),
                },
            ],
            "responses": {
                "200": {
                    "description": pick(
                        zh,
                        "Events named `status`, `progress`, `stderr`, the command's own event types, and `result`; \
                         `heartbeat`, with empty data and no id, every 15 s while the job is quiet",
                        "事件名为 `status`、`progress`、`stderr`、命令自身的事件类型，以及 `result`；作业没有动静时每 15 秒\
                         一次 `heartbeat`，数据为空，不带 id",
                    ),
                    "content": { "text/event-stream": { "schema": { "type": "string" } } },
                },
                "4XX": error,
            },
        }}),
    );
    paths.insert(
        "/jobs/{id}/file".into(),
        json!({ "get": {
            "operationId": "jobs_file",
            "tags": ["server"],
            "summary": pick(
                zh,
                "The file a job started with `return=file` wrote, to be saved",
                "以 `return=file` 启动的作业写出的文件，以附件形式下载",
            ),
            "parameters": [job_id],
            "responses": {
                "200": {
                    "description": pick(
                        zh,
                        "The file, with `Content-Disposition: attachment`",
                        "文件本身，带 `Content-Disposition: attachment`",
                    ),
                    "content": { "application/octet-stream": { "schema": { "type": "string", "format": "binary" } } },
                },
                "4XX": error,
            },
        }}),
    );
    paths.insert(
        "/api/push/messages".into(),
        json!({ "get": {
            "operationId": "api_push_messages",
            "tags": ["server"],
            "summary": pick(
                zh,
                "New and recalled messages as server-sent events",
                "以服务器发送事件（SSE）推送新消息和撤回",
            ),
            "description": pick(
                zh,
                "First `hello`, as `/health/events` sends it, and a `ready` event, then the kept events (up to 10 \
                 minutes or 1000 of them) after `Last-Event-ID`, then each new one as `message.new` or \
                 `message.revoke`, with the message's session, sender and text. While it is quiet a `heartbeat` \
                 every 15 s, as `/health/events` sends it; `bye` ends the stream when the server is asked to stop. \
                 The server looks for new messages once a second while someone listens. The stream is not counted \
                 with the reads.",
                "先发送 `hello`（与 `/health/events` 的相同）和 `ready` 事件，再补发 `Last-Event-ID` 之后保留的事件\
                 （最多 10 分钟或 1000 条），之后每条新事件为 `message.new` 或 `message.revoke`，带会话、发送者和文字。\
                 没有新事件时每 15 秒一次 `heartbeat`（与 `/health/events` 的相同）；服务端被要求停止时，以 `bye` \
                 结束这条流。有人订阅时，服务器每秒检查一次新消息。这个连接不计入读取的并发上限。",
            ),
            "parameters": [
                {
                    "name": "Last-Event-ID",
                    "in": "header",
                    "schema": { "type": "integer" },
                    "description": pick(zh, "Resume after this event", "从这个事件之后继续"),
                },
                {
                    "name": "last-event-id",
                    "in": "query",
                    "schema": { "type": "integer" },
                    "description": pick(
                        zh,
                        "The same, for a page that opens a new stream",
                        "作用相同，供网页新开连接时使用",
                    ),
                },
            ],
            "responses": {
                "200": {
                    "description": pick(
                        zh,
                        "Events named `hello`, `ready`, `message.new`, `message.revoke`, `heartbeat` and `bye`",
                        "事件名为 `hello`、`ready`、`message.new`、`message.revoke`、`heartbeat` 和 `bye`",
                    ),
                    "content": { "text/event-stream": { "schema": { "type": "string" } } },
                },
                "4XX": error,
            },
        }}),
    );
}

/// `components`：鉴权方式、各路由共用的参数、头和回答，以及契约的类型。
fn components(zh: bool) -> Value {
    let mut components = json!({
        "securitySchemes": {
            "bearer": {
                "type": "http",
                "scheme": "bearer",
                "description": pick(
                    zh,
                    "`http_api_token` from the config, `--api-token`, or the token printed at start",
                    "配置里的 `http_api_token`、`--api-token`，或启动时打印的令牌",
                ),
            },
            "accessToken": { "type": "apiKey", "in": "query", "name": "access_token" },
        },
        "parameters": {
            "std": {
                "name": "std",
                "in": "query",
                "schema": { "type": "string", "enum": ["in", "out", "err"] },
                "description": pick(
                    zh,
                    "`in`: the equivalent command line, not run (`{argv, stdin}`); `out` / `err`: run without \
                     `--json` and answer its stdout / stderr (`{exitCode, stdout}` / `{exitCode, stderr}`)",
                    "`in`：返回等价的命令行，不执行（`{argv, stdin}`）；`out` / `err`：不带 `--json` 运行，返回它的 \
                     stdout / stderr（`{exitCode, stdout}` / `{exitCode, stderr}`）",
                ),
            },
            "fields": {
                "name": "fields",
                "in": "query",
                "style": "form",
                "explode": false,
                "schema": { "type": "array", "items": { "type": "string" } },
                "description": pick(
                    zh,
                    "Only these keys of each row of a successful answer: of each object in `data`, or in the lists of \
                     `data`; not with `std`, `return=file` or `Prefer: respond-async`",
                    "成功的回复里每一行只保留这些键：`data` 里的每个对象，或 `data` 里各个列表中的对象；不能与 `std`、\
                     `return=file` 或 `Prefer: respond-async` 同时使用",
                ),
            },
            "return": {
                "name": "return",
                "in": "query",
                "schema": { "type": "string", "enum": ["json", "file"] },
                "description": pick(
                    zh,
                    "`file`: answer the written file with the result, as multipart/form-data",
                    "`file`：以 multipart/form-data 返回结果和写出的文件",
                ),
            },
            "Prefer": {
                "name": "Prefer",
                "in": "header",
                "schema": { "type": "string", "examples": ["respond-async"] },
                "description": pick(
                    zh,
                    "`respond-async`: run the command as a job and answer 202 with its `Location`",
                    "`respond-async`：把命令作为作业运行，回复 202 和它的 `Location`",
                ),
            },
        },
        "headers": {
            "ExitCode": {
                "schema": { "type": "integer" },
                "description": pick(zh, "Exit code of the command", "命令的退出码"),
            },
            "ErrorCode": {
                "schema": { "type": "string" },
                "description": pick(zh, "`error.code` of the answer", "回复里的 `error.code`"),
            },
        },
        "schemas": {
            "Failure": {
                "type": "object",
                "required": ["success", "error"],
                "properties": {
                    "success": { "const": false },
                    "error": { "$ref": "#/components/schemas/Error" },
                },
            },
            "Result": {
                "oneOf": [success_of(json!({})), { "$ref": "#/components/schemas/Failure" }],
            },
            "FileResult": {
                "type": "object",
                "required": ["result", "file"],
                "properties": {
                    "result": success_of(json!({
                        "type": "object",
                        "required": ["path"],
                        "properties": { "path": { "type": "string" } },
                    })),
                    "file": { "type": "string", "contentMediaType": "application/octet-stream" },
                },
            },
        },
        "responses": {
            "Error": {
                "description": pick(
                    zh,
                    "An error, in the shape of a failed `--json` command",
                    "错误，格式与失败的 `--json` 命令相同",
                ),
                "headers": { "X-WeFlow-Error-Code": { "$ref": "#/components/headers/ErrorCode" } },
                "content": json_content(json!({ "$ref": "#/components/schemas/Failure" })),
            },
            "Accepted": {
                "description": pick(
                    zh,
                    "Started as a job (`Prefer: respond-async`); follow `Location`",
                    "已作为作业启动（`Prefer: respond-async`）；查看 `Location`",
                ),
                "headers": { "Location": { "schema": { "type": "string" } } },
                "content": json_content(success_of(json!({ "$ref": "#/components/schemas/Job" }))),
            },
        },
    });
    // 契约的类型，其中包括 Error 和 Job
    if let Some(schemas) = components["schemas"].as_object_mut() {
        schemas.extend(contract(zh).schemas.clone());
    }
    components
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_command_is_described() {
        for zh in [false, true] {
            let doc = document(zh);
            let paths = doc["paths"].as_object().unwrap();
            for (name, ep) in &super::super::Endpoints::new().0 {
                let item = &paths[&format!("/{}", ep.path.join("/"))];
                for verb in ep.verbs() {
                    let op = &item[verb_name(verb).to_ascii_lowercase()];
                    assert_eq!(op["x-weflow-command"], name.as_str(), "{name} {verb:?}");
                }
            }
            let mut ids = std::collections::HashSet::new();
            for op in paths
                .values()
                .flat_map(|item| item.as_object().unwrap().values())
            {
                if let Some(id) = op["operationId"].as_str() {
                    assert!(ids.insert(id), "operationId {id} is used twice");
                }
            }
        }
    }

    /// 每条命令都描述了它的 `data`（#430），只有两条命令例外，它们的回答可以是任何值。
    #[test]
    fn every_answer_is_described() {
        let undescribed: Vec<String> = super::super::Endpoints::new()
            .0
            .keys()
            .filter(|name| !contract(false).data.contains_key(name.as_str()))
            .cloned()
            .collect();
        // 联系人在微信的表中的行，以及配置中任意一个键的值
        assert_eq!(undescribed, ["chat contact", "config get"]);
    }

    /// `web/contract/openapi.json` 是代码实际回答所用的契约（#399），网页的类型由它生成。
    #[test]
    fn contract_snapshot_is_current() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../web/contract/openapi.json");
        let now = serde_json::to_string_pretty(&contract_document()).unwrap() + "\n";
        if std::env::var_os("WEFLOW_UPDATE_CONTRACT").is_some() {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, now).unwrap();
            return;
        }
        // 检出时换行符可能被改成了 CRLF
        let kept = std::fs::read_to_string(&path)
            .unwrap_or_default()
            .replace("\r\n", "\n");
        assert!(
            kept == now,
            "web/contract/openapi.json is not the contract the code answers with; rewrite it with \
             `WEFLOW_UPDATE_CONTRACT=1 cargo test -p weflow-cli --bin weflow contract_`, then \
             `bun run contract` in web/"
        );
    }

    /// 契约的每种类型的一个或多个回答，由固定的行构造：即 `web/contract/samples.json` 为网页的测试保存的内容（#400），
    /// 测试把它们交给页面自己的代码。每个样本都带着客户端可能读错的地方：超过 2^53 或超过 i64 的 ID、没写发送者的行、
    /// 跨午夜的日期、结束或还有下一页的分页、省略的可选字段、各种状态的作业。
    fn samples() -> Value {
        use weflow_core::contract::*;
        use weflow_native::msg::MsgPos;
        use weflow_native::msg_row::MsgRow;

        let row =
            |local_id, server_id, create_time, local_type, sort_seq, content: &str, shard| MsgRow {
                local_id,
                server_id,
                local_type,
                sort_seq: Some(sort_seq),
                create_time: Some(create_time),
                content: content.into(),
                shard,
                ..MsgRow::default()
            };
        let file_xml = "<msg><appmsg><type>6</type><title>report.pdf</title><appattach><totallen>2048</totallen>\
                        <fileext>pdf</fileext></appattach></appmsg></msg>";
        let rows = [
            MsgRow {
                sender: Some("wxid_bob".into()),
                ..row(1, Some(9_007_199_254_740_993), 1700000000, 1, 1700000000000, "hello", 0)
            },
            MsgRow {
                is_send: true,
                ..row(2, None, 1700000060, 49, 1700000060000, file_xml, 0)
            },
            MsgRow {
                sender: Some("wxid_bob".into()),
                ..row(
                    3,
                    None,
                    1700000120,
                    49,
                    1700000120000,
                    "<msg><appmsg><type>57</type><title>yes</title><refermsg><type>1</type>\
                     <displayname>Me</displayname><content>are you there?</content></refermsg></appmsg></msg>",
                    0,
                )
            },
            // UTC 时间 2023 年的最后一秒
            row(4, None, 1704067199, 10000, 1704067199000, "\"Bob\" 撤回了一条消息", 1),
            // 下一秒，在另一个数据库中，`sort_seq` 与上一行相同
            MsgRow {
                is_send: true,
                sender: Some("wxid_me".into()),
                ..row(
                    1,
                    Some(9_007_199_254_740_995),
                    1704067200,
                    3,
                    1704067199000,
                    "<msg><img md5=\"aabbccddeeff00112233445566778899\" /></msg>",
                    2,
                )
            },
        ];
        let cursors: Vec<String> = rows.iter().map(|row| row.pos().token()).collect();
        let mut messages =
            weflow_core::chat_msg::map_msg_rows(rows.to_vec(), "wxid_bob", &"wxid_me".into());
        // 超过 i64 的 ID，任何行都存不下，但回答中的字符串可以
        messages[1].server_id_raw = "18446744073709551615".into();
        let parsed: Vec<ParsedMessage> = messages
            .into_iter()
            .zip(cursors)
            .enumerate()
            .map(|(i, (message, cursor))| ParsedMessage {
                message,
                cursor,
                // 第一条是 `chat search` 的命中结果
                session_id: (i == 0).then(|| "wxid_bob".to_string()),
            })
            .collect();

        let session = Session {
            username: "wxid_bob".into(),
            kind: 1,
            unread_count: 2,
            summary: "hello".into(),
            sort_timestamp: 1700000120,
            last_timestamp: 1700000120,
            last_msg_type: 1,
            message_count_hint: Some(3),
            display_name: "Bob".into(),
            self_wxid: "wxid_me".into(),
            avatar_url: Some("https://example.com/bob.png".into()),
            ..Session::default()
        };
        let group = Session {
            username: "room1@chatroom".into(),
            kind: 2,
            summary: "ok".into(),
            sort_timestamp: 1704067200,
            last_timestamp: 1704067200,
            last_msg_type: 1,
            display_name: "Project Room".into(),
            last_msg_sender: Some("wxid_bob".into()),
            last_sender_display_name: Some("Bob in room".into()),
            self_wxid: "wxid_me".into(),
            ..Session::default()
        };
        // 微信列出、但没有会话的公众号
        let official = Session {
            username: "gh_news".into(),
            summary: "查看公众号历史消息".into(),
            display_name: "News".into(),
            self_wxid: "wxid_me".into(),
            ..Session::default()
        };

        let contact = |username: &str, display_name: &str, kind| Contact {
            username: username.into(),
            display_name: display_name.into(),
            remark: None,
            nickname: None,
            alias: None,
            labels: None,
            detail_description: None,
            region: None,
            kind,
            avatar_url: None,
        };
        let contacts = [
            Contact {
                remark: Some("Bobby".into()),
                nickname: Some("Bob".into()),
                alias: Some("bobby_id".into()),
                labels: Some(vec!["Family".into()]),
                region: Some("广东 深圳".into()),
                ..contact("wxid_bob", "Bobby", ContactKind::Friend)
            },
            contact("room1@chatroom", "Project Room", ContactKind::Group),
            contact("wxid_gone", "wxid_gone", ContactKind::FormerFriend),
        ];

        let image = weflow_core::message::ExportMsg {
            local_id: 4,
            server_id_raw: Some("9007199254740995".into()),
            create_time: 1700000180,
            local_type: 3,
            content: "<msg><img md5=\"aabbccddeeff00112233445566778899\" /></msg>".into(),
            sender_username: "wxid_bob".into(),
            image_md5: Some("aabbccddeeff00112233445566778899".into()),
            ..Default::default()
        };
        let file = weflow_core::message::ExportMsg {
            local_id: 2,
            server_id_raw: Some("18446744073709551615".into()),
            create_time: 1700000060,
            local_type: 49,
            content: file_xml.into(),
            sender_username: "wxid_me".into(),
            is_send: true,
            file_name: Some("report.pdf".into()),
            file_ext: Some("pdf".into()),
            file_size: Some(2048),
            ..Default::default()
        };
        let resource = |m: &weflow_core::message::ExportMsg, sort_seq: i64, kind| Resource {
            message: MessageView::of(m, &"wxid_me".into()),
            cursor: format!(
                "{}:wxid_bob",
                MsgPos {
                    sort_seq,
                    create_time: m.create_time,
                    local_id: m.local_id,
                    shard: 0,
                }
                .token()
            ),
            session_display_name: "Bob".into(),
            session_id: "wxid_bob".into(),
            resource_type: kind,
        };
        let newest = resource(&image, 1700000180000, ResourceKind::Image);
        let next_cursor = Some(newest.cursor.clone());
        let pages = [
            // 只有一条的第一页，后面还有
            ResourcePage {
                items: vec![newest],
                has_more: true,
                next_cursor,
            },
            // 最后一页
            ResourcePage {
                items: vec![resource(&file, 1700000060000, ResourceKind::File)],
                has_more: false,
                next_cursor: None,
            },
            ResourcePage {
                items: vec![],
                has_more: false,
                next_cursor: None,
            },
        ];
        // 不带 `parsed` 时 `chat messages` 的行（#492）：一条文字、一条没有发送者的 app 消息，
        // 以及一条既没有服务器 ID 也没有 `sort_seq` 的消息
        let message_rows = [
            MessageRow {
                local_id: 1,
                server_id: Some("9007199254740993".into()),
                local_type: 1,
                sort_seq: Some(1700000000000),
                create_time: Some(1700000000),
                status: Some(3),
                sender: Some("wxid_bob".into()),
                is_send: false,
                content: "hello".into(),
                source: Some("<msgsource><signature>v1_abc</signature></msgsource>".into()),
                packed_info: None,
                shard: 0,
                cursor: "1700000000000.1700000000.1.0".into(),
            },
            MessageRow {
                local_id: 2,
                server_id: Some("-1".into()),
                local_type: 21474836529,
                sort_seq: Some(1700000060000),
                create_time: Some(1700000060),
                status: None,
                sender: None,
                is_send: true,
                content: "<msg><appmsg><type>5</type><title>link</title></appmsg></msg>".into(),
                source: None,
                packed_info: Some("0a0b0c".into()),
                shard: 1,
                cursor: "1700000060000.1700000060.2.1".into(),
            },
            MessageRow {
                local_id: 9,
                server_id: None,
                local_type: 10000,
                sort_seq: None,
                create_time: Some(1700000120),
                status: None,
                sender: None,
                is_send: false,
                content: String::new(),
                source: None,
                packed_info: None,
                shard: 0,
                cursor: "1700000120000.1700000120.9.0".into(),
            },
        ];
        let hits = [SearchHit {
            row: message_rows[0].clone(),
            session_id: "wxid_bob".into(),
        }];
        let lookups = [MessageLookup {
            row: message_rows[0].clone(),
            message: MessageView::of(&image, &"wxid_me".into()),
        }];

        let error = |code: &str, message: &str, details| weflow_core::error::ErrorPayload {
            code: code.into(),
            message: message.into(),
            details,
        };
        let errors = [
            error(
                "invalid_arguments",
                "`chat messages` needs `session-id`",
                Some(json!({ "usage": "weflow chat messages <SESSION_ID> [OPTIONS]" })),
            ),
            error(
                "runtime_error",
                "the video has no thumbnail or cover",
                Some(json!({ "failureKind": "not_found" })),
            ),
            error("busy", "too many reads at once", None),
        ];

        use super::super::jobs::{JobFile, JobView, ProgressView, Status};
        let job = |id: &str, status| JobView {
            id: id.into(),
            status,
            command: [
                "weflow",
                "--json",
                "--progress",
                "export",
                "messages",
                "--out=chat.txt",
                "--",
                "wxid_bob",
            ]
            .map(String::from)
            .into(),
            // 毫秒，与消息的时间不同
            created_at: 1700000000000,
            started_at: None,
            finished_at: None,
            exit_code: None,
            http_status: None,
            progress: None,
            file: None,
            result: None,
        };
        let jobs = [
            job("a1b2c3d4e5f60001", Status::Queued),
            JobView {
                started_at: Some(1700000000500),
                progress: Some(
                    json!({ "type": "progress", "stage": "messages", "current": 1, "total": 3 }),
                ),
                ..job("a1b2c3d4e5f60002", Status::Running)
            },
            JobView {
                started_at: Some(1700000000500),
                finished_at: Some(1700000003000),
                exit_code: Some(0),
                http_status: Some(200),
                progress: Some(
                    json!({ "type": "progress", "stage": "messages", "current": 3, "total": 3 }),
                ),
                // 没有文件名的路径
                file: Some(JobFile {
                    name: None,
                    size: Some(5120),
                }),
                result: Some(json!({ "success": true, "data": { "count": 3 } })),
                ..job("a1b2c3d4e5f60003", Status::Succeeded)
            },
            JobView {
                started_at: Some(1700000000500),
                finished_at: Some(1700000001000),
                exit_code: Some(4),
                http_status: Some(501),
                result: Some(json!({ "success": false, "error": errors[2] })),
                ..job("a1b2c3d4e5f60004", Status::Failed)
            },
            // 排队等待空位时被取消
            JobView {
                finished_at: Some(1700000000200),
                http_status: Some(499),
                result: Some(super::super::jobs::cancelled_result()),
                ..job("a1b2c3d4e5f60005", Status::Cancelled)
            },
        ];
        let progress = [
            ProgressView {
                id: "a1b2c3d4e5f60002".into(),
                progress: Some(
                    json!({ "type": "progress", "stage": "messages", "current": 2, "total": 3 }),
                ),
            },
            // 刚开始运行，还没有报告进度
            ProgressView {
                id: "a1b2c3d4e5f60006".into(),
                progress: None,
            },
        ];

        json!({
            "ParsedMessage": parsed,
            "Session": [session, group, official],
            "Contact": contacts,
            "ResourcePage": pages,
            "MessageLookup": lookups,
            "MessageRow": message_rows,
            "SearchHit": hits,
            "Error": errors,
            "Job": jobs,
            "JobProgressEvent": progress,
            "UnrecognizedSummary": unrecognized_samples(),
        })
    }

    /// `db unrecognized` 的回答：什么都没遇到时，以及遇到几种时。
    fn unrecognized_samples() -> Vec<weflow_core::contract::UnrecognizedSummary> {
        use weflow_core::contract::{
            ContentForm, UnrecognizedItem, UnrecognizedKind, UnrecognizedReport,
            UnrecognizedSummary,
        };

        let item = |kind, count| UnrecognizedItem {
            kind,
            local_type: None,
            app_type: None,
            table: None,
            column: None,
            tags: Vec::new(),
            attributes: Vec::new(),
            forms: Vec::new(),
            text_patterns: Vec::new(),
            count,
        };
        let items = vec![
            UnrecognizedItem {
                local_type: Some(12345),
                tags: ["msg", "newkind"].map(String::from).to_vec(),
                attributes: ["nickname", "username"].map(String::from).to_vec(),
                forms: vec![ContentForm::Empty, ContentForm::Markup],
                ..item(UnrecognizedKind::LocalType, 2)
            },
            UnrecognizedItem {
                app_type: Some(999),
                tags: ["appmsg", "msg", "title", "type"]
                    .map(String::from)
                    .to_vec(),
                forms: vec![ContentForm::Markup],
                ..item(UnrecognizedKind::AppType, 1)
            },
            UnrecognizedItem {
                local_type: Some(34),
                forms: vec![ContentForm::Text],
                text_patterns: ["9:9", "a_a:9:9"].map(String::from).to_vec(),
                ..item(UnrecognizedKind::MessageXml, 4)
            },
            UnrecognizedItem {
                table: Some("Msg_*".into()),
                column: Some("status".into()),
                ..item(UnrecognizedKind::MissingColumn, 3)
            },
            item(UnrecognizedKind::OddCell, 1),
        ];
        // 报告的文字随程序的语言变化，这里写死
        let report = UnrecognizedReport {
            title: "未识别的内容：localType 12345、appType 999、messageXml 34 等 5 种".into(),
            body: "- WeFlow：8.1.0\n- 系统：windows x86_64\n\n| 形状 | 次数 |\n| --- | ---: |\n| `localType 12345` | 2 |\n"
                .into(),
            url: "https://github.com/334456777/WeFlow/issues/new?title=localType%2012345&body=-%20WeFlow%EF%BC%9A8.1.0"
                .into(),
            truncated: true,
        };
        vec![
            UnrecognizedSummary {
                items: Vec::new(),
                report: None,
            },
            UnrecognizedSummary {
                items,
                report: Some(report),
            },
        ]
    }

    /// `web/contract/samples.json` 就是 [`samples`] 的结果。要重写时运行
    /// `WEFLOW_UPDATE_CONTRACT=1 cargo test -p weflow-cli --bin weflow contract_`。
    #[test]
    fn contract_samples_are_current() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../web/contract/samples.json");
        let now = serde_json::to_string_pretty(&samples()).unwrap() + "\n";
        if std::env::var_os("WEFLOW_UPDATE_CONTRACT").is_some() {
            std::fs::write(&path, now).unwrap();
            return;
        }
        let kept = std::fs::read_to_string(&path)
            .unwrap_or_default()
            .replace("\r\n", "\n");
        assert!(
            kept == now,
            "web/contract/samples.json is not what the contract's types answer; rewrite it with \
             `WEFLOW_UPDATE_CONTRACT=1 cargo test -p weflow-cli --bin weflow contract_`"
        );
    }

    /// `value` 不符合契约中名为 `name` 的 schema 的地方，每条写成 `path: error`。
    fn misfits(name: &str, value: &Value) -> Vec<String> {
        let root = json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "$ref": format!("#/components/schemas/{name}"),
            "components": contract_document()["components"],
        });
        let validator = jsonschema::validator_for(&root).unwrap();
        validator
            .iter_errors(value)
            .map(|e| format!("{}: {e}", e.instance_path()))
            .collect()
    }

    /// 每个样本都符合它的 schema，破坏客户端依赖的地方后就不符合：
    /// 契约的 schema 描述得足够细，能发现回答的变化（#400）。
    #[test]
    fn the_samples_fit_the_contract_and_broken_ones_do_not() {
        let samples = samples();
        for (name, values) in samples.as_object().unwrap() {
            for value in values.as_array().unwrap() {
                assert_eq!(
                    misfits(name, value),
                    Vec::<String>::new(),
                    "{name}: {value}"
                );
            }
        }
        let broken = |name: &str, i: usize, change: &dyn Fn(&mut Value)| {
            let mut value = samples[name][i].clone();
            change(&mut value);
            let errors = misfits(name, &value);
            assert!(!errors.is_empty(), "{name} fits when broken: {value}");
        };
        // 写成数字的 ID 在 JavaScript 中会丢掉最后几位
        broken("ParsedMessage", 0, &|v| {
            v["serverId"] = json!(9007199254740993u64);
        });
        // 一页的游标是请求下一页的依据
        broken("ParsedMessage", 0, &|v| v["_cursor"] = json!(1));
        broken("ParsedMessage", 1, &|v| {
            v.as_object_mut().unwrap().remove("messageKey");
        });
        // 可选字段省略，从不写成 null；可为空的字段一定出现
        broken("ParsedMessage", 1, &|v| v["fileName"] = Value::Null);
        broken("ParsedMessage", 3, &|v| {
            v.as_object_mut().unwrap().remove("senderUsername");
        });
        broken("ParsedMessage", 3, &|v| {
            v.as_object_mut().unwrap().remove("isSend");
        });
        broken("ParsedMessage", 0, &|v| v["isSend"] = json!(false));
        // 时间是整数秒
        broken("ParsedMessage", 0, &|v| {
            v["createTime"] = json!("2023-11-14");
        });
        broken("ParsedMessage", 0, &|v| {
            v["createTime"] = json!(1700000000.5);
        });
        broken("Session", 0, &|v| v["avatarUrl"] = Value::Null);
        broken("Session", 2, &|v| {
            v.as_object_mut().unwrap().remove("sortTimestamp");
        });
        broken("Contact", 0, &|v| v["type"] = json!("stranger"));
        broken("Contact", 0, &|v| v["labels"] = json!("Family"));
        // 一页要说明后面还有没有、下一页从哪里开始
        broken("ResourcePage", 1, &|v| {
            v.as_object_mut().unwrap().remove("nextCursor");
        });
        broken("ResourcePage", 0, &|v| v["hasMore"] = json!(1));
        broken("ResourcePage", 0, &|v| {
            v["items"][0]["resourceType"] = json!("emoji");
        });
        broken("ResourcePage", 0, &|v| {
            v["items"][0].as_object_mut().unwrap().remove("_cursor");
        });
        broken("ResourcePage", 0, &|v| {
            v["items"][0]["serverId"] = json!(9007199254740995u64);
        });
        broken("MessageLookup", 0, &|v| {
            v.as_object_mut().unwrap().remove("message");
        });
        broken("MessageRow", 0, &|v| {
            v["serverId"] = json!(9007199254740993u64);
        });
        broken("MessageRow", 1, &|v| {
            v.as_object_mut().unwrap().remove("_cursor");
        });
        broken("MessageRow", 2, &|v| v["isSend"] = json!(0));
        broken("SearchHit", 0, &|v| {
            v.as_object_mut().unwrap().remove("_session_id");
        });
        broken("SearchHit", 0, &|v| {
            v.as_object_mut().unwrap().remove("localId");
        });
        broken("Error", 0, &|v| {
            v.as_object_mut().unwrap().remove("code");
        });
        broken("Job", 0, &|v| v["status"] = json!("done"));
        broken("Job", 0, &|v| {
            v.as_object_mut().unwrap().remove("file");
        });
        broken("Job", 2, &|v| v["file"]["size"] = json!(-1));
        broken("Job", 2, &|v| v["finishedAt"] = json!("1700000003000"));
        // 网页按 ID 把进度合并进作业
        broken("JobProgressEvent", 0, &|v| {
            v.as_object_mut().unwrap().remove("id");
        });
        broken("JobProgressEvent", 1, &|v| {
            v.as_object_mut().unwrap().remove("progress");
        });
        // 网页显示报告的全文，打开它的链接，截断时说明要粘贴全文
        for key in ["body", "url", "truncated"] {
            broken("UnrecognizedSummary", 1, &|v| {
                v["report"].as_object_mut().unwrap().remove(key);
            });
        }
        broken("UnrecognizedSummary", 0, &|v| v["report"] = Value::Null);
        broken("UnrecognizedSummary", 1, &|v| {
            v["items"][0]["kind"] = json!("something");
        });
    }

    /// 网页要求的 API 版本与服务端的相同，网页的类型也来自这个版本的契约。
    #[test]
    fn the_webui_and_the_contract_have_the_server_s_api_version() {
        let package =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web/package.json");
        let package: Value =
            serde_json::from_str(&std::fs::read_to_string(package).unwrap()).unwrap();
        assert_eq!(package["weflow"]["apiVersion"], API_VERSION);
        assert_eq!(contract_document()["info"]["version"], API_VERSION);
    }

    #[test]
    fn the_answers_of_the_contract_are_described() {
        let doc = document(false);
        let ok = |path: &str| {
            doc["paths"][path]["get"]["responses"]["200"]["content"]["application/json"]["schema"]
                .clone()
        };
        for path in ["/chat/sessions", "/api/chat/sessions"] {
            assert_eq!(
                ok(path)["oneOf"][0]["properties"]["data"]["items"]["$ref"],
                "#/components/schemas/Session",
                "{path}"
            );
        }
        let schemas = &doc["components"]["schemas"];
        for name in [
            "Session",
            "ParsedMessage",
            "Contact",
            "ResourcePage",
            "Job",
            "JobProgressEvent",
            "Error",
            "MessageRow",
            "SearchHit",
            "Row",
            "Failure",
        ] {
            assert!(schemas[name].is_object(), "{name}");
        }
        // 大的 ID 是字符串，一页的游标可以为空
        assert_eq!(
            schemas["ParsedMessage"]["properties"]["serverId"]["type"],
            "string"
        );
        assert!(schemas["ResourcePage"]["required"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r == "nextCursor"));
        // 其他命令保持通用的回答：`config get` 回答任意一个键的值
        assert_eq!(ok("/config/get")["$ref"], "#/components/schemas/Result");
    }

    #[test]
    fn arguments_become_parameters() {
        let doc = document(false);
        let op = &doc["paths"]["/chat/messages"]["get"];
        let params = op["parameters"].as_array().unwrap();
        let session = params.iter().find(|p| p["name"] == "session-id").unwrap();
        assert_eq!(session["required"], true);
        assert_eq!(session["in"], "query");
        let limit = params.iter().find(|p| p["name"] == "limit").unwrap();
        assert_eq!(limit["schema"]["type"], "integer");

        // POST 的参数在 JSON 请求体中，写出文件的命令可以要求回答文件
        let op = &doc["paths"]["/backup/create"]["post"];
        assert!(
            op["requestBody"]["content"]["application/json"]["schema"]["properties"]["out"]
                .is_object()
        );
        assert!(op["parameters"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["$ref"] == "#/components/parameters/return"));
        assert!(op["responses"]["200"]["content"]["multipart/form-data"].is_object());

        // 方法由参数决定的命令：每种方法一个操作
        let item = &doc["paths"]["/analytics/excluded"];
        assert!(!item["get"]["parameters"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["name"] == "set"));
        assert_eq!(
            item["put"]["requestBody"]["content"]["application/json"]["schema"]["required"],
            json!(["set"])
        );
    }

    #[test]
    fn in_process_reads_have_their_own_routes() {
        let doc = document(false);
        for name in in_process::COMMANDS {
            let plain = &doc["paths"][format!("/{}", name.replace(' ', "/"))]["get"];
            let own = &doc["paths"][format!("/api/{}", name.replace(' ', "/"))]["get"];
            assert_eq!(
                own["operationId"],
                format!("api_{}", plain["operationId"].as_str().unwrap())
            );
            assert_eq!(own["x-weflow-command"], *name);
            // 每个路由都有的参数中只有 `fields`
            let shared: Vec<&Value> = own["parameters"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|p| p.get("$ref"))
                .collect();
            assert_eq!(shared, ["#/components/parameters/fields"]);
            assert!(own["responses"]["202"].is_null());
        }
        assert!(doc["paths"]["/api/export/sessions"].is_null());
    }

    #[test]
    fn media_routes_answer_files() {
        let doc = document(false);
        for (name, mime) in [
            ("chat/image-data", "image/*"),
            ("chat/voice-data", "audio/wav"),
            ("chat/video-data", "video/mp4"),
        ] {
            let item = &doc["paths"][format!("/api/{name}")];
            assert_eq!(item.as_object().unwrap().len(), 1, "{name}: only GET");
            let op = &item["get"];
            assert!(
                op["responses"]["200"]["content"][mime].is_object(),
                "{name}"
            );
            assert!(op["responses"]["304"].is_object(), "{name}");
            let params: Vec<&str> = op["parameters"]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| p["name"].as_str().unwrap())
                .collect();
            assert!(
                params.contains(&"session-id") && params.contains(&"local-id"),
                "{name}: {params:?}"
            );
            assert!(!params.contains(&"out"), "{name}");
            // 不带 `/api/` 的路由不变
            assert!(
                doc["paths"][format!("/{name}")]["post"].is_object(),
                "{name}"
            );
        }
        // 朋友圈帖子的媒体（#202）：地址和密钥，没有 `out`
        let op = &doc["paths"]["/api/sns/media"]["get"];
        assert!(op["responses"]["200"]["content"]["video/mp4"].is_object());
        assert!(op["responses"]["200"]["content"]["image/*"].is_object());
        let params: Vec<&str> = op["parameters"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["name"].as_str().unwrap())
            .collect();
        assert!(
            params.contains(&"url") && params.contains(&"key"),
            "{params:?}"
        );
        assert!(!params.contains(&"out"));
    }

    #[test]
    fn help_follows_the_language() {
        let en = document(false);
        let zh = document(true);
        let chinese = |text: &Value| {
            text.as_str()
                .unwrap()
                .chars()
                .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
        };
        let summary = |d: &Value| d["paths"]["/chat/sessions"]["get"]["summary"].clone();
        assert_ne!(summary(&en), summary(&zh));
        assert!(chinese(&summary(&zh)));
        // 契约里命令的回答和 `Row` 的说明也一样
        let answer = |d: &Value| {
            d["paths"]["/chat/messages"]["get"]["responses"]["200"]["content"]["application/json"]
                ["schema"]["oneOf"][0]["properties"]["data"]["description"]
                .clone()
        };
        let row = |d: &Value| d["components"]["schemas"]["Row"]["description"].clone();
        for text in [answer(&zh), row(&zh)] {
            assert!(chinese(&text), "{text}");
        }
        for text in [answer(&en), row(&en)] {
            assert!(!chinese(&text), "{text}");
        }
    }
}
