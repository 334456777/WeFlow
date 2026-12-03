//! 转账：文字和收付双方。

use super::xml::{extract_xml_value, xml_text, MsgXml};
use crate::owner::{same_wxid, Owner};

/// 转账文字开头的方向：`[转账]` 或 `[转账收款]`。取自 `paysubtype`（1 为转账，3 为收款）；
/// 没有时按发送者是收款方还是付款方判断，再按账号自己 `owner`；都判断不出时为 `[转账]`。
/// `own` 是消息自己的 XML（[`MsgXml::own`]）。
pub(super) fn get_transfer_prefix(
    own: &str,
    owner: Option<&Owner>,
    sender_wxid: Option<&str>,
) -> &'static str {
    if own.is_empty() {
        return "[转账]";
    }
    match extract_xml_value(own, "paysubtype").as_str() {
        "3" => return "[转账收款]",
        "1" => return "[转账]",
        _ => {}
    }
    let payer = extract_xml_value(own, "payer_username");
    let receiver = extract_xml_value(own, "receiver_username");
    if let Some(sender) = sender_wxid.filter(|s| !s.is_empty()) {
        let is_sender = |party: &str| match owner {
            Some(owner) => owner.same_person(sender, party),
            None => same_wxid(sender, party),
        };
        let is_payer = is_sender(&payer);
        let is_receiver = is_sender(&receiver);
        if is_receiver && !is_payer {
            return "[转账]";
        }
        if is_payer && !is_receiver {
            return "[转账收款]";
        }
    }
    if let Some(owner) = owner {
        if owner.is(&receiver) {
            return "[转账]";
        }
        if owner.is(&payer) {
            return "[转账收款]";
        }
    }
    "[转账]"
}

/// 转账的文字，导出与聊天窗口相同（#1185）：方向（[`get_transfer_prefix`]），
/// 然后是金额（`<feedesc>`）和备注（`<pay_memo>`）；没有金额时只写方向。`own` 是消息自己的 XML（[`MsgXml::own`]）。
pub(crate) fn transfer_text(own: &str, owner: Option<&Owner>, sender_wxid: Option<&str>) -> String {
    let feedesc = xml_text(own, "feedesc");
    let memo = xml_text(own, "pay_memo");
    let prefix = get_transfer_prefix(own, owner, sender_wxid);
    match (feedesc.is_empty(), memo.is_empty()) {
        (true, _) => prefix.to_string(),
        (false, true) => format!("{prefix} {feedesc}"),
        (false, false) => format!("{prefix} {feedesc} {memo}"),
    }
}

/// 导出的消息文字是否为转账的：以 `[转账]` 或 `[转账收款]` 开头。
pub fn is_transfer_export_content(content: &str) -> bool {
    content.starts_with("[转账]") || content.starts_with("[转账收款]")
}

/// 在转账文字的 `[转账]` 或 `[转账收款]` 后面加上括在括号里的 `desc`。
pub fn append_transfer_desc(content: &str, desc: &str) -> String {
    let prefix = if content.starts_with("[转账收款]") {
        "[转账收款]"
    } else {
        "[转账]"
    };
    content.replacen(prefix, &format!("{prefix} ({desc})"), 1)
}

/// 转账消息的付款方和收款方的用户名；XML 中缺少其中一个，或 `<type>` 不是 2000 时为 `None`。
pub fn transfer_parties(content: &str) -> Option<(String, String)> {
    let x = MsgXml::new(content);
    let own = x.own();
    let xml_type = extract_xml_value(own, "type");
    if !xml_type.is_empty() && xml_type != "2000" {
        return None;
    }
    let payer = extract_xml_value(own, "payer_username");
    let receiver = extract_xml_value(own, "receiver_username");
    if payer.is_empty() || receiver.is_empty() {
        return None;
    }
    Some((payer, receiver))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::parse_message_content;
    use crate::message::xml::samples;

    #[test]
    fn transfer_texts() {
        let xml = "<msg><appmsg><title>转账</title><type>2000</type><wcpayinfo><feedesc>￥1.00</feedesc><paysubtype>1</paysubtype></wcpayinfo></appmsg></msg>";
        assert_eq!(
            parse_message_content(xml, 49, None, None, None).unwrap(),
            "[转账] ￥1.00"
        );
        assert_eq!(
            append_transfer_desc("[转账] ￥1.00", "A 转账给 B"),
            "[转账] (A 转账给 B) ￥1.00"
        );
        let xml2 = "<appmsg><type>2000</type><paysubtype>3</paysubtype></appmsg>";
        assert_eq!(get_transfer_prefix(xml2, None, None), "[转账收款]");
    }

    /// 转账的 XML：`paysubtype`（没有时不写）、金额、备注和双方。
    fn transfer_xml(
        subtype: &str,
        fee: &str,
        memo: &str,
        (payer, receiver): (&str, &str),
    ) -> String {
        format!(
            "<msg><appmsg><title>微信转账</title><type>2000</type><wcpayinfo><paysubtype>{subtype}</paysubtype>\
             <feedesc>{fee}</feedesc><pay_memo>{memo}</pay_memo><payer_username>{payer}</payer_username>\
             <receiver_username>{receiver}</receiver_username></wcpayinfo></appmsg></msg>"
        )
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(256))]

        /// 任意金额和备注，不论怎样写，转账的文字写的就是它们；没有金额时只写方向。
        #[test]
        fn any_amount_and_memo_read_back(
            fee in samples::text(),
            memo in samples::text(),
            form in samples::form(),
            subtype in proptest::sample::select(&["1", "3"][..]),
        ) {
            let (fee, memo) = (fee.replace("]]", "] ]"), memo.replace("]]", "] ]"));
            let xml = transfer_xml(subtype, &form.write(&fee), &form.write(&memo), ("wxid_a", "wxid_b"));
            let direction = if subtype == "3" { "[转账收款]" } else { "[转账]" };
            let want = [direction, fee.as_str(), memo.as_str()]
                .into_iter()
                .take(if fee.is_empty() { 1 } else { 3 })
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            let text = transfer_text(&xml, None, None);
            proptest::prop_assert_eq!(&text, &want);
            proptest::prop_assert!(is_transfer_export_content(&text));
            let with_desc = append_transfer_desc(&text, "A 转账给 B");
            proptest::prop_assert!(is_transfer_export_content(&with_desc));
            proptest::prop_assert_eq!(with_desc.replacen(" (A 转账给 B)", "", 1), want);
        }

        /// 没有 `paysubtype` 时的方向：收付双方调换，方向也调换；先看发送者是哪一方，与账号自己是哪一方无关，
        /// 发送者不是任何一方时才看账号自己。发送者和双方中的账号自己写成账号目录名也一样；
        /// 双方只差 `_` 加 4 个字符的也是两个人（#1589）。
        #[test]
        fn any_direction_turns_with_the_parties(
            (payer, receiver) in proptest::sample::select(&[("wxid_a", "wxid_b"), ("lily", "lily_2000"), ("lily_2000", "lily")][..]),
            sender in proptest::sample::select(&["", "payer", "receiver", "someone"][..]),
            own in proptest::sample::select(&["", "payer", "receiver", "someone"][..]),
            as_folder in proptest::array::uniform2(proptest::bool::ANY),
        ) {
            let id_of = |role: &str| match role {
                "payer" => payer,
                "receiver" => receiver,
                "someone" => "wxid_c",
                _ => "",
            };
            // 账号自己的 id 在 `written` 为真时写成账号目录名
            let write = |role: &str, written: bool| match id_of(role) {
                id if written && role == own && !id.is_empty() => format!("{}_AB12", id.to_uppercase()),
                id => id.to_string(),
            };
            let owner = Owner::configured(None, &format!("{}_ab12", id_of(own)));
            let owner = (!own.is_empty()).then_some(&owner);
            let [sender_as_folder, party_as_folder] = as_folder;
            let sender_id = write(sender, sender_as_folder);
            let (payer_id, receiver_id) = (write("payer", party_as_folder), write("receiver", party_as_folder));
            let towards = |payer: &str, receiver: &str, owner: Option<&Owner>| {
                get_transfer_prefix(&transfer_xml("", "", "", (payer, receiver)), owner, Some(&sender_id))
            };
            let side = |role: &str| match role {
                "payer" => Some("[转账收款]"),
                "receiver" => Some("[转账]"),
                _ => None,
            };
            let decided = side(sender).or_else(|| side(own));
            let want = decided.unwrap_or("[转账]");
            proptest::prop_assert_eq!(towards(&payer_id, &receiver_id, owner), want);
            if decided.is_some() {
                proptest::prop_assert_ne!(towards(&receiver_id, &payer_id, owner), want);
            }
            if side(sender).is_some() && as_folder == [false, false] {
                proptest::prop_assert_eq!(towards(&payer_id, &receiver_id, None), want);
            }
        }

        /// 任意转账的双方读得出来；缺一方，或者是别的 `<type>` 时读不出。整条转义过的也一样。
        #[test]
        fn any_parties_read_back(
            payer in "(wxid_[a-z0-9]{1,8})?",
            receiver in "([a-z][a-z0-9_-]{5,10})?",
            ty in proptest::sample::select(&["2000", "2001", "5"][..]),
        ) {
            let xml = transfer_xml("1", "￥1.00", "", (&payer, &receiver))
                .replace("<type>2000</type>", &format!("<type>{ty}</type>"));
            let want = (ty == "2000" && !payer.is_empty() && !receiver.is_empty())
                .then_some((payer, receiver));
            proptest::prop_assert_eq!(&transfer_parties(&xml), &want);
            proptest::prop_assert_eq!(transfer_parties(&samples::Form::Named.write(&xml)), want);
        }
    }
}
