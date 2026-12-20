//! Values to suggest for a rule's text conditions, taken from stored mail
//! (#2332): senders and their domains, the account's own and its
//! correspondents' addresses, List-Ids and recurring subjects. Read only.
//!
//! Every value comes from received mail, so any sender writes it: the app
//! shows it through the FFI's display filters, and it is data, never
//! instructions.

use super::domain_of;
use crate::contacts::fold;
use crate::threading::strip_reply_prefixes;
use mailcrane_store::{AccountId, Store, StoreError};
use std::collections::{HashMap, HashSet};

/// The condition a value is suggested for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SuggestField {
    From,
    ToOrCc,
    Subject,
    ListId,
}

/// One suggested value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValueSuggestion {
    /// What picking it fills in, as the engine will compare it.
    pub value: String,
    /// The display name: a correspondent's as stored, the account's own and
    /// its identities' as shown (`shown_display_name`, #1831; one that
    /// cleans to nothing takes another row's name for the same address);
    /// empty when there is none.
    pub name: String,
    /// Messages it was seen on (0 for the account's own addresses).
    pub messages: u32,
    /// The newest of their dates (Unix seconds).
    pub newest: i64,
}

/// Most values one call returns.
pub const MAX_SUGGESTIONS: u32 = 50;
/// Longer values are never suggested.
pub const MAX_VALUE_CHARS: usize = 200;
/// How many of the newest messages the subject suggestions look at.
pub const SUBJECT_SCAN: u32 = 2_000;
/// Most `@domain` entries for a From field.
const MAX_DOMAINS: usize = 3;

/// Up to `limit` (clamped to 1..=50) values for `field` from the mail of
/// `account` (`None`: every account's, merged by value). With an empty
/// `prefix` the top values; otherwise those whose folded text contains the
/// folded prefix (case and accents ignored, as the engine matches).
/// Values are merged as the engine compares them (folded), each offered as
/// its newest row's text. Only values `offered` accepts are suggested (the
/// caller leaves out text it can't show as it is compared, such as hidden
/// characters); they are left out before the cut to `limit`, and still
/// count toward a domain's total.
pub fn suggest_values(
    store: &Store,
    account: Option<AccountId>,
    field: SuggestField,
    prefix: &str,
    limit: u32,
    offered: &dyn Fn(&str) -> bool,
) -> Result<Vec<ValueSuggestion>, StoreError> {
    let limit = usize::try_from(limit.clamp(1, MAX_SUGGESTIONS)).unwrap_or(1);
    let mut out = match field {
        SuggestField::From => senders(store, account, prefix, limit, offered)?,
        SuggestField::ToOrCc => recipients(store, account, prefix, offered)?,
        SuggestField::ListId => list_ids(store, account, prefix, offered)?,
        SuggestField::Subject => subjects(store, account, prefix, offered)?,
    };
    out.truncate(limit);
    Ok(out)
}

/// A value that may be suggested: something left after trimming, and not
/// too long.
fn usable(value: &str) -> bool {
    !value.is_empty() && value.chars().count() <= MAX_VALUE_CHARS
}

/// Whether `value` contains the folded prefix (always, for an empty one).
fn wants(folded_prefix: &str, value: &str) -> bool {
    folded_prefix.is_empty() || fold(value).contains(folded_prefix)
}

/// Most messages first, the newest breaking ties, then by value so the
/// order is stable.
fn rank(list: &mut [ValueSuggestion]) {
    list.sort_by(|a, b| {
        b.messages
            .cmp(&a.messages)
            .then(b.newest.cmp(&a.newest))
            .then_with(|| a.value.cmp(&b.value))
    });
}

/// Rows merged by folded value, as the engine compares them: counts and the
/// newest date from every row, the name of the newest row that has one, and
/// as the value the newest text `offered` accepts. A group with no such text
/// is left out, so a refused row can't hide the clean ones it folds with.
/// Values that aren't usable are left out.
fn merge(
    rows: impl IntoIterator<Item = ValueSuggestion>,
    offered: &dyn Fn(&str) -> bool,
) -> Vec<ValueSuggestion> {
    let mut at: HashMap<String, usize> = HashMap::new();
    // Each group, with the date of the offered text it holds, if any.
    let mut out: Vec<(ValueSuggestion, Option<i64>)> = Vec::new();
    for row in rows {
        if !usable(&row.value) {
            continue;
        }
        let ok = offered(&row.value);
        let key = fold(&row.value);
        let Some(&i) = at.get(&key) else {
            at.insert(key, out.len());
            let date = ok.then_some(row.newest);
            out.push((row, date));
            continue;
        };
        let Some((seen, offered_at)) = out.get_mut(i) else {
            continue;
        };
        seen.messages = seen.messages.saturating_add(row.messages);
        let newer = row.newest > seen.newest;
        if newer {
            seen.newest = row.newest;
        }
        if ok && offered_at.is_none_or(|d| row.newest > d) {
            seen.value.clone_from(&row.value);
            *offered_at = Some(row.newest);
        }
        if !row.name.is_empty() && (newer || seen.name.is_empty()) {
            seen.name = row.name;
        }
    }
    out.into_iter()
        .filter_map(|(s, offered_at)| offered_at.map(|_| s))
        .collect()
}

/// Sender addresses, then up to 3 `@domain` entries for the matched
/// senders' domains (first, for a prefix starting with `@`).
fn senders(
    store: &Store,
    account: Option<AccountId>,
    prefix: &str,
    limit: usize,
    offered: &dyn Fn(&str) -> bool,
) -> Result<Vec<ValueSuggestion>, StoreError> {
    let rows: Vec<ValueSuggestion> = store
        .rule_sender_stats(account)?
        .into_iter()
        .map(|s| ValueSuggestion {
            value: s.value.trim().to_lowercase(),
            name: s.name.unwrap_or_default(),
            messages: s.messages,
            newest: s.newest,
        })
        .collect();
    let all = merge(rows.iter().cloned(), &|_| true);
    // Every domain with all the mail from it, matched or offered sender or
    // not.
    let domains = merge(
        all.iter().filter_map(|s| {
            Some(ValueSuggestion {
                value: domain_of(&s.value)?,
                name: String::new(),
                messages: s.messages,
                newest: s.newest,
            })
        }),
        offered,
    );
    let p = fold(prefix.trim());
    let mut matched: Vec<ValueSuggestion> = merge(rows, offered)
        .into_iter()
        .filter(|s| wants(&p, &s.value))
        .collect();
    rank(&mut matched);
    let wanted: HashSet<String> = matched
        .iter()
        .filter_map(|s| domain_of(&s.value))
        .map(|d| fold(&d))
        .collect();
    let mut domains: Vec<ValueSuggestion> = domains
        .into_iter()
        .filter(|d| wanted.contains(&fold(&d.value)))
        .collect();
    rank(&mut domains);
    domains.truncate(MAX_DOMAINS);
    if prefix.trim_start().starts_with('@') {
        domains.extend(matched);
        return Ok(domains);
    }
    // Room for the domains after the senders, keeping one sender at least.
    let room = limit.saturating_sub(domains.len()).max(1);
    matched.truncate(room);
    matched.extend(domains);
    Ok(matched)
}

/// The account's own addresses (identity aliases included), then the
/// correspondents it has written to or heard from.
fn recipients(
    store: &Store,
    account: Option<AccountId>,
    prefix: &str,
    offered: &dyn Fn(&str) -> bool,
) -> Result<Vec<ValueSuggestion>, StoreError> {
    let p = fold(prefix.trim());
    // The name as the app shows it everywhere else (#1831): a name stored
    // before #1775, or a server's identity name, can carry bidi controls.
    let own_row = |email: &str, name: &str| ValueSuggestion {
        value: email.trim().to_lowercase(),
        name: crate::account::display_name::shown_display_name(name),
        messages: 0,
        newest: 0,
    };
    let mut own_rows = Vec::new();
    for a in store.list_accounts()? {
        if account.is_some_and(|want| want != a.id) {
            continue;
        }
        own_rows.push(own_row(&a.details.email, &a.details.display_name));
        for i in store.jmap_identities(a.id)? {
            // `*@domain` is a pattern, not an address to fill in.
            if !i.email.starts_with("*@") {
                own_rows.push(own_row(&i.email, &i.name));
            }
        }
    }
    let own = merge(own_rows, offered);
    let mut others = merge(
        store
            .list_correspondents(account)?
            .into_iter()
            .map(|c| ValueSuggestion {
                value: c.email.trim().to_lowercase(),
                name: c.name,
                messages: c.sent_to_count.saturating_add(c.received_from_count),
                newest: c.last_seen_at,
            }),
        offered,
    );
    let own_keys: HashSet<String> = own.iter().map(|o| fold(&o.value)).collect();
    others.retain(|c| !own_keys.contains(&fold(&c.value)));
    rank(&mut others);
    let mut out: Vec<ValueSuggestion> = own.into_iter().filter(|o| wants(&p, &o.value)).collect();
    out.extend(others.into_iter().filter(|c| wants(&p, &c.value)));
    Ok(out)
}

/// Distinct stored List-Ids, by message count.
fn list_ids(
    store: &Store,
    account: Option<AccountId>,
    prefix: &str,
    offered: &dyn Fn(&str) -> bool,
) -> Result<Vec<ValueSuggestion>, StoreError> {
    // As the engine reads a List-Id condition: without brackets.
    let p = fold(
        prefix
            .trim()
            .trim_start_matches('<')
            .trim_end_matches('>')
            .trim(),
    );
    let mut out: Vec<ValueSuggestion> = merge(
        store
            .rule_list_id_stats(account)?
            .into_iter()
            .map(|s| ValueSuggestion {
                value: s.value.trim().to_owned(),
                name: String::new(),
                messages: s.messages,
                newest: s.newest,
            }),
        offered,
    )
    .into_iter()
    .filter(|s| wants(&p, &s.value))
    .collect();
    rank(&mut out);
    Ok(out)
}

/// Subjects of the newest 2,000 messages without reply prefixes, grouped as
/// the rule engine compares them (case and accents folded, whitespace kept),
/// so a rule with the offered value matches every message counted; each
/// offered as its newest message's subject. With an empty prefix, only
/// those seen on 2 or more messages.
fn subjects(
    store: &Store,
    account: Option<AccountId>,
    prefix: &str,
    offered: &dyn Fn(&str) -> bool,
) -> Result<Vec<ValueSuggestion>, StoreError> {
    let p = fold(prefix.trim());
    let rows = store
        .rule_recent_subjects(account, SUBJECT_SCAN)?
        .into_iter()
        .map(|(subject, date)| ValueSuggestion {
            value: strip_reply_prefixes(&subject).to_owned(),
            name: String::new(),
            messages: 1,
            newest: date,
        });
    let mut out: Vec<ValueSuggestion> = merge(rows, offered)
        .into_iter()
        .filter(|g| {
            if p.is_empty() {
                g.messages >= 2
            } else {
                wants(&p, &g.value)
            }
        })
        .collect();
    rank(&mut out);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mailcrane_store::{
        Flags, FolderId, IdentityChange, NewAccount, NewFolder, NewMessageHeader, Security,
        StoredIdentity,
    };

    fn account(store: &Store, email: &str) -> AccountId {
        store
            .insert_account(&NewAccount {
                display_name: "Me".into(),
                email: email.into(),
                imap_host: "imap.example.org".into(),
                imap_port: 993,
                imap_security: Security::Tls,
                smtp_host: "smtp.example.org".into(),
                smtp_port: 465,
                smtp_security: Security::Tls,
                username: email.into(),
            })
            .expect("account")
    }

    fn folder(store: &Store, account: AccountId) -> FolderId {
        store
            .upsert_folder(&NewFolder {
                account_id: account,
                remote_name: "INBOX".into(),
                display_name: "Inbox".into(),
                delimiter: Some("/".into()),
                role: None,
                uidvalidity: None,
                uidnext: None,
                highestmodseq: None,
                is_subscribed: true,
                selectable: true,
                virtual_role: None,
            })
            .expect("folder")
    }

    struct Msg<'a> {
        name: Option<&'a str>,
        addr: Option<&'a str>,
        subject: &'a str,
        date: i64,
        list_id: Option<&'a str>,
    }

    fn msg<'a>(name: &'a str, addr: &'a str, subject: &'a str, date: i64) -> Msg<'a> {
        Msg {
            name: Some(name),
            addr: Some(addr),
            subject,
            date,
            list_id: None,
        }
    }

    fn add(store: &Store, folder: FolderId, uid: u32, m: &Msg<'_>) {
        add_as(
            store,
            folder,
            uid,
            m,
            &format!("m{uid}.{}@example.net", folder.0),
        );
    }

    /// [`add`] with the Message-ID given, for copies of one message.
    fn add_as(store: &Store, folder: FolderId, uid: u32, m: &Msg<'_>, message_id: &str) {
        let h = NewMessageHeader {
            folder_id: folder,
            uid,
            message_id_header: Some(message_id.to_owned()),
            in_reply_to: None,
            references_json: "[]".into(),
            thread_id: None,
            subject: m.subject.into(),
            from_name: m.name.map(Into::into),
            from_addr: m.addr.map(Into::into),
            to_json: "[]".into(),
            cc_json: "[]".into(),
            date: m.date,
            internal_date: m.date,
            size: 1,
            flags: Flags::default(),
            keywords_json: "[]".into(),
            has_attachments: false,
            snippet: String::new(),
            attachment_names: None,
        };
        let list: Vec<(u32, String)> = m.list_id.map(|l| (uid, l.to_owned())).into_iter().collect();
        store
            .store_header_batch(folder, &[h], &list, &[])
            .expect("stored");
    }

    fn values(list: &[ValueSuggestion]) -> Vec<(&str, u32)> {
        list.iter()
            .map(|s| (s.value.as_str(), s.messages))
            .collect()
    }

    /// The fixture: two accounts, senders at example.org, example.com and
    /// example.net. Counts below are written by hand from these rows.
    fn fixture() -> (Store, AccountId, AccountId) {
        let store = Store::open_in_memory().expect("store");
        let a = account(&store, "me@example.org");
        let b = account(&store, "other@example.com");
        let fa = folder(&store, a);
        let fb = folder(&store, b);
        let rows = [
            msg("Zoë", "Zoë@Example.org", "Weekly report", 100),
            msg("Zoë Old", "zoë@example.org", "Re: Weekly report", 90),
            msg("Ana", "ana@example.org", "AW: Fwd: Weekly  report", 80),
            msg("Bob", "bob@example.com", "Lunch", 70),
            msg("Bob", "bob@example.com", "Invoice 12", 60),
            msg("", "noreply@example.net", "Invoice 13", 50),
        ];
        for (i, m) in rows.iter().enumerate() {
            add(&store, fa, u32::try_from(i).expect("uid") + 1, m);
        }
        // Account B shares a sender with A.
        add(
            &store,
            fb,
            1,
            &msg("Bob B", "bob@example.com", "Hello", 200),
        );
        (store, a, b)
    }

    #[test]
    fn senders_with_counts_names_and_domains() {
        let (store, a, b) = fixture();
        let got =
            suggest_values(&store, Some(a), SuggestField::From, "", 50, &|_| true).expect("ok");
        assert_eq!(
            values(&got),
            [
                ("zoë@example.org", 2),
                ("bob@example.com", 2),
                ("ana@example.org", 1),
                ("noreply@example.net", 1),
                ("@example.org", 3),
                ("@example.com", 2),
                ("@example.net", 1),
            ]
        );
        assert_eq!(got[0].name, "Zoë", "the newest message's name");
        assert_eq!(got[0].newest, 100);
        // Account B alone.
        let got =
            suggest_values(&store, Some(b), SuggestField::From, "", 50, &|_| true).expect("ok");
        assert_eq!(values(&got), [("bob@example.com", 1), ("@example.com", 1)]);
        assert_eq!(got[0].name, "Bob B");
        // Every account: merged once by value.
        let got =
            suggest_values(&store, None, SuggestField::From, "bob", 50, &|_| true).expect("ok");
        assert_eq!(values(&got), [("bob@example.com", 3), ("@example.com", 3)]);
        assert_eq!(got[0].name, "Bob B", "the newest across accounts");
    }

    #[test]
    fn a_prefix_is_folded_and_contained() {
        let (store, a, _) = fixture();
        let got =
            suggest_values(&store, Some(a), SuggestField::From, "Zoe", 50, &|_| true).expect("ok");
        assert_eq!(values(&got), [("zoë@example.org", 2), ("@example.org", 3)]);
        // `@` lists domains first.
        let got = suggest_values(
            &store,
            Some(a),
            SuggestField::From,
            "@EXAMPLE.",
            50,
            &|_| true,
        )
        .expect("ok");
        assert_eq!(
            values(&got),
            [
                ("@example.org", 3),
                ("@example.com", 2),
                ("@example.net", 1),
                ("zoë@example.org", 2),
                ("bob@example.com", 2),
                ("ana@example.org", 1),
                ("noreply@example.net", 1),
            ]
        );
        assert!(
            suggest_values(&store, Some(a), SuggestField::From, "nobody", 50, &|_| true)
                .expect("ok")
                .is_empty()
        );
    }

    #[test]
    fn the_limit_is_clamped_and_keeps_room_for_domains() {
        let (store, a, _) = fixture();
        let got =
            suggest_values(&store, Some(a), SuggestField::From, "", 0, &|_| true).expect("ok");
        assert_eq!(values(&got), [("zoë@example.org", 2)], "0 is 1");
        let got =
            suggest_values(&store, Some(a), SuggestField::From, "", 3, &|_| true).expect("ok");
        assert_eq!(
            values(&got),
            [
                ("zoë@example.org", 2),
                ("@example.org", 3),
                ("@example.com", 2)
            ]
        );
        let got = suggest_values(
            &store,
            Some(a),
            SuggestField::Subject,
            "i",
            u32::MAX,
            &|_| true,
        )
        .expect("ok");
        assert!(got.len() <= 50);
    }

    #[test]
    fn senders_without_a_usable_domain() {
        let store = Store::open_in_memory().expect("store");
        let a = account(&store, "me@example.org");
        let f = folder(&store, a);
        let long = format!("{}@example.org", "x".repeat(200));
        let rows = [
            Msg {
                name: Some("Nobody"),
                addr: None,
                subject: "s",
                date: 1,
                list_id: None,
            },
            msg("Local", "postmaster", "s", 2),
            msg("At end", "broken@", "s", 3),
            msg("Blank", "   ", "s", 4),
            msg("Long", &long, "s", 5),
        ];
        for (i, m) in rows.iter().enumerate() {
            add(&store, f, u32::try_from(i).expect("uid") + 1, m);
        }
        let got =
            suggest_values(&store, Some(a), SuggestField::From, "", 50, &|_| true).expect("ok");
        assert_eq!(values(&got), [("broken@", 1), ("postmaster", 1)]);
    }

    #[test]
    fn subjects_grouped_without_reply_prefixes() {
        let (store, a, _) = fixture();
        // Empty prefix: only subjects seen on 2 or more messages.
        let got =
            suggest_values(&store, Some(a), SuggestField::Subject, "", 50, &|_| true).expect("ok");
        // Whitespace counts, as the engine compares it: the two-space
        // subject is a group of its own.
        assert_eq!(values(&got), [("Weekly report", 2)]);
        let got = suggest_values(
            &store,
            Some(a),
            SuggestField::Subject,
            "invoice",
            50,
            &|_| true,
        )
        .expect("ok");
        assert_eq!(values(&got), [("Invoice 12", 1), ("Invoice 13", 1)]);
    }

    /// Review of #2339: a subject suggestion counts what a rule with its
    /// value matches, whatever the case, accents and spacing.
    #[test]
    fn a_subject_counts_what_its_rule_matches() {
        let store = Store::open_in_memory().expect("store");
        let a = account(&store, "me@example.org");
        let f = folder(&store, a);
        let rows = [
            msg("A", "a@example.org", "Résumé  weekly", 9),
            msg("A", "a@example.org", "Re: RESUME  weekly", 8),
            msg("A", "a@example.org", "résumé weekly", 7),
            msg("A", "a@example.org", "Fwd: Résumé weekly", 6),
            msg("A", "a@example.org", "Résumé\tweekly", 5),
        ];
        for (i, m) in rows.iter().enumerate() {
            add(&store, f, u32::try_from(i).expect("uid") + 1, m);
        }
        let got = suggest_values(
            &store,
            Some(a),
            SuggestField::Subject,
            "weekly",
            50,
            &|_| true,
        )
        .expect("ok");
        assert_eq!(
            values(&got),
            [
                ("Résumé  weekly", 2),
                ("résumé weekly", 2),
                ("Résumé\tweekly", 1)
            ]
        );
        for s in &got {
            let rule = crate::rules::NewRule {
                account_id: None,
                name: String::new(),
                enabled: true,
                match_all: true,
                stop_processing: false,
                conditions: vec![mailcrane_store::RuleCondition::Subject(s.value.clone())],
                actions: Vec::new(),
            };
            let p = crate::rules::preview(&store, &rule, f, 100, 0).expect("preview");
            assert_eq!(p.matched, s.messages, "{:?}", s.value);
        }
    }

    /// Review of #2339: senders merge as the engine folds them, offered as
    /// the newest text; values `offered` refuses go before the limit and
    /// still count toward their domain.
    #[test]
    fn senders_merge_folded_and_refused_ones_go_first() {
        let store = Store::open_in_memory().expect("store");
        let a = account(&store, "me@example.org");
        let f = folder(&store, a);
        let rows = [
            msg("Z", "zoe@example.org", "s", 9),
            msg("Z", "ZOË@example.org", "s", 8),
            msg("Z", "zoe@example.org", "s", 7),
            msg("X", "zz-hidden@example.org", "s", 6),
            msg("X", "zz-hidden@example.org", "s", 5),
            msg("X", "zz-hidden@example.org", "s", 4),
            msg("X", "zz-hidden@example.org", "s", 3),
        ];
        for (i, m) in rows.iter().enumerate() {
            add(&store, f, u32::try_from(i).expect("uid") + 1, m);
        }
        let refuse = |v: &str| !v.contains("hidden");
        let got = suggest_values(&store, Some(a), SuggestField::From, "z", 1, &refuse).expect("ok");
        assert_eq!(values(&got), [("zoe@example.org", 3)]);
        let got =
            suggest_values(&store, Some(a), SuggestField::From, "z", 50, &refuse).expect("ok");
        assert_eq!(values(&got), [("zoe@example.org", 3), ("@example.org", 7)]);
    }

    /// Review of #2339: a newer refused row that folds with clean ones (U+034F
    /// is folded away) can't take their place; it still adds to the count.
    #[test]
    fn a_refused_row_cannot_hide_the_clean_ones_it_folds_with() {
        let store = Store::open_in_memory().expect("store");
        let a = account(&store, "me@example.org");
        let f = folder(&store, a);
        let rows = [
            msg("B", "bo\u{34F}b@example.com", "Ne\u{34F}ws", 9),
            msg("B", "bob@example.com", "News", 5),
            msg("B", "bob@example.com", "News", 6),
        ];
        for (i, m) in rows.iter().enumerate() {
            add(&store, f, u32::try_from(i).expect("uid") + 1, m);
        }
        let refuse = |v: &str| !v.contains('\u{34F}');
        let got =
            suggest_values(&store, Some(a), SuggestField::From, "bob", 50, &refuse).expect("ok");
        assert_eq!(values(&got), [("bob@example.com", 3), ("@example.com", 3)]);
        let got =
            suggest_values(&store, Some(a), SuggestField::Subject, "", 50, &refuse).expect("ok");
        assert_eq!(values(&got), [("News", 3)]);
        let got = suggest_values(
            &store,
            Some(a),
            SuggestField::Subject,
            "",
            50,
            &|v: &str| v != "News",
        )
        .expect("ok");
        assert_eq!(values(&got), [("Ne\u{34F}ws", 3)]);
    }

    /// Review of #2339: a message stored in two folders (Gmail's label and
    /// All Mail) counts once; another message reusing its Message-ID with
    /// another date counts too.
    #[test]
    fn copies_of_one_message_count_once() {
        let store = Store::open_in_memory().expect("store");
        let a = account(&store, "me@example.org");
        let inbox = folder(&store, a);
        let all = store
            .upsert_folder(&NewFolder {
                account_id: a,
                remote_name: "[Gmail]/All Mail".into(),
                display_name: "All Mail".into(),
                delimiter: Some("/".into()),
                role: None,
                uidvalidity: None,
                uidnext: None,
                highestmodseq: None,
                is_subscribed: true,
                selectable: true,
                virtual_role: None,
            })
            .expect("folder");
        let mut news = msg("N", "news@example.org", "Hello", 10);
        news.list_id = Some("news.example.org");
        add_as(&store, inbox, 1, &news, "one@example.net");
        add_as(&store, all, 1, &news, "one@example.net");
        let mut other = msg("N", "news@example.org", "Hello", 11);
        other.list_id = Some("news.example.org");
        add_as(&store, all, 2, &other, "one@example.net");
        let from =
            suggest_values(&store, Some(a), SuggestField::From, "news", 50, &|_| true).expect("ok");
        assert_eq!(
            values(&from),
            [("news@example.org", 2), ("@example.org", 2)]
        );
        let lists =
            suggest_values(&store, Some(a), SuggestField::ListId, "", 50, &|_| true).expect("ok");
        assert_eq!(values(&lists), [("news.example.org", 2)]);
        // Two messages, not three: still a recurring subject.
        let subjects =
            suggest_values(&store, Some(a), SuggestField::Subject, "", 50, &|_| true).expect("ok");
        assert_eq!(values(&subjects), [("Hello", 2)]);
        // One message in two folders is not recurring.
        let store = Store::open_in_memory().expect("store");
        let a = account(&store, "me@example.org");
        let inbox = folder(&store, a);
        let all = store
            .upsert_folder(&NewFolder {
                account_id: a,
                remote_name: "[Gmail]/All Mail".into(),
                display_name: "All Mail".into(),
                delimiter: Some("/".into()),
                role: None,
                uidvalidity: None,
                uidnext: None,
                highestmodseq: None,
                is_subscribed: true,
                selectable: true,
                virtual_role: None,
            })
            .expect("folder");
        add_as(&store, inbox, 1, &news, "one@example.net");
        add_as(&store, all, 1, &news, "one@example.net");
        let subjects =
            suggest_values(&store, Some(a), SuggestField::Subject, "", 50, &|_| true).expect("ok");
        assert!(subjects.is_empty(), "{:?}", values(&subjects));
    }

    #[test]
    fn hostile_subjects() {
        let store = Store::open_in_memory().expect("store");
        let a = account(&store, "me@example.org");
        let f = folder(&store, a);
        let long = "y".repeat(10_000);
        let rows = [
            msg("A", "a@example.org", "Re: Fwd:", 9),
            msg("A", "a@example.org", "Re: Fwd:", 8),
            msg("A", "a@example.org", "", 7),
            msg("A", "a@example.org", "", 6),
            msg("A", "a@example.org", &long, 5),
            msg("A", "a@example.org", &long, 4),
            msg("A", "a@example.org", "Re: \u{202E}fdp.exe  ש\u{200B}לום", 3),
            msg("A", "a@example.org", "\u{202E}fdp.exe  ש\u{200B}לום", 2),
        ];
        for (i, m) in rows.iter().enumerate() {
            add(&store, f, u32::try_from(i).expect("uid") + 1, m);
        }
        let got =
            suggest_values(&store, Some(a), SuggestField::Subject, "", 50, &|_| true).expect("ok");
        // The value keeps the text the engine compares, controls included.
        assert_eq!(values(&got), [("\u{202E}fdp.exe  ש\u{200B}לום", 2)]);
    }

    #[test]
    fn the_subject_scan_stops_at_the_newest_rows() {
        let store = Store::open_in_memory().expect("store");
        let a = account(&store, "me@example.org");
        let f = folder(&store, a);
        // Two old messages share a subject, beyond the newest 2,000.
        for uid in 1..=2 {
            add(
                &store,
                f,
                uid,
                &msg("A", "a@example.org", "Old pair", i64::from(uid)),
            );
        }
        let newer: Vec<NewMessageHeader> = (0..SUBJECT_SCAN)
            .map(|i| NewMessageHeader {
                folder_id: f,
                uid: 10 + i,
                message_id_header: None,
                in_reply_to: None,
                references_json: "[]".into(),
                thread_id: None,
                subject: format!("Unique {i}"),
                from_name: None,
                from_addr: Some("b@example.org".into()),
                to_json: "[]".into(),
                cc_json: "[]".into(),
                date: 1_000 + i64::from(i),
                internal_date: 0,
                size: 1,
                flags: Flags::default(),
                keywords_json: "[]".into(),
                has_attachments: false,
                snippet: String::new(),
                attachment_names: None,
            })
            .collect();
        store.upsert_message_headers(&newer).expect("stored");
        let got = suggest_values(&store, Some(a), SuggestField::Subject, "old", 50, &|_| true)
            .expect("ok");
        assert!(got.is_empty(), "{got:?}");
        let got = suggest_values(
            &store,
            Some(a),
            SuggestField::Subject,
            "unique 1999",
            50,
            &|_| true,
        )
        .expect("ok");
        assert_eq!(values(&got), [("Unique 1999", 1)]);
    }

    #[test]
    fn list_ids_by_count() {
        let store = Store::open_in_memory().expect("store");
        let a = account(&store, "me@example.org");
        let jmap = account(&store, "j@example.net");
        let f = folder(&store, a);
        let mut m = msg("N", "n@example.org", "s", 1);
        m.list_id = Some("news.example.org");
        add(&store, f, 1, &m);
        m.date = 5;
        add(&store, f, 2, &m);
        m.list_id = Some("deals.example.com");
        add(&store, f, 3, &m);
        let got =
            suggest_values(&store, Some(a), SuggestField::ListId, "", 50, &|_| true).expect("ok");
        assert_eq!(
            values(&got),
            [("news.example.org", 2), ("deals.example.com", 1)]
        );
        let got = suggest_values(
            &store,
            Some(a),
            SuggestField::ListId,
            " <News.Example.org> ",
            50,
            &|_| true,
        )
        .expect("ok");
        assert_eq!(values(&got), [("news.example.org", 2)]);
        // An account that stores no List-Id (JMAP, #1331): nothing, no error.
        assert!(
            suggest_values(&store, Some(jmap), SuggestField::ListId, "", 50, &|_| true)
                .expect("ok")
                .is_empty()
        );
    }

    #[test]
    fn own_addresses_then_correspondents() {
        let store = Store::open_in_memory().expect("store");
        let a = account(&store, "Me@Example.org");
        let b = account(&store, "other@example.com");
        let identity = |id: &str, email: &str| StoredIdentity {
            identity_id: id.into(),
            name: "Alias".into(),
            email: email.into(),
            reply_to: Vec::new(),
            bcc: Vec::new(),
            text_signature: String::new(),
            html_signature: String::new(),
            may_delete: true,
        };
        store
            .apply_jmap_identities(
                a,
                &IdentityChange::Full(vec![
                    identity("i1", "sales@example.org"),
                    identity("i2", "*@example.org"),
                    identity("i3", "me@example.org"),
                ]),
                "s1",
            )
            .expect("identities");
        let fa = folder(&store, a);
        let fb = folder(&store, b);
        add(&store, fa, 1, &msg("Carol", "carol@example.net", "Hi", 10));
        for at in [20, 30] {
            store
                .record_sent_to(a, &[("dan@example.net".into(), "Dan".into())], at)
                .expect("sent");
        }
        add(&store, fb, 1, &msg("Erin", "erin@example.com", "Hi", 40));
        let got =
            suggest_values(&store, Some(a), SuggestField::ToOrCc, "", 50, &|_| true).expect("ok");
        assert_eq!(
            values(&got),
            [
                ("me@example.org", 0),
                ("sales@example.org", 0),
                ("dan@example.net", 2),
                ("carol@example.net", 1),
            ]
        );
        let got = suggest_values(&store, Some(a), SuggestField::ToOrCc, "SALES", 50, &|_| {
            true
        })
        .expect("ok");
        assert_eq!(values(&got), [("sales@example.org", 0)]);
        let got = suggest_values(
            &store,
            None,
            SuggestField::ToOrCc,
            "example.com",
            50,
            &|_| true,
        )
        .expect("ok");
        assert_eq!(
            values(&got),
            [("other@example.com", 0), ("erin@example.com", 1)]
        );
    }

    /// #1831 review: the account's and its identities' names are offered as
    /// the app shows them, without what reorders them.
    #[test]
    fn own_names_are_offered_without_bidi_controls() {
        let store = Store::open_in_memory().expect("store");
        let a = account(&store, "me@example.org");
        store
            .set_account_display_name(a, "Ann \u{202E}moc")
            .expect("stored as an older build did");
        store
            .apply_jmap_identities(
                a,
                &IdentityChange::Full(vec![StoredIdentity {
                    identity_id: "i1".into(),
                    name: "Sales \u{2066}team\u{2069}".into(),
                    email: "sales@example.org".into(),
                    reply_to: Vec::new(),
                    bcc: Vec::new(),
                    text_signature: String::new(),
                    html_signature: String::new(),
                    may_delete: true,
                }]),
                "s1",
            )
            .expect("identities");
        let got =
            suggest_values(&store, Some(a), SuggestField::ToOrCc, "", 50, &|_| true).expect("ok");
        let names: Vec<_> = got
            .iter()
            .map(|s| (s.value.as_str(), s.name.as_str()))
            .collect();
        assert_eq!(
            names,
            [
                ("me@example.org", "Ann moc"),
                ("sales@example.org", "Sales team")
            ]
        );
    }
}
