//! #3017: blocking a sender, and the device's block list on new mail.

use super::*;
use crate::events::NoListener;
use crate::rules::apply_new;
use mailcrane_store::{
    FolderId, IdentityChange, NewAccount, NewFolder, NewMessageHeader, NewRule, RuleAction,
    Security, StoredIdentity,
};

const NOW: i64 = 1_795_550_400;
const ME: &str = "alice@example.com";

struct Fixture {
    store: Store,
    account: AccountId,
    inbox: FolderId,
}

fn folder(store: &Store, account: AccountId, name: &str, role: Option<FolderRole>) -> FolderId {
    store
        .upsert_folder(&NewFolder {
            account_id: account,
            remote_name: name.into(),
            display_name: name.into(),
            delimiter: Some("/".into()),
            role,
            uidvalidity: Some(1),
            uidnext: None,
            highestmodseq: None,
            is_subscribed: true,
            selectable: true,
            virtual_role: None,
        })
        .expect("folder")
}

fn account(store: &Store, email: &str) -> AccountId {
    store
        .insert_account(&NewAccount {
            display_name: "Alice".into(),
            email: email.into(),
            imap_host: "imap.example.com".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "smtp.example.com".into(),
            smtp_port: 465,
            smtp_security: Security::Tls,
            username: email.into(),
        })
        .expect("account")
}

fn fixture(with_trash: bool) -> Fixture {
    let store = Store::open_in_memory().expect("store");
    let account = account(&store, ME);
    let inbox = folder(&store, account, "INBOX", Some(FolderRole::Inbox));
    if with_trash {
        folder(&store, account, "Trash", Some(FolderRole::Trash));
    }
    Fixture {
        store,
        account,
        inbox,
    }
}

impl Fixture {
    fn add(&self, uid: u32, from: Option<&str>) -> MessageId {
        self.add_in(self.inbox, uid, from)
    }

    fn add_in(&self, folder: FolderId, uid: u32, from: Option<&str>) -> MessageId {
        self.add_at(folder, uid, from, NOW - 60)
    }

    /// A message the server received at `received`.
    fn add_at(&self, folder: FolderId, uid: u32, from: Option<&str>, received: i64) -> MessageId {
        let h = NewMessageHeader {
            folder_id: folder,
            uid,
            message_id_header: Some(format!("<m{uid}.{}@example.net>", folder.0)),
            in_reply_to: None,
            references_json: "[]".into(),
            thread_id: None,
            subject: "Hello".into(),
            // A display name holding another address never counts.
            from_name: Some("ann@example.org".into()),
            from_addr: from.map(Into::into),
            to_json: "[]".into(),
            cc_json: "[]".into(),
            date: received,
            internal_date: received,
            size: 1,
            flags: Default::default(),
            keywords_json: "[]".into(),
            has_attachments: false,
            snippet: String::new(),
            attachment_names: None,
        };
        let ids = self
            .store
            .store_header_batch(folder, &[h], &[], &[])
            .expect("stored");
        *ids.first().expect("one id")
    }

    fn visible(&self, folder: FolderId) -> Vec<u32> {
        let mut uids: Vec<u32> = self
            .store
            .list_messages(folder, 100, 0)
            .expect("list")
            .iter()
            .map(|m| m.details.uid)
            .collect();
        uids.sort_unstable();
        uids
    }

    fn block(
        &self,
        kind: BlockKind,
        value: &str,
        ids: &[MessageId],
    ) -> Result<BlockOutcome, BlockError> {
        block(
            &self.store,
            self.account,
            kind,
            value,
            ids,
            NOW,
            NOW + 6,
            &NoListener,
        )
    }

    fn entries(&self) -> Vec<String> {
        list(&self.store, self.account)
            .expect("list")
            .into_iter()
            .map(|b| b.value)
            .collect()
    }
}

#[test]
fn block_bins_the_chosen_message_at_once() {
    let f = fixture(true);
    let id = f.add(1, Some("Ann@Example.org"));
    let out = f
        .block(BlockKind::Address, " Ann@Example.ORG ", &[id])
        .expect("blocked");
    assert_eq!(out.value, "ann@example.org");
    assert!(out.added);
    assert!(out
        .applied
        .is_some_and(|a| a.queued && a.account == f.account));
    assert!(f.visible(f.inbox).is_empty(), "gone from the inbox at once");
    assert_eq!(f.entries(), ["ann@example.org"]);
    // Held for the Undo window: queued with the due time given.
    assert_eq!(f.store.count_pending_ops(f.account).expect("ops"), 1);

    // Blocking twice stores nothing new.
    let again = f
        .block(BlockKind::Address, "ann@example.org", &[])
        .expect("again");
    assert!(!again.added);
    assert_eq!(f.entries(), ["ann@example.org"]);
}

#[test]
fn without_a_trash_the_message_is_marked_read() {
    let f = fixture(false);
    let id = f.add(1, Some("ann@example.org"));
    f.block(BlockKind::Address, "ann@example.org", &[id])
        .expect("blocked");
    assert_eq!(f.visible(f.inbox), [1], "stays in the inbox");
    let h = f.store.get_message_header(id).expect("get").expect("there");
    assert!(h.details.flags.seen);
}

#[test]
fn own_addresses_and_shared_domains_are_refused() {
    let f = fixture(true);
    let other = account(&f.store, "bob@work.example");
    f.store
        .apply_jmap_identities(
            other,
            &IdentityChange::Full(vec![
                identity("1", "Alias@Alias.Example"),
                identity("2", "*@team.example"),
            ]),
            "s1",
        )
        .expect("identities");
    let id = f.add(1, Some("ann@example.org"));
    let refused: &[(BlockKind, &str)] = &[
        (BlockKind::Address, ME),
        (BlockKind::Address, "ALICE@example.com"),
        (BlockKind::Address, "bob@work.example"),
        (BlockKind::Address, "alias@alias.example"),
        (BlockKind::Address, "anyone@team.example"),
        (BlockKind::Domain, "example.com"),
        (BlockKind::Domain, "alias.example"),
        (BlockKind::Domain, "team.example"),
    ];
    for (kind, value) in refused {
        let e = f.block(*kind, value, &[id]);
        assert!(matches!(e, Err(BlockError::OwnAddress)), "{value}: {e:?}");
    }
    for value in ["gmail.com", "GMAIL.com", "proton.me", "com", "co.uk"] {
        let e = f.block(BlockKind::Domain, value, &[id]);
        assert!(matches!(e, Err(BlockError::SharedDomain)), "{value}: {e:?}");
    }
    for value in [
        "",
        "  ",
        "ann\r\n@example.org",
        "a\u{202e}b@example.org",
        "no-at-sign",
    ] {
        let e = f.block(BlockKind::Address, value, &[id]);
        assert!(matches!(e, Err(BlockError::Invalid)), "{value:?}: {e:?}");
    }
    // Nothing changed.
    assert!(f.entries().is_empty());
    assert_eq!(f.visible(f.inbox), [1]);
    assert_eq!(f.store.count_pending_ops(f.account).expect("ops"), 0);
    // An address at a free-mail domain is fine.
    f.block(BlockKind::Address, "ann@gmail.com", &[])
        .expect("blocked");
}

fn identity(id: &str, email: &str) -> StoredIdentity {
    StoredIdentity {
        identity_id: id.into(),
        name: String::new(),
        email: email.into(),
        reply_to: Vec::new(),
        bcc: Vec::new(),
        text_signature: String::new(),
        html_signature: String::new(),
        may_delete: true,
    }
}

#[test]
fn over_the_cap_is_too_many_and_changes_nothing() {
    let f = fixture(true);
    for i in 0..MAX_BLOCKED_SENDERS {
        f.store
            .block_sender(
                f.account,
                BlockKind::Address,
                &format!("s{i}@example.org"),
                NOW,
            )
            .expect("insert");
    }
    let id = f.add(1, Some("ann@example.org"));
    let e = f.block(BlockKind::Address, "ann@example.org", &[id]);
    assert!(matches!(e, Err(BlockError::TooMany)), "{e:?}");
    assert_eq!(f.visible(f.inbox), [1]);
    // One already there is still a no-op, not TooMany.
    assert!(
        !f.block(BlockKind::Address, "s0@example.org", &[])
            .expect("there")
            .added
    );
}

#[test]
fn a_failed_move_takes_the_new_entry_back() {
    let f = fixture(true);
    let sub = folder(&f.store, f.account, "Sub", None);
    let a = f.add(1, Some("ann@example.org"));
    let b = f.add_in(sub, 2, Some("ann@example.org"));
    let e = f.block(BlockKind::Address, "ann@example.org", &[a, b]);
    assert!(
        matches!(e, Err(BlockError::Action(ActionError::MixedFolders))),
        "{e:?}"
    );
    assert!(f.entries().is_empty());
    assert_eq!(f.visible(f.inbox), [1]);

    // A message of another account: refused before anything is stored.
    let other = account(&f.store, "bob@work.example");
    let other_inbox = folder(&f.store, other, "INBOX", Some(FolderRole::Inbox));
    let theirs = f.add_in(other_inbox, 3, Some("ann@example.org"));
    let e = f.block(BlockKind::Address, "ann@example.org", &[theirs]);
    assert!(matches!(e, Err(BlockError::OtherAccount)), "{e:?}");
    assert!(f.entries().is_empty());
}

#[test]
fn unblock_removes_the_entry_and_leaves_the_trash_alone() {
    let f = fixture(true);
    let id = f.add(1, Some("ann@example.org"));
    f.block(BlockKind::Address, "ann@example.org", &[id])
        .expect("blocked");
    assert!(unblock(&f.store, f.account, BlockKind::Address, "ANN@example.org").expect("unblock"));
    assert!(!unblock(&f.store, f.account, BlockKind::Address, "ann@example.org").expect("again"));
    assert!(f.entries().is_empty());
    assert!(f.visible(f.inbox).is_empty(), "the move stays");
    assert!(matches!(
        unblock(&f.store, f.account, BlockKind::Domain, "bad domain"),
        Err(BlockError::Invalid)
    ));
}

#[test]
fn is_blocked_by_address_or_domain() {
    let f = fixture(true);
    f.block(BlockKind::Address, "ann@example.org", &[])
        .expect("a");
    f.block(BlockKind::Domain, "bücher.example", &[])
        .expect("d");
    let table = [
        ("ann@example.org", true),
        ("Ann@EXAMPLE.org", true),
        ("joann@example.org", false),
        ("ann+tag@example.org", false),
        ("x@bücher.example", true),
        ("x@xn--bcher-kva.example", true),
        ("x@shop.xn--bcher-kva.example", true),
        ("x@notbücher.example", false),
        ("", false),
        ("not an address", false),
    ];
    for (address, want) in table {
        assert_eq!(
            is_blocked(&f.store, f.account, address).expect("ok"),
            want,
            "{address}"
        );
    }
}

/// The device's block list on new mail (accounts where the server doesn't
/// run it): binned before the user's rules, once, never notified.
#[test]
fn new_mail_from_a_blocked_sender_is_binned_before_the_rules() {
    let f = fixture(true);
    // The first look primes the notifications.
    assert!(f
        .store
        .take_new_mail(f.account, f.inbox, ME, 0, NOW, 50)
        .expect("prime")
        .is_empty());
    let work = folder(&f.store, f.account, "Work", None);
    // A user rule that moves Joann's mail to Work.
    f.store
        .insert_rule(&NewRule {
            account_id: Some(f.account),
            name: "Work".into(),
            enabled: true,
            match_all: true,
            stop_processing: false,
            conditions: vec![RuleCondition::From("joann".into())],
            actions: vec![RuleAction::Move(work)],
        })
        .expect("rule");
    f.block(BlockKind::Address, "ann@example.org", &[])
        .expect("a");
    f.block(BlockKind::Domain, "example.net", &[]).expect("d");
    // Already in a subfolder: left alone.
    f.add_in(work, 9, Some("ann@example.org"));
    f.add(1, Some("Ann@Example.org"));
    f.add(2, Some("joann@example.org"));
    f.add(3, Some("a@example.net"));
    f.add(4, Some("b@mail.example.net"));
    f.add(5, Some("a@notexample.net"));
    f.add(6, None);
    // Nothing notifies before the block list ran.
    assert!(f
        .store
        .take_new_mail(f.account, f.inbox, ME, 0, NOW, 50)
        .expect("take")
        .is_empty());
    let report = apply_new(&f.store, f.account, NOW, &NoListener).expect("rules");
    assert_eq!(report.blocked, 3);
    // The blocked ones went to the Trash and no user rule looked at them;
    // the rule moved Joann's.
    assert_eq!((report.checked, report.matched), (3, 1));
    assert_eq!(f.visible(f.inbox), [5, 6]);
    // Mail already in a subfolder stays there.
    assert_eq!(f.visible(work), [9]);
    let mut new: Vec<_> = f
        .store
        .take_new_mail(f.account, f.inbox, ME, 0, NOW, 50)
        .expect("take")
        .into_iter()
        .map(|m| m.from_addr)
        .collect();
    new.sort();
    assert_eq!(new, [None, Some("a@notexample.net".to_owned())]);
    // Once only: a second run looks at nothing.
    let again = apply_new(&f.store, f.account, NOW, &NoListener).expect("rules");
    assert_eq!(again, crate::rules::RulesReport::default());
}

#[test]
fn without_a_trash_new_blocked_mail_is_marked_read_and_stays() {
    let f = fixture(false);
    f.block(BlockKind::Address, "ann@example.org", &[])
        .expect("a");
    let id = f.add(1, Some("ann@example.org"));
    let report = apply_new(&f.store, f.account, NOW, &NoListener).expect("rules");
    assert_eq!(report.blocked, 1);
    assert_eq!(f.visible(f.inbox), [1]);
    let h = f.store.get_message_header(id).expect("get").expect("there");
    assert!(h.details.flags.seen);
}

/// A Trash the move is refused into (here a virtual folder) leaves the
/// message in the inbox marked read: it never notifies (#3017 self-review).
#[test]
fn a_trash_that_refuses_the_move_marks_new_blocked_mail_read() {
    let f = fixture(false);
    f.store
        .upsert_folder(&NewFolder {
            account_id: f.account,
            remote_name: "Trash".into(),
            display_name: "Trash".into(),
            delimiter: Some("/".into()),
            role: Some(FolderRole::Trash),
            uidvalidity: Some(1),
            uidnext: None,
            highestmodseq: None,
            is_subscribed: true,
            selectable: true,
            virtual_role: Some(mailcrane_store::VirtualRole::Starred),
        })
        .expect("folder");
    f.block(BlockKind::Address, "ann@example.org", &[])
        .expect("a");
    let id = f.add(1, Some("ann@example.org"));
    let report = apply_new(&f.store, f.account, NOW, &NoListener).expect("rules");
    assert_eq!(report.blocked, 1);
    assert_eq!(f.visible(f.inbox), [1]);
    let h = f.store.get_message_header(id).expect("get").expect("there");
    assert!(h.details.flags.seen);
}

/// JMAP (#3017 self-review): the block list runs, the user's rules don't;
/// mail looked at while nothing was blocked is never binned by a later
/// block.
#[test]
fn the_block_list_alone_runs_no_user_rule() {
    use crate::rules::apply_block_list;
    let f = fixture(true);
    let work = folder(&f.store, f.account, "Work", None);
    f.store
        .insert_rule(&NewRule {
            account_id: Some(f.account),
            name: "Work".into(),
            enabled: true,
            match_all: true,
            stop_processing: false,
            conditions: vec![RuleCondition::From("joann".into())],
            actions: vec![RuleAction::Move(work)],
        })
        .expect("rule");
    f.add(1, Some("ann@example.org"));
    f.add(2, Some("joann@example.org"));
    let report = apply_block_list(&f.store, f.account, NOW, &NoListener).expect("none");
    assert_eq!(report, crate::rules::RulesReport::default());
    assert!(f.store.take_rules_pending(f.account).expect("p").is_empty());

    f.block(BlockKind::Address, "ann@example.org", &[])
        .expect("a");
    // Ann's old mail stays; her new mail is binned, and no user rule ran.
    f.add(3, Some("ann@example.org"));
    f.add(4, Some("joann@example.org"));
    let report = apply_block_list(&f.store, f.account, NOW, &NoListener).expect("run");
    assert_eq!(report.blocked, 1);
    assert_eq!(report.checked, 0);
    assert_eq!(f.visible(f.inbox), [1, 2, 4]);
    assert!(f.visible(work).is_empty());
    assert!(f.store.take_rules_pending(f.account).expect("p").is_empty());
}

/// An entry bins only mail the server received after it was made (less the
/// slack), never older mail the device looks at later: a JMAP inbox's
/// history, or older mail loaded by scrolling (#3017 self-review).
#[test]
fn a_block_bins_only_mail_received_after_it() {
    let f = fixture(true);
    f.block(BlockKind::Address, "ann@example.org", &[])
        .expect("a");
    let slack = BLOCK_SLACK_SECS;
    f.add_at(f.inbox, 1, Some("ann@example.org"), NOW - 400 * 86_400);
    f.add_at(f.inbox, 2, Some("ann@example.org"), NOW - slack - 1);
    f.add_at(f.inbox, 3, Some("ann@example.org"), NOW - slack);
    f.add_at(f.inbox, 4, Some("ann@example.org"), NOW + 60);
    let report = apply_new(&f.store, f.account, NOW + 120, &NoListener).expect("rules");
    assert_eq!(report.blocked, 2);
    assert_eq!(f.visible(f.inbox), [1, 2]);
}
