//! Deciding whether a rule matches a message.

use crate::contacts::fold;
use mailcrane_store::{MessageHeader, NewRule, RuleCondition};

/// What conditions look at, prepared once per message (folded text).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageFacts {
    from: String,
    to_cc: String,
    subject: String,
    has_attachment: bool,
    list_id: Option<String>,
    age_secs: i64,
    new_mail: bool,
    /// The From address alone (never the display name), lower case with an
    /// A-label domain, for the exact conditions (#3017); `None` when the
    /// message has none or it isn't a usable address.
    from_addr: Option<String>,
    /// The From address's domain, normalised, also when its local part
    /// isn't one `from_addr` takes (a quoted one with a space, #3017).
    from_domain: Option<String>,
}

impl MessageFacts {
    /// `new_mail`: rules on newly arriving mail, where "older than" never
    /// matches.
    pub fn new(header: &MessageHeader, list_id: Option<&str>, now: i64, new_mail: bool) -> Self {
        let d = &header.details;
        let from = format!(
            "{} {}",
            d.from_name.as_deref().unwrap_or_default(),
            d.from_addr.as_deref().unwrap_or_default()
        );
        let mut to_cc = json_string_values(&d.to_json);
        to_cc.extend(json_string_values(&d.cc_json));
        Self {
            from: fold(&from),
            to_cc: fold(&to_cc.join(" \u{1f} ")),
            subject: fold(&d.subject),
            has_attachment: d.has_attachments,
            list_id: list_id.map(str::to_ascii_lowercase),
            age_secs: now.saturating_sub(d.date),
            new_mail,
            from_addr: d
                .from_addr
                .as_deref()
                .and_then(|a| crate::blocked::normalize(crate::blocked::BlockKind::Address, a)),
            from_domain: d
                .from_addr
                .as_deref()
                .and_then(crate::blocked::address_domain),
        }
    }
}

fn one(c: &RuleCondition, f: &MessageFacts) -> bool {
    let contains = |hay: &str, needle: &str| {
        let n = fold(needle.trim());
        !n.is_empty() && hay.contains(&n)
    };
    match c {
        RuleCondition::From(v) => contains(&f.from, v),
        RuleCondition::ToCc(v) => contains(&f.to_cc, v),
        RuleCondition::Subject(v) => contains(&f.subject, v),
        RuleCondition::HasAttachment => f.has_attachment,
        RuleCondition::ListId(v) => list_id_matches(v, f.list_id.as_deref()),
        RuleCondition::OlderThanDays(days) => {
            !f.new_mail && f.age_secs > i64::from(*days).saturating_mul(86_400)
        }
        // The block list's values are stored normalised (#3017).
        RuleCondition::FromAddress(v) => f.from_addr.as_deref() == Some(v.as_str()),
        RuleCondition::FromDomain(v) => f
            .from_domain
            .as_deref()
            .is_some_and(|from| crate::blocked::domain_in(from, v)),
    }
}

/// Whether any of `conditions` matches, as a Match any rule would: the
/// block list (#3017).
pub(crate) fn any_matches(conditions: &[RuleCondition], facts: &MessageFacts) -> bool {
    conditions.iter().any(|c| one(c, facts))
}

/// A List-Id condition: the text, without surrounding space or angle
/// brackets, is somewhere in the message's list id (#1366), ignoring case,
/// like the other "Contains" conditions. The stored id is the part inside
/// the brackets (RFC 2919), ASCII and lower-case, so the text is lower-cased
/// as ASCII too. Empty text never matches.
fn list_id_matches(text: &str, list_id: Option<&str>) -> bool {
    let want = text
        .trim()
        .trim_start_matches('<')
        .trim_end_matches('>')
        .to_ascii_lowercase();
    !want.is_empty() && list_id.is_some_and(|id| id.contains(want.as_str()))
}

/// Whether `rule` matches. A rule without conditions or actions never
/// matches (so an empty rule can't move all mail).
pub fn evaluate(rule: &NewRule, facts: &MessageFacts) -> bool {
    if rule.conditions.is_empty() || rule.actions.is_empty() {
        return false;
    }
    if rule.match_all {
        rule.conditions.iter().all(|c| one(c, facts))
    } else {
        rule.conditions.iter().any(|c| one(c, facts))
    }
}

/// Every string value in a JSON text (keys left out), unescaped. Enough
/// for the store's `[{"name": …, "email": …}]` address lists.
fn json_string_values(json: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = json.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '"' {
            continue;
        }
        let mut s = String::new();
        while let Some(c) = chars.next() {
            match c {
                '"' => break,
                '\\' => match chars.next() {
                    Some('u') => {
                        let hex: String = chars.by_ref().take(4).collect();
                        if let Some(ch) =
                            u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32)
                        {
                            s.push(ch);
                        }
                    }
                    Some(other) => s.push(other),
                    None => break,
                },
                other => s.push(other),
            }
        }
        // A string followed by `:` is a key.
        while chars.peek().is_some_and(|c| c.is_whitespace()) {
            chars.next();
        }
        if chars.peek() != Some(&':') {
            out.push(s);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use mailcrane_store::{BodyState, Flags, FolderId, MessageId, NewMessageHeader, RuleAction};

    const NOW: i64 = 1_795_550_400;

    fn header(
        from: (&str, &str),
        to: &str,
        subject: &str,
        attach: bool,
        date: i64,
    ) -> MessageHeader {
        MessageHeader {
            id: MessageId(1),
            details: NewMessageHeader {
                folder_id: FolderId(1),
                uid: 1,
                message_id_header: None,
                in_reply_to: None,
                references_json: "[]".into(),
                thread_id: None,
                subject: subject.into(),
                from_name: Some(from.0.into()),
                from_addr: Some(from.1.into()),
                to_json: to.into(),
                cc_json: "[]".into(),
                date,
                internal_date: date,
                size: 1,
                flags: Flags::default(),
                keywords_json: "[]".into(),
                has_attachments: attach,
                snippet: String::new(),
                attachment_names: None,
            },
            body_state: BodyState::None,
            local_keywords_json: "[]".into(),
            priority: Default::default(),
            unreadable: false,
        }
    }

    fn rule(match_all: bool, conditions: Vec<RuleCondition>) -> NewRule {
        NewRule {
            account_id: None,
            name: "r".into(),
            enabled: true,
            match_all,
            stop_processing: false,
            conditions,
            actions: vec![RuleAction::MarkRead],
        }
    }

    fn facts(new_mail: bool) -> MessageFacts {
        let h = header(
            ("Élodie Martin", "news@Shop.example"),
            r#"[{"name":"Team \"A\"","email":"team@work.example"},{"name":null,"email":"bob@example.net"}]"#,
            "Your WEEKLY Résumé",
            true,
            NOW - 10 * 86_400,
        );
        MessageFacts::new(&h, Some("Deals.Shop.Example"), NOW, new_mail)
    }

    #[test]
    fn each_condition() {
        let f = facts(false);
        let yes = |c: RuleCondition| evaluate(&rule(true, vec![c]), &f);
        assert!(yes(RuleCondition::From("elodie".into())));
        assert!(yes(RuleCondition::From("SHOP.EXAMPLE".into())));
        assert!(!yes(RuleCondition::From("work".into())));
        assert!(yes(RuleCondition::ToCc("team@work".into())));
        assert!(yes(RuleCondition::ToCc("team \"a\"".into())));
        assert!(yes(RuleCondition::ToCc("bob@".into())));
        assert!(
            !yes(RuleCondition::ToCc("email".into())),
            "keys aren't searched"
        );
        assert!(yes(RuleCondition::Subject("weekly resume".into())));
        assert!(!yes(RuleCondition::Subject("monthly".into())));
        assert!(yes(RuleCondition::HasAttachment));
        assert!(yes(RuleCondition::ListId("<deals.shop.example>".into())));
        // #1366: "Contains", like the other text conditions.
        assert!(yes(RuleCondition::ListId("shop.example".into())));
        assert!(!yes(RuleCondition::ListId("other".into())));
        assert!(yes(RuleCondition::OlderThanDays(7)));
        assert!(!yes(RuleCondition::OlderThanDays(30)));
        // Empty text never matches.
        assert!(!yes(RuleCondition::Subject("  ".into())));
    }

    fn from(addr: Option<&str>, name: &str) -> MessageFacts {
        let mut h = header((name, ""), "[]", "s", false, NOW);
        h.details.from_addr = addr.map(str::to_owned);
        MessageFacts::new(&h, None, NOW, true)
    }

    /// #3017: the exact From conditions, from the test's own table of
    /// (From address, display name, condition, matches).
    #[test]
    fn exact_from_address_and_domain() {
        // As stored: the block list keeps its values normalised.
        use crate::blocked::{normalize, BlockKind};
        let address = |a: &str| {
            RuleCondition::FromAddress(normalize(BlockKind::Address, a).unwrap_or_default())
        };
        let domain = |d: &str| {
            RuleCondition::FromDomain(normalize(BlockKind::Domain, d).unwrap_or_default())
        };
        let table: &[(Option<&str>, &str, RuleCondition, bool)] = &[
            (
                Some("ann@example.org"),
                "",
                address("ann@example.org"),
                true,
            ),
            (
                Some("Ann@Example.ORG"),
                "",
                address("ann@example.org"),
                true,
            ),
            (
                Some("ann@example.org"),
                "",
                address("ANN@example.org"),
                true,
            ),
            // Exact, never "contains".
            (
                Some("joann@example.org"),
                "",
                address("ann@example.org"),
                false,
            ),
            (
                Some("ann@example.org.evil"),
                "",
                address("ann@example.org"),
                false,
            ),
            (
                Some("ann+news@example.org"),
                "",
                address("ann@example.org"),
                false,
            ),
            (
                Some("ann+news@example.org"),
                "",
                address("ann+news@example.org"),
                true,
            ),
            // The display name never counts.
            (
                Some("eve@evil.example"),
                "ann@example.org",
                address("ann@example.org"),
                false,
            ),
            (
                Some("eve@evil.example"),
                "x@example.org",
                domain("example.org"),
                false,
            ),
            (None, "ann@example.org", address("ann@example.org"), false),
            (None, "", domain("example.org"), false),
            (Some(""), "", address(""), false),
            (Some("a@example.org"), "", domain("example.org"), true),
            (Some("b@mail.example.org"), "", domain("example.org"), true),
            (Some("b@MAIL.Example.Org"), "", domain("example.org"), true),
            (Some("a@notexample.org"), "", domain("example.org"), false),
            (Some("a@example.org.au"), "", domain("example.org"), false),
            (Some("a@org"), "", domain("example.org"), false),
            (Some("a@example.org"), "", domain("mail.example.org"), false),
            (Some("a@example.org"), "", domain(""), false),
            // A quoted local part (RFC 5322 §3.4.1) is no exact address, but
            // its domain is blocked all the same, as on the server.
            (
                Some("\"a b\"@spam.example"),
                "",
                domain("spam.example"),
                true,
            ),
            (
                Some("\"x,y\"@mail.spam.example"),
                "",
                domain("spam.example"),
                true,
            ),
            (
                Some("\"a b\"@spam.example"),
                "",
                address("a b@spam.example"),
                false,
            ),
            // An IDN domain in Unicode and punycode is the same entry.
            (
                Some("a@bücher.example"),
                "",
                domain("xn--bcher-kva.example"),
                true,
            ),
            (
                Some("a@xn--bcher-kva.example"),
                "",
                domain("bücher.example"),
                true,
            ),
            (
                Some("a@shop.BÜCHER.example"),
                "",
                domain("bücher.example"),
                true,
            ),
            (
                Some("ann@bücher.example"),
                "",
                address("ann@xn--bcher-kva.example"),
                true,
            ),
            // A trailing dot on the stored domain changes nothing.
            (Some("a@example.org"), "", domain("example.org."), true),
        ];
        for (addr, name, condition, want) in table {
            let f = from(*addr, name);
            assert_eq!(
                evaluate(&rule(true, vec![condition.clone()]), &f),
                *want,
                "{addr:?} {name:?} {condition:?}"
            );
        }
    }

    /// #1366: the match table, from RFC 2919 (the id is inside `<>`) and
    /// the "Contains" label.
    #[test]
    fn a_list_id_condition_contains() {
        let id = Some("qalist.example.net");
        for text in [
            "qalist",
            "EXAMPLE.NET",
            "<qalist.example.net>",
            "  qalist.example.net ",
            "<qalist",
            "qalist.example.net>",
            "QAList.Example.NET",
        ] {
            assert!(list_id_matches(text, id), "{text:?}");
        }
        for text in ["other", "", "  ", "<>", "qalist.example.net.au", "*", "é"] {
            assert!(!list_id_matches(text, id), "{text:?}");
        }
        for text in ["qalist", "e"] {
            assert!(!list_id_matches(text, None), "no List-Id: {text:?}");
        }
    }

    /// The List-Id arm before #1366, kept as the reference: exact match.
    fn old_exact(text: &str, list_id: Option<&str>) -> bool {
        let want = text
            .trim()
            .trim_start_matches('<')
            .trim_end_matches('>')
            .to_ascii_lowercase();
        !want.is_empty() && list_id == Some(want.as_str())
    }

    proptest::proptest! {
        /// #1366: every saved text that matched a list id before still
        /// matches it.
        #[test]
        fn a_saved_list_id_rule_keeps_its_matches(
            text in "[ \t<]{0,2}[A-Za-z0-9._+=<>-]{0,24}[ \t>]{0,2}",
            id in "[a-z0-9._+=-]{0,24}",
        ) {
            if old_exact(&text, Some(&id)) {
                proptest::prop_assert!(list_id_matches(&text, Some(&id)));
            }
        }

        /// #1366: the text anywhere in an id, in any case, with or without
        /// brackets and space, matches; the old rule's exact id is the
        /// case with nothing around it.
        #[test]
        fn part_of_a_list_id_matches(
            before in "[a-z0-9.-]{0,8}",
            part in "[a-z0-9._+=-]{1,20}",
            after in "[a-z0-9.-]{0,8}",
            upper in proptest::collection::vec(proptest::bool::ANY, 20),
            open in proptest::bool::ANY,
            close in proptest::bool::ANY,
            pad in "[ \t]{0,2}",
        ) {
            let id = format!("{before}{part}{after}");
            let cased: String = part
                .chars()
                .zip(upper.iter().copied())
                .map(|(c, up)| if up { c.to_ascii_uppercase() } else { c })
                .collect();
            let text = format!(
                "{pad}{}{cased}{}{pad}",
                if open { "<" } else { "" },
                if close { ">" } else { "" }
            );
            proptest::prop_assert!(list_id_matches(&text, Some(&id)), "{text:?} {id:?}");
            proptest::prop_assert_eq!(
                old_exact(&text, Some(&id)),
                before.is_empty() && after.is_empty()
            );
        }
    }

    #[test]
    fn older_than_never_matches_new_mail() {
        let f = facts(true);
        assert!(!evaluate(
            &rule(true, vec![RuleCondition::OlderThanDays(1)]),
            &f
        ));
    }

    #[test]
    fn all_and_any() {
        let f = facts(false);
        let hit = RuleCondition::From("shop".into());
        let miss = RuleCondition::Subject("invoice".into());
        assert!(!evaluate(&rule(true, vec![hit.clone(), miss.clone()]), &f));
        assert!(evaluate(&rule(false, vec![hit.clone(), miss.clone()]), &f));
        assert!(!evaluate(&rule(false, vec![miss]), &f));
        assert!(!evaluate(&rule(true, vec![]), &f), "no conditions: never");
        let mut no_actions = rule(true, vec![hit]);
        no_actions.actions.clear();
        assert!(!evaluate(&no_actions, &f), "no actions: never");
    }
}
