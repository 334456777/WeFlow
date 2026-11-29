//! 网页读取公众号和「微信支付」记录的路由：公众号列表和推送的分页，付款、退款记录的分页。

use serde_json::json;

use super::common::{account_home_with, contract, misfits, start, temp_root, TOKEN};

#[test]
fn official_accounts_and_their_pushes_as_the_webui_reads_them() {
    use weflow_native::fixture::{MsgSpec, T0};
    let root = temp_root("biz");
    let push = |title: &str, more: &str| {
        format!(
            "<msg><appmsg><title>{title}</title><des>about {title}</des><url>https://mp.example/{title}</url>\
             <thumburl>https://mp.example/{title}.jpg</thumburl><content_list>{more}</content_list></appmsg></msg>"
        )
    };
    let second = "<item><title>second</title><url>https://mp.example/second</url><cover>https://mp.example/2.jpg</cover><digest>two</digest></item>";
    let home = account_home_with(&root, |f| {
        f.message_shard(
            0,
            &[(
                "gh_news",
                vec![
                    MsgSpec::text(1, "gh_news", T0, &push("first", "")).of_type(49),
                    MsgSpec::text(2, "gh_news", T0 + 3600, &push("lead", second)).of_type(49),
                ],
            )],
        );
    });
    let server = start(&home, &["--api-token", TOKEN]);

    let accounts = server.call("GET", "/biz/accounts", "").json();
    let accounts = accounts["data"]["accounts"].as_array().unwrap().clone();
    let news = accounts
        .iter()
        .find(|a| a["username"] == "gh_news")
        .unwrap_or_else(|| panic!("{accounts:?}"));
    assert_eq!(news["nick_name"], "News");

    let r = server.call(
        "GET",
        "/biz/messages?username=gh_news&limit=20&offset=0",
        "",
    );
    assert_eq!(r.status, 200, "{}", r.body);
    // 与契约一致（#430）
    let fits = misfits(
        &contract(),
        &json!({ "$ref": "#/components/schemas/BizMessages" }),
        &r.json()["data"],
    );
    assert!(fits.is_empty(), "{fits:#?}");
    let pushes = r.json()["data"]["messages"].as_array().unwrap().clone();
    // 最新的在前，每次推送带着头条文章和其余的文章
    let titles: Vec<&str> = pushes
        .iter()
        .map(|p| p["title"].as_str().unwrap())
        .collect();
    assert_eq!(titles, ["lead", "first"]);
    assert_eq!(pushes[0]["url"], "https://mp.example/lead");
    assert_eq!(pushes[0]["cover"], "https://mp.example/lead.jpg");
    assert_eq!(pushes[0]["description"], "about lead");
    assert_eq!(pushes[0]["contentList"][0]["title"], "second");
    assert_eq!(pushes[0]["contentList"][0]["summary"], "two");
    assert!(pushes[0]["createTime"].as_i64().unwrap() > pushes[1]["createTime"].as_i64().unwrap());
    let r = server.call(
        "GET",
        "/biz/messages?username=gh_news&limit=20&offset=1",
        "",
    );
    assert_eq!(r.json()["data"]["messages"].as_array().unwrap().len(), 1);
}

#[test]
fn plain_text_pushes_carry_their_text() {
    use weflow_native::fixture::{MsgSpec, T0};
    let root = temp_root("biz-text");
    let article =
        "<msg><appmsg><title>Daily</title><url>https://mp.example/daily</url></appmsg></msg>";
    let home = account_home_with(&root, |f| {
        f.message_shard(
            0,
            &[(
                "gh_news",
                vec![
                    MsgSpec::text(1, "gh_news", T0, article).of_type(49),
                    MsgSpec::text(2, "gh_news", T0 + 60, "  A notice from the account  "),
                ],
            )],
        );
    });
    let server = start(&home, &["--api-token", TOKEN]);

    let r = server.call(
        "GET",
        "/biz/messages?username=gh_news&limit=20&offset=0",
        "",
    );
    assert_eq!(r.status, 200, "{}", r.body);
    // 与契约一致（#430）
    let fits = misfits(
        &contract(),
        &json!({ "$ref": "#/components/schemas/BizMessages" }),
        &r.json()["data"],
    );
    assert!(fits.is_empty(), "{fits:#?}");
    let pushes = r.json()["data"]["messages"].as_array().unwrap().clone();
    assert_eq!(pushes.len(), 2);
    // 纯文字推送的原文去掉首尾的空白，没有文章
    assert_eq!(pushes[0]["text"], "A notice from the account");
    assert_eq!(pushes[0]["title"], "");
    assert_eq!(pushes[0]["url"], "");
    assert_eq!(pushes[0]["contentList"], json!([]));
    // 图文推送的 `text` 为空
    assert_eq!(pushes[1]["text"], "");
    assert_eq!(pushes[1]["title"], "Daily");
    assert_eq!(pushes[1]["url"], "https://mp.example/daily");
}

#[test]
fn wechat_pay_records_come_in_pages_that_say_whether_more_follow() {
    use weflow_native::fixture::{MsgSpec, T0};
    let root = temp_root("pay");
    let notice = |title: &str, des: &str, shop: &str| {
        format!(
            "<msg><appmsg><title>{title}</title><des>{des}</des><mmreader><template_header>\
             <display_name>{shop}</display_name><pub_time>{T0}</pub_time></template_header></mmreader></appmsg></msg>"
        )
    };
    const PAY: &str = "gh_3dfda90e39d6";
    let home = account_home_with(&root, |f| {
        f.biz_message_db(
            0,
            &[(
                PAY,
                vec![
                    MsgSpec::text(
                        1,
                        PAY,
                        T0,
                        &notice("微信支付凭证", "付款金额¥28.00\n支付方式零钱", "Cafe"),
                    )
                    .of_type(49),
                    // 不是通知：不列出，但分页时仍算作读过的一条
                    MsgSpec::text(
                        2,
                        PAY,
                        T0 + 60,
                        "<msg><appmsg><type>5</type></appmsg></msg>",
                    )
                    .of_type(49),
                    MsgSpec::text(3, PAY, T0 + 120, &notice("退款到账", "退款金额¥5.00", ""))
                        .of_type(49),
                ],
            )],
        );
    });
    let server = start(&home, &["--api-token", TOKEN]);

    let page = |offset: i32| {
        let r = server.call(
            "GET",
            &format!("/biz/pay-records?limit=2&offset={offset}"),
            "",
        );
        assert_eq!(r.status, 200, "{}", r.body);
        // 与契约一致（#430）
        let fits = misfits(
            &contract(),
            &json!({ "$ref": "#/components/schemas/PayRecords" }),
            &r.json()["data"],
        );
        assert!(fits.is_empty(), "{fits:#?}");
        r.json()["data"].clone()
    };
    // 最新的在前：先是退款，然后是那条不是通知的消息
    let first = page(0);
    assert_eq!(first["hasMore"], true);
    let records = first["records"].as_array().unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["title"], "退款到账");
    // 没有写商户时，商户就是「微信支付」本身，名字用服务端的语言
    assert!(!records[0]["merchantName"].as_str().unwrap().is_empty());
    let second = page(2);
    assert_eq!(second["hasMore"], false);
    let records = second["records"].as_array().unwrap();
    assert_eq!(records[0]["merchantName"], "Cafe");
    assert_eq!(records[0]["description"], "付款金额¥28.00\n支付方式零钱");
    assert_eq!(records[0]["timestamp"], T0);
    // `limit=0` 一次读出全部
    let all = server.call("GET", "/biz/pay-records?limit=0", "").json();
    assert_eq!(all["data"]["records"].as_array().unwrap().len(), 2);
    assert_eq!(all["data"]["hasMore"], false);
}

#[test]
fn pay_records_include_the_cards_among_the_service_notices() {
    use weflow_native::fixture::{MsgSpec, T0};
    let root = temp_root("pay-cards");
    const PAY: &str = "gh_3dfda90e39d6";
    let card = |from: &str, title: &str| {
        format!(
            "<msg><fromusername>{from}</fromusername><appmsg><title>{title}</title><des>d</des><mmreader>\
             <template_detail><line_content><topline><key><word><![CDATA[使用零钱支付]]></word></key>\
             </topline></line_content></template_detail></mmreader></appmsg></msg>"
        )
    };
    let home = account_home_with(&root, |f| {
        f.biz_message_db(
            0,
            &[(
                "notifymessage",
                vec![
                    MsgSpec::text(1, "notifymessage", T0, &card(PAY, "已支付¥9.99")).of_type(49),
                    MsgSpec::text(2, "notifymessage", T0 + 60, &card("gh_other", "别的通知"))
                        .of_type(49),
                ],
            )],
        );
    });
    let server = start(&home, &["--api-token", TOKEN]);
    let all = server.call("GET", "/biz/pay-records?limit=0", "").json();
    let records = all["data"]["records"].as_array().unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["title"], "已支付¥9.99");
    // 支付方式取自卡片的首行，状态取自标题
    assert_eq!(records[0]["method"], "零钱");
    assert_eq!(records[0]["status"], "已支付");
    // 分页时其他公众号的卡片也算一条
    let newest = server.call("GET", "/biz/pay-records?limit=1", "").json();
    assert_eq!(newest["data"]["records"].as_array().unwrap().len(), 0);
    assert_eq!(newest["data"]["hasMore"], true);
}
