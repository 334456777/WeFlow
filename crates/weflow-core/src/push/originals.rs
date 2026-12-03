//! 撤回的是哪一条消息：只按提示写的服务器 ID 找，别的消息里写着这个 ID、本地 ID 恰好与它相同的都不算（#1622）。

use weflow_native::fixture::MsgSpec;

use super::world::{list, recall, text, write, World, BOB};

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// Bob 的会话中只有 `old`、引擎查看过一次的账号。
fn world(tag: &str, old: &MsgSpec) -> World {
    let mut world = World::new(tag, &[(BOB, 0, vec![old.clone()])], |_| {});
    assert!(world.round().is_empty());
    world
}

/// 内容是 `<appmsg>` 的消息，`inside` 是它里面标题和类型以外的部分。
fn app(id: i64, at: i64, title: &str, kind: i64, inside: &str) -> MsgSpec {
    let xml =
        format!("<msg><appmsg><title>{title}</title><type>{kind}</type>{inside}</appmsg></msg>");
    text(id, BOB, at, &xml).of_type(49)
}

/// 一条消息被撤回，同一轮里还到了写着它的 ID 的消息（引用它的回复、转发它的聊天记录、提到它的文字）：
/// 撤回的内容是被撤回的那条的，这些消息都照常推送，不论到达的先后。
#[test]
fn messages_that_name_the_recalled_one_are_not_it() {
    let at = now() - 60;
    let old = text(1, BOB, at - 30, "old");
    let said = text(2, BOB, at, "明天见");
    let id = said.server_id;
    let quote =
        format!("<refermsg><type>1</type><svrid>{id}</svrid><content>明天见</content></refermsg>");
    let item = format!(
        "<dataitem><datadesc>明天见</datadesc><fromnewmsgid>{id}</fromnewmsgid><newmsgid>{id}</newmsgid>\
         <msgid>{id}</msgid><oldmsgid>{id}</oldmsgid></dataitem>"
    );
    let forwarded = format!("<recorditem><![CDATA[<datalist>{item}</datalist>]]></recorditem>");
    let mention = format!("<msgid>{id}</msgid>");
    let naming = |first: i64, at: i64| {
        [
            app(first, at, "收到", 57, &quote),
            app(first + 1, at, "记录", 19, &forwarded),
            text(first + 2, BOB, at, &mention),
        ]
    };
    let recalled = format!("对方撤回了一条消息，rawid：{id}，内容为“明天见”");
    let before = [&naming(3, at + 1)[..], &[recall(9, at + 2, id)]].concat();
    let after = [&[recall(9, at + 1, id)], &naming(10, at + 2)[..]].concat();
    for (n, messages) in [before, after].into_iter().enumerate() {
        for original_pushed in [false, true] {
            let case = format!("{n}-{original_pushed}");
            let mut world = world(&format!("named-{case}"), &old);
            let first = [old.clone(), said.clone()];
            if original_pushed {
                write(&world.fixture, &[(BOB, 1, first.to_vec())]);
                assert_eq!(world.round(), ["明天见"], "{case}");
            }
            write(
                &world.fixture,
                &[(BOB, 4, [&first, &messages[..]].concat())],
            );
            let pushed = world.round();
            assert_eq!(pushed.len(), 4, "{case}: {pushed:?}");
            for want in [&recalled, "收到", &mention] {
                assert!(pushed.contains(&want.to_string()), "{case}: {pushed:?}");
            }
            assert!(world.round().is_empty(), "{case}");
        }
    }
}

/// 撤回推送之后不久才发的、引用那条消息的回复照常推送。
#[test]
fn a_reply_soon_after_the_recall_is_pushed() {
    let at = now() - 100;
    let old = text(1, BOB, at - 30, "old");
    let mut world = world("reply-soon", &old);
    let mut all = vec![old, text(2, BOB, at, "明天见"), recall(3, at + 1, 1_002)];
    write(&world.fixture, &[(BOB, 1, all.clone())]);
    assert_eq!(world.round().len(), 1);
    let quote = "<refermsg><type>1</type><svrid>1002</svrid><content>明天见</content></refermsg>";
    all.push(app(4, at + 60, "收到", 57, quote));
    write(&world.fixture, &[(BOB, 2, all)]);
    assert_eq!(world.round(), ["收到"]);
}

/// 提示写的 ID 与别的消息的本地 ID 恰好相同：它们是两套编号，那条消息不是被撤回的，不论它先到还是后到。
#[test]
fn a_message_whose_local_id_is_the_recalled_id_is_not_it() {
    let at = now() - 60;
    let old = text(1, BOB, at - 30, "old");
    let recalled = "对方撤回了一条消息，rawid：7，内容为“未知内容”";
    for tag in ["newmsgid", "msgid", "oldmsgid"] {
        let xml = format!("<revokemsg><{tag}>7</{tag}></revokemsg>");
        let notice = text(9, BOB, at + 1, &xml).of_type(10002);
        for later in [false, true] {
            let case = format!("{tag}-{later}");
            let mut world = world(&format!("local-{case}"), &old);
            let mut all = vec![old.clone(), notice.clone()];
            if later {
                write(&world.fixture, &[(BOB, 0, all.clone())]);
                assert_eq!(world.round(), [recalled], "{case}");
            }
            all.push(text(7, BOB, at + 2 * i64::from(later), "明天见"));
            write(&world.fixture, &[(BOB, 1, all)]);
            let want: &[&str] = if later {
                &["明天见"]
            } else {
                &["明天见", recalled]
            };
            assert_eq!(world.round(), want, "{case}");
            assert!(world.round().is_empty(), "{case}");
        }
    }
}

/// 本地 ID 只在一个消息库里唯一：被撤回的消息在另一个库里、本地 ID 与提示相同，也找得到，不论它发了多久。
#[test]
fn the_recalled_message_may_share_the_local_id_of_the_notice() {
    let at = now() - 60;
    let old = text(1, BOB, at - 30, "old");
    let mut world = world("shared-id", &old);
    let mut said = text(2, BOB, at - 4_000, "昨天说的");
    said.server_id = 5_000;
    let messages = vec![old, recall(2, at, said.server_id)];
    world.fixture.message_shard(1, &[(BOB, vec![said])]);
    world.fixture.message_shard(0, &[(BOB, messages.clone())]);
    list(&world.fixture, &[(BOB, 0, messages)]);
    let want = "对方撤回了一条消息，rawid：5000，内容为“昨天说的”";
    assert_eq!(world.round(), [want]);
}
