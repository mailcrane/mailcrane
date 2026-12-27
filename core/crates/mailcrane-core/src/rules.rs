//! Local rules (M4-09).
//!
//! Rules run, in list order, on mail newly arriving in an account's inbox
//! (after each sync), and on a folder's existing mail when asked
//! ([`run_on_existing`]). Text conditions are "contains", ignoring case and
//! accents; there are no regular expressions. Actions go through the normal
//! message actions (M1-14), so they show at once and reach the server with
//! the action queue. Every message is looked at once: a resync that stores
//! it again (same Message-ID) doesn't run the rules again.
//!
//! When the account's server runs some rules itself ([`server`], M4-23),
//! the device doesn't apply those again to new mail.

mod engine;
pub mod server;
pub mod suggest;

pub use engine::{evaluate, MessageFacts};
pub use mailcrane_store::{NewRule, Rule, RuleAction, RuleCondition, RuleId};

use crate::actions::{apply_action, Action};
use crate::events::EventListener;
use mailcrane_store::{AccountId, FolderId, MessageHeader, MessageId, Store, StoreError};
use std::collections::HashSet;

/// What running rules did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RulesReport {
    /// Messages looked at.
    pub checked: usize,
    /// Messages at least one rule matched.
    pub matched: usize,
    /// Actions applied.
    pub actions: usize,
    /// Messages from a blocked sender (#3017) the device moved to the Trash
    /// (or marked read, with no Trash). Not counted in `checked`.
    pub blocked: usize,
}

/// Runs the enabled rules on new inbox mail of `account`, once per message.
pub fn apply_new(
    store: &Store,
    account: AccountId,
    now: i64,
    listener: &dyn EventListener,
) -> Result<RulesReport, StoreError> {
    apply_pending(store, account, now, listener, true)
}

/// Runs only the block list (#3017) on new inbox mail of `account`, for a
/// JMAP account, where the device runs no user rules. Marks what it looked
/// at as done, which new-mail notifications wait for. With nothing blocked
/// it only marks the mail done, so a later block bins new mail only, not
/// the inbox's history.
pub fn apply_block_list(
    store: &Store,
    account: AccountId,
    now: i64,
    listener: &dyn EventListener,
) -> Result<RulesReport, StoreError> {
    if crate::blocked::conditions(store, account)?.is_empty() {
        store.mark_rules_done_all(account)?;
        return Ok(RulesReport::default());
    }
    apply_pending(store, account, now, listener, false)
}

fn apply_pending(
    store: &Store,
    account: AccountId,
    now: i64,
    listener: &dyn EventListener,
    user_rules: bool,
) -> Result<RulesReport, StoreError> {
    let pending = store.take_rules_pending(account)?;
    let mut report = RulesReport::default();
    if pending.is_empty() {
        return Ok(report);
    }
    let rules: Vec<Rule> = if user_rules {
        store
            .list_rules(Some(account))?
            .into_iter()
            .filter(|r| r.rule.enabled)
            .collect()
    } else {
        Vec::new()
    };
    // Rules the server already ran on this mail (no double moves).
    let on_server = server::on_server(store, account)?;
    // The block list (#3017) runs first, once per message, also while the
    // server's script holds it: the script files a match into the Trash on
    // delivery, so one found in the inbox got past it (delivered before the
    // upload) and is binned here.
    let blocked = crate::blocked::conditions(store, account)?;
    let bin = if blocked.is_empty() {
        None
    } else {
        Some(match crate::blocked::trash(store, account)? {
            Some(to) => Action::Move { to },
            // No Trash: marked read, left in the inbox.
            None => Action::MarkRead,
        })
    };
    for (header, list_id) in pending {
        let mid = header.details.message_id_header.clone();
        let already = match mid.as_deref() {
            Some(m) => store.rules_seen(account, m)?,
            None => false,
        };
        let is_blocked = !already && !blocked.is_empty() && {
            let facts = MessageFacts::new(&header, None, now, true);
            let received = header.details.internal_date;
            blocked.iter().any(|(condition, since)| {
                received.saturating_add(crate::blocked::BLOCK_SLACK_SECS) >= *since
                    && engine::any_matches(std::slice::from_ref(condition), &facts)
            })
        };
        if is_blocked {
            if let Some(action) = bin {
                bin_one(store, header.id, action, now, listener)?;
                report.blocked += 1;
            }
        } else if !already && !rules.is_empty() {
            report.checked += 1;
            let n = run_rules(
                store,
                &rules,
                &on_server,
                &header,
                list_id.as_deref(),
                now,
                true,
                listener,
            )?;
            if n > 0 {
                report.matched += 1;
                report.actions += n;
            }
        }
        store.mark_rules_done(account, header.id, mid.as_deref())?;
    }
    Ok(report)
}

/// Bins a blocked sender's message with `action`. A Trash that refuses it
/// leaves it in the inbox marked read, so it never notifies (#3017).
fn bin_one(
    store: &Store,
    message: MessageId,
    action: Action,
    now: i64,
    listener: &dyn EventListener,
) -> Result<(), StoreError> {
    let refused = match apply_action(store, &[message], action, now, listener) {
        Ok(_) => return Ok(()),
        Err(crate::actions::ActionError::Store(e)) => return Err(e),
        Err(e) => e,
    };
    tracing::warn!(?action, error = %refused, "a blocked sender's message was not moved");
    match apply_action(store, &[message], Action::MarkRead, now, listener) {
        Err(crate::actions::ActionError::Store(e)) => Err(e),
        Ok(_) | Err(_) => Ok(()),
    }
}

/// Runs one rule (enabled or not) on the messages now in `folder`.
pub fn run_on_existing(
    store: &Store,
    rule: RuleId,
    folder: FolderId,
    now: i64,
    listener: &dyn EventListener,
) -> Result<RulesReport, StoreError> {
    let mut report = RulesReport::default();
    let Some(rule) = rule_for_folder(store, rule, folder)? else {
        return Ok(report);
    };
    let rules = [rule];
    for (header, list_id) in store.folder_messages_with_list_id(folder)? {
        report.checked += 1;
        let n = run_rules(
            store,
            &rules,
            &HashSet::new(),
            &header,
            list_id.as_deref(),
            now,
            false,
            listener,
        )?;
        if n > 0 {
            report.matched += 1;
            report.actions += n;
        }
    }
    Ok(report)
}

/// How many messages now in `folder` the rule matches, enabled or not: what
/// [`run_on_existing`] would look at and match, so the app can ask before a
/// run (#1369). Counts matches, not changes (a Mark read rule matches
/// messages already read). Writes nothing. 0 for a rule or folder that
/// doesn't exist, or a rule tied to another account.
pub fn count_matches_on_existing(
    store: &Store,
    rule: RuleId,
    folder: FolderId,
    now: i64,
) -> Result<u32, StoreError> {
    let Some(rule) = store.get_rule(rule)? else {
        return Ok(0);
    };
    matches_in_folder(store, &rule.rule, folder, now, |_| {})
}

/// The one matching loop behind [`count_matches_on_existing`] and
/// [`preview`], so the preview and Run now's count never disagree (#2332):
/// how many messages now in `folder` `rule` matches (as on existing mail, so
/// Older than counts), calling `each` with every match. 0 for a folder that
/// doesn't exist or a rule tied to another account. Writes nothing.
fn matches_in_folder(
    store: &Store,
    rule: &NewRule,
    folder: FolderId,
    now: i64,
    mut each: impl FnMut(&MessageHeader),
) -> Result<u32, StoreError> {
    let Some(f) = store.get_folder(folder)? else {
        return Ok(0);
    };
    if rule.account_id.is_some_and(|a| a != f.details.account_id) {
        return Ok(0);
    }
    let mut count = 0u32;
    for (header, list_id) in store.folder_messages_with_list_id(folder)? {
        let facts = MessageFacts::new(&header, list_id.as_deref(), now, false);
        if evaluate(rule, &facts) {
            count = count.saturating_add(1);
            each(&header);
        }
    }
    Ok(count)
}

/// What an unsaved rule matches now in a folder (#2332).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RulePreview {
    /// What [`count_matches_on_existing`] gives once the rule is saved.
    pub matched: u32,
    /// Up to the asked number of matching messages, newest first.
    pub sample: Vec<MessageHeader>,
}

/// Most sample rows [`preview`] returns.
pub const MAX_PREVIEW_SAMPLE: u32 = 50;

/// The messages now in `folder` that `rule`'s conditions match, as
/// [`count_matches_on_existing`] counts them once it's saved (#2332). Only
/// its account, conditions and Match all or any are looked at: a draft may
/// have no name or actions yet. `limit` (clamped to 0..=50) sample rows,
/// newest first. Writes nothing.
pub fn preview(
    store: &Store,
    rule: &NewRule,
    folder: FolderId,
    now: i64,
    limit: u32,
) -> Result<RulePreview, StoreError> {
    // A rule without actions never matches; the draft's actions don't
    // change what its conditions match.
    let draft = NewRule {
        actions: vec![RuleAction::MarkRead],
        ..rule.clone()
    };
    let keep = usize::try_from(limit.min(MAX_PREVIEW_SAMPLE)).unwrap_or(0);
    // At most twice `keep` headers held at once: past that, the newest
    // `keep` are kept and the rest dropped.
    let mut hits: Vec<MessageHeader> = Vec::new();
    let matched = matches_in_folder(store, &draft, folder, now, |h| {
        if keep == 0 {
            return;
        }
        hits.push(h.clone());
        if hits.len() >= keep.saturating_mul(2) {
            newest_first(&mut hits);
            hits.truncate(keep);
        }
    })?;
    newest_first(&mut hits);
    hits.truncate(keep);
    Ok(RulePreview {
        matched,
        sample: hits,
    })
}

/// Sorts headers by date, newest first, then by id, highest first.
fn newest_first(hits: &mut [MessageHeader]) {
    hits.sort_by(|a, b| {
        b.details
            .date
            .cmp(&a.details.date)
            .then(b.id.0.cmp(&a.id.0))
    });
}

/// What a rule made from one message starts with (#2332).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RulePrefill {
    pub account_id: AccountId,
    pub folder_id: FolderId,
    /// The sender's address, lower-case; `None` when it has none.
    pub from_address: Option<String>,
    /// The sender's display name as stored; may be empty.
    pub from_name: String,
    /// `@` and the part after the last `@` of the address; `None` when it
    /// has no `@` or nothing after it.
    pub from_domain: Option<String>,
    /// The stored List-Id (inside the brackets).
    pub list_id: Option<String>,
    /// The subject without reply prefixes, trimmed, inner whitespace as
    /// stored; `None` when nothing is left.
    pub subject: Option<String>,
}

/// The prefill for a rule made from message `id`, whatever its account;
/// `None` when the message (or its folder) is gone. Writes nothing.
pub fn prefill_for_message(
    store: &Store,
    id: MessageId,
) -> Result<Option<RulePrefill>, StoreError> {
    let Some(header) = store.get_message_header(id)? else {
        return Ok(None);
    };
    let d = &header.details;
    let Some(folder) = store.get_folder(d.folder_id)? else {
        return Ok(None);
    };
    let from_address = d
        .from_addr
        .as_deref()
        .map(|a| a.trim().to_lowercase())
        .filter(|a| !a.is_empty());
    let from_domain = from_address.as_deref().and_then(domain_of);
    // Inner whitespace stays: the engine compares it as stored, so a
    // collapsed subject would miss the message it came from.
    let subject = crate::threading::strip_reply_prefixes(&d.subject).to_owned();
    Ok(Some(RulePrefill {
        account_id: folder.details.account_id,
        folder_id: d.folder_id,
        from_address,
        from_name: d.from_name.clone().unwrap_or_default(),
        from_domain,
        list_id: store.message_list_id(id)?,
        subject: Some(subject).filter(|s| !s.is_empty()),
    }))
}

/// `@domain` for an address: the part after its last `@`, if any.
pub(crate) fn domain_of(address: &str) -> Option<String> {
    let (_, domain) = address.rsplit_once('@')?;
    let domain = domain.trim();
    (!domain.is_empty()).then(|| format!("@{domain}"))
}

/// The rule, if it and `folder` exist and the rule may run there (it is for
/// every account or for the folder's).
fn rule_for_folder(
    store: &Store,
    rule: RuleId,
    folder: FolderId,
) -> Result<Option<Rule>, StoreError> {
    let Some(rule) = store.get_rule(rule)? else {
        return Ok(None);
    };
    let Some(f) = store.get_folder(folder)? else {
        return Ok(None);
    };
    if rule
        .rule
        .account_id
        .is_some_and(|a| a != f.details.account_id)
    {
        return Ok(None);
    }
    Ok(Some(rule))
}

/// Whether `folder` is a virtual folder (#390), which nothing moves into.
/// By id, whatever account it belongs to (a rule can be for every account).
pub(crate) fn is_virtual(store: &Store, folder: FolderId) -> Result<bool, StoreError> {
    Ok(store
        .get_folder(folder)?
        .is_some_and(|f| f.details.virtual_role.is_some()))
}

/// Whether every folder `rule` moves mail to can take it: a virtual folder
/// (#390), such as Gmail's Starred, can't. Saving a rule checks this.
pub fn targets_take_moves(store: &Store, rule: &NewRule) -> Result<bool, StoreError> {
    for action in &rule.actions {
        if let RuleAction::Move(to) = action {
            if is_virtual(store, *to)? {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// Runs `rules` in order on one message. Read and flag actions apply at
/// once; of the moving actions (move, archive, delete) the first one wins
/// and runs last. Returns how many actions were applied.
///
/// Rules in `on_server` are matched but not applied: the server did that.
/// They still count for "stop processing" and "first move wins", as they
/// did in the server's script.
#[allow(clippy::too_many_arguments)]
fn run_rules(
    store: &Store,
    rules: &[Rule],
    on_server: &HashSet<RuleId>,
    header: &MessageHeader,
    list_id: Option<&str>,
    now: i64,
    new_mail: bool,
    listener: &dyn EventListener,
) -> Result<usize, StoreError> {
    let facts = MessageFacts::new(header, list_id, now, new_mail);
    let mut flags: Vec<Action> = Vec::new();
    let mut moving: Option<Action> = None;
    // A moving action already taken, by the server or a rule here.
    let mut moved = false;
    for rule in rules {
        if !evaluate(&rule.rule, &facts) {
            continue;
        }
        if on_server.contains(&rule.id) {
            // The server's script dropped a move into a virtual folder (#390),
            // so that one took no turn.
            for action in &rule.rule.actions {
                if moved {
                    break;
                }
                moved = match action {
                    RuleAction::Move(to) => !is_virtual(store, *to)?,
                    RuleAction::Archive | RuleAction::Delete => true,
                    RuleAction::MarkRead | RuleAction::Flag => false,
                };
            }
            if rule.rule.stop_processing {
                break;
            }
            continue;
        }
        for action in &rule.rule.actions {
            match action {
                RuleAction::MarkRead => flags.push(Action::MarkRead),
                RuleAction::Flag => flags.push(Action::Flag),
                _ if moved => {}
                RuleAction::Move(to) => {
                    // A rule saved before #390 can target a virtual folder, such as
                    // Gmail's Starred: skipped, never run, and it doesn't take the
                    // "first move wins" slot from a later rule.
                    if is_virtual(store, *to)? {
                        // Once per matching message: debug, not to fill the log.
                        tracing::debug!(
                            rule = rule.id.0,
                            "skipped a rule's move into a virtual folder"
                        );
                        continue;
                    }
                    moving.get_or_insert(Action::Move { to: *to });
                }
                RuleAction::Archive => {
                    moving.get_or_insert(Action::Archive);
                }
                RuleAction::Delete => {
                    moving.get_or_insert(Action::Delete);
                }
            }
        }
        if rule.rule.stop_processing {
            break;
        }
    }
    let mut applied = 0;
    for action in flags.into_iter().chain(moving) {
        match apply_action(store, &[header.id], action, now, listener) {
            Ok(Some(a)) if a.queued => applied += 1,
            // Already in Archive: nothing to do, not a failure (#882 review).
            Ok(_) | Err(crate::actions::ActionError::AlreadyArchived) => {}
            Err(crate::actions::ActionError::Store(e)) => return Err(e),
            // No Archive folder, a folder that's gone: skip that action.
            Err(_) => tracing::warn!(?action, "a rule's action could not be applied"),
        }
    }
    Ok(applied)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mailcrane_store::{Flags, NewAccount, NewFolder, NewMessageHeader, Security};

    const NOW: i64 = 1_795_550_400;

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

    fn add(
        store: &Store,
        folder: FolderId,
        uid: u32,
        from: Option<&str>,
        subject: &str,
        date: i64,
        list_id: Option<&str>,
    ) -> MessageId {
        let h = NewMessageHeader {
            folder_id: folder,
            uid,
            message_id_header: Some(format!("m{uid}.{}@example.net", folder.0)),
            in_reply_to: None,
            references_json: "[]".into(),
            thread_id: None,
            subject: subject.into(),
            from_name: Some("Ana Example".into()),
            from_addr: from.map(Into::into),
            to_json: "[]".into(),
            cc_json: "[]".into(),
            date,
            internal_date: date,
            size: 1,
            flags: Flags::default(),
            keywords_json: "[]".into(),
            has_attachments: false,
            snippet: String::new(),
            attachment_names: None,
        };
        let list: Vec<(u32, String)> = list_id.map(|l| (uid, l.to_owned())).into_iter().collect();
        let ids = store
            .store_header_batch(folder, &[h], &list, &[])
            .expect("stored");
        *ids.first().expect("one id")
    }

    fn draft(conditions: Vec<RuleCondition>) -> NewRule {
        NewRule {
            account_id: None,
            name: String::new(),
            enabled: true,
            match_all: true,
            stop_processing: false,
            conditions,
            actions: Vec::new(),
        }
    }

    #[test]
    fn a_prefill_from_one_message() {
        let store = Store::open_in_memory().expect("store");
        let _first = account(&store, "me@example.org");
        let other = account(&store, "me@example.com");
        let f = folder(&store, other);
        let id = add(
            &store,
            f,
            1,
            Some("News@Shop.Example.org"),
            "Re: AW:  Weekly   deals ",
            1,
            Some("deals.example.org"),
        );
        let p = prefill_for_message(&store, id).expect("ok").expect("found");
        assert_eq!(
            p,
            RulePrefill {
                account_id: other,
                folder_id: f,
                from_address: Some("news@shop.example.org".into()),
                from_name: "Ana Example".into(),
                from_domain: Some("@shop.example.org".into()),
                list_id: Some("deals.example.org".into()),
                subject: Some("Weekly   deals".into()),
            }
        );
        // A rule from the prefill matches the message it came from.
        let rule = draft(vec![
            RuleCondition::From(p.from_address.clone().expect("address")),
            RuleCondition::Subject(p.subject.clone().expect("subject")),
            RuleCondition::ListId(p.list_id.clone().expect("list")),
        ]);
        let got = preview(&store, &rule, f, NOW, 5).expect("ok");
        assert_eq!(got.matched, 1, "the prefill matches its message");
        let id = add(&store, f, 2, None, "Re: Fwd:", 1, None);
        let p = prefill_for_message(&store, id).expect("ok").expect("found");
        assert_eq!(
            (p.from_address, p.from_domain, p.list_id, p.subject),
            (None, None, None, None)
        );
        for (uid, addr) in [(3, "postmaster"), (4, "broken@")] {
            let id = add(&store, f, uid, Some(addr), "s", 1, None);
            let p = prefill_for_message(&store, id).expect("ok").expect("found");
            assert_eq!(p.from_address.as_deref(), Some(addr));
            assert_eq!(p.from_domain, None, "{addr}");
        }
        assert_eq!(
            prefill_for_message(&store, MessageId(9_999)).expect("ok"),
            None
        );
    }

    #[test]
    fn a_preview_counts_and_samples_newest_first() {
        let store = Store::open_in_memory().expect("store");
        let a = account(&store, "me@example.org");
        let b = account(&store, "me@example.com");
        let f = folder(&store, a);
        let mut ids = Vec::new();
        for (uid, from, date) in [
            (1, "x@example.org", 10),
            (2, "x@example.org.example.net", 30),
            (3, "x@news.example.org", 20),
            (4, "y@example.com", 40),
        ] {
            ids.push(add(&store, f, uid, Some(from), "Hello", date, None));
        }
        let rule = draft(vec![RuleCondition::From("@example.org".into())]);
        let p = preview(&store, &rule, f, NOW, 50).expect("ok");
        // "Contains", as the engine matches: a longer domain that holds
        // `@example.org` matches, a subdomain doesn't.
        assert_eq!(p.matched, 2);
        assert_eq!(
            p.sample.iter().map(|h| h.id).collect::<Vec<_>>(),
            [ids[1], ids[0]]
        );
        assert_eq!(
            preview(&store, &rule, f, NOW, 1).expect("ok").sample.len(),
            1
        );
        // Fewer sample rows than matches: still the newest, in order.
        let all = draft(vec![RuleCondition::Subject("hello".into())]);
        for (limit, want) in [(1, vec![ids[3]]), (2, vec![ids[3], ids[1]])] {
            let p = preview(&store, &all, f, NOW, limit).expect("ok");
            assert_eq!(p.matched, 4);
            assert_eq!(p.sample.iter().map(|h| h.id).collect::<Vec<_>>(), want);
        }
        let none = preview(&store, &rule, f, NOW, 0).expect("ok");
        assert_eq!((none.matched, none.sample.len()), (2, 0));
        // Another account's rule, a folder that's gone: nothing.
        let mut theirs = rule.clone();
        theirs.account_id = Some(b);
        assert_eq!(
            preview(&store, &theirs, f, NOW, 50).expect("ok"),
            RulePreview::default()
        );
        assert_eq!(
            preview(&store, &rule, FolderId(9_999), NOW, 50).expect("ok"),
            RulePreview::default()
        );
        // The same rule saved: Run now's count agrees.
        let mut saved = rule.clone();
        saved.name = "r".into();
        saved.actions = vec![RuleAction::Flag];
        let id = store.insert_rule(&saved).expect("saved");
        assert_eq!(
            count_matches_on_existing(&store, id, f, NOW).expect("ok"),
            2
        );
    }

    #[test]
    fn older_than_counts_in_a_preview() {
        let store = Store::open_in_memory().expect("store");
        let a = account(&store, "me@example.org");
        let f = folder(&store, a);
        add(
            &store,
            f,
            1,
            Some("x@example.org"),
            "s",
            NOW - 10 * 86_400,
            None,
        );
        add(&store, f, 2, Some("x@example.org"), "s", NOW - 86_400, None);
        let rule = draft(vec![RuleCondition::OlderThanDays(7)]);
        assert_eq!(preview(&store, &rule, f, NOW, 5).expect("ok").matched, 1);
    }
}
