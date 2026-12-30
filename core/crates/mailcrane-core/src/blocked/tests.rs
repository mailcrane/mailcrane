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

fn choice(f: &Fixture, kind: BlockKind, value: &str, messages: &[MessageId]) -> BlockChoice {
    BlockChoice {
        entry: BlockEntry {
            account: f.account,
            kind,
            value: value.into(),
        },
        messages: messages.to_vec(),
    }
}

fn many(f: &Fixture, choices: &[BlockChoice]) -> Result<BlockedMany, BlockError> {
    block_many(&f.store, choices, NOW, NOW + 6, &NoListener)
}

#[test]
fn candidates_name_each_sender_once_by_address() {
    let f = fixture(true);
    let sub = folder(&f.store, f.account, "Sub", None);
    let a = f.add(1, Some("Ann@Example.org"));
    let b = f.add_in(sub, 2, Some("ann@example.org"));
    let free = f.add(3, Some("cy@gmail.com"));
    let none = f.add(4, None);
    let idn = f.add(5, Some("dee@b\u{fc}cher.example"));
    let hidden = f.add(6, Some("x\u{202e}y@example.org"));
    let got = candidates(
        &f.store,
        &[a, free, b, none, a, idn, hidden, MessageId(9_999)],
    )
    .expect("candidates");
    let rows: Vec<_> = got
        .iter()
        .map(|c| (c.address.as_str(), c.domain.as_deref(), c.messages.clone()))
        .collect();
    assert_eq!(
        rows,
        [
            ("ann@example.org", Some("example.org"), vec![a, b]),
            ("cy@gmail.com", None, vec![free]),
            (
                "dee@xn--bcher-kva.example",
                Some("xn--bcher-kva.example"),
                vec![idn]
            ),
        ]
    );
    assert!(candidates(&f.store, &[none]).expect("none").is_empty());
}

/// Own mail among others is left out, as it would refuse them all; a domain
/// holding an own address is never offered.
#[test]
fn candidates_leave_out_what_would_be_refused() {
    let f = fixture(true);
    let me = f.add(1, Some(ME));
    let ann = f.add(2, Some("ann@example.org"));
    let colleague = f.add(3, Some("bob@example.com"));
    let of = |ids: &[MessageId]| -> Vec<(String, Option<String>)> {
        candidates(&f.store, ids)
            .expect("candidates")
            .into_iter()
            .map(|c| (c.address, c.domain))
            .collect()
    };
    assert_eq!(
        of(&[me, ann, colleague]),
        [
            ("ann@example.org".into(), Some("example.org".into())),
            ("bob@example.com".into(), None),
        ]
    );
    assert_eq!(of(&[me]), [(ME.into(), None)], "alone, it says why not");
}

/// A wildcard identity can make many senders own addresses.
#[test]
fn many_own_addresses_do_not_hide_the_others() {
    let f = fixture(true);
    f.store
        .apply_jmap_identities(
            f.account,
            &IdentityChange::Full(vec![identity("1", "*@team.example")]),
            "s1",
        )
        .expect("identities");
    let mut ids: Vec<MessageId> = (1..=21)
        .map(|i| f.add(i, Some(&format!("s{i}@team.example"))))
        .collect();
    assert!(candidates(&f.store, &ids).expect("own").is_empty());
    ids.push(f.add(22, Some("ann@example.org")));
    let found = candidates(&f.store, &ids).expect("ann");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].address, "ann@example.org");
}

#[test]
fn over_twenty_senders_offer_nothing() {
    let f = fixture(true);
    let mut ids: Vec<MessageId> = (1..=20)
        .map(|i| f.add(i, Some(&format!("s{i}@example.org"))))
        .collect();
    // 100 messages from the same senders are still 20 candidates.
    ids.extend((21..=100).map(|i| f.add(i, Some(&format!("s{}@example.org", i % 20 + 1)))));
    assert_eq!(candidates(&f.store, &ids).expect("20").len(), 20);
    // The user's own reply among them isn't a 21st.
    ids.insert(0, f.add(102, Some(ME)));
    assert_eq!(candidates(&f.store, &ids).expect("20 and me").len(), 20);
    ids.push(f.add(101, Some("one-more@example.org")));
    assert!(candidates(&f.store, &ids).expect("21").is_empty());
}

#[test]
fn block_many_moves_from_every_folder_and_undo_takes_all_back() {
    let f = fixture(true);
    let sub = folder(&f.store, f.account, "Sub", None);
    let a = f.add(1, Some("ann@example.org"));
    let b = f.add_in(sub, 2, Some("ann@example.org"));
    let c = f.add(3, Some("cy@shop.example"));
    f.block(BlockKind::Domain, "shop.example", &[])
        .expect("blocked before");
    let done = many(
        &f,
        &[
            choice(&f, BlockKind::Address, "ann@example.org", &[a, b]),
            choice(&f, BlockKind::Domain, "shop.example", &[c]),
        ],
    )
    .expect("blocked");
    assert_eq!(done.added.len(), 1, "one was blocked already");
    assert_eq!(done.accounts, [f.account]);
    assert_eq!(done.messages.len(), 3);
    assert!(f.visible(f.inbox).is_empty());
    assert!(f.visible(sub).is_empty());

    // Undo, as the app makes it from the two calls.
    let undone = undo_bulk(&f.store, &done.messages, &NoListener).expect("undo");
    for e in &done.added {
        unblock(&f.store, e.account, e.kind, &e.value).expect("unblock");
    }
    assert_eq!((undone.undone, undone.too_late), (3, 0));
    assert_eq!(f.visible(f.inbox), [1, 3]);
    assert_eq!(f.visible(sub), [2]);
    assert_eq!(f.entries(), ["shop.example"], "blocked before: stays");
}

#[test]
fn block_many_is_all_or_nothing() {
    let f = fixture(true);
    let a = f.add(1, Some("ann@example.org"));
    let me = f.add(2, Some(ME));
    let ann = choice(&f, BlockKind::Address, "ann@example.org", &[a]);
    for (bad, want) in [
        (choice(&f, BlockKind::Address, ME, &[me]), "OwnAddress"),
        (
            choice(&f, BlockKind::Domain, "gmail.com", &[]),
            "SharedDomain",
        ),
        (choice(&f, BlockKind::Address, "nobody", &[]), "Invalid"),
        (
            choice(&f, BlockKind::Address, "b@example.org", &[MessageId(999)]),
            "Action(UnknownMessage)",
        ),
    ] {
        let e = many(&f, &[ann.clone(), bad]).expect_err(want);
        assert_eq!(format!("{e:?}"), want);
    }
    // The cap met half-way: the first entry is taken back.
    for i in 0..MAX_BLOCKED_SENDERS - 1 {
        f.store
            .block_sender(
                f.account,
                BlockKind::Address,
                &format!("s{i}@x.example"),
                NOW,
            )
            .expect("insert");
    }
    let bea = choice(&f, BlockKind::Address, "bea@example.org", &[]);
    let e = many(&f, &[ann, bea]);
    assert!(matches!(e, Err(BlockError::TooMany)), "{e:?}");
    assert!(!is_blocked(&f.store, f.account, "ann@example.org").expect("ok"));
    assert_eq!(f.visible(f.inbox), [1, 2]);
    assert_eq!(f.store.count_pending_ops(f.account).expect("ops"), 0);
}

/// The second account's move fails after the first account's messages have
/// moved: they come back, and nobody stays blocked.
#[test]
fn block_many_failing_part_way_puts_the_moved_messages_back() {
    let f = fixture(true);
    let other = account(&f.store, "alice@example.net");
    let other_inbox = folder(&f.store, other, "INBOX", Some(FolderRole::Inbox));
    folder(&f.store, other, "Trash", Some(FolderRole::Trash));
    let a = f.add(1, Some("ann@example.org"));
    let b = f.add_in(other_inbox, 2, Some("bea@example.org"));
    let too_many = BlockChoice {
        entry: BlockEntry {
            account: other,
            kind: BlockKind::Address,
            value: "bea@example.org".into(),
        },
        messages: vec![b; MAX_BULK + 1],
    };
    let ann = choice(&f, BlockKind::Address, "ann@example.org", &[a]);
    let e = many(&f, &[ann, too_many]);
    assert!(
        matches!(e, Err(BlockError::Action(ActionError::TooMany))),
        "{e:?}"
    );
    assert_eq!(f.visible(f.inbox), [1]);
    assert_eq!(f.visible(other_inbox), [2]);
    for account in [f.account, other] {
        assert!(list(&f.store, account).expect("list").is_empty());
        assert_eq!(f.store.count_pending_ops(account).expect("ops"), 0);
    }
}

#[test]
fn block_many_without_a_trash_changes_nothing() {
    let f = fixture(false);
    let id = f.add(1, Some("ann@example.org"));
    let e = many(
        &f,
        &[choice(&f, BlockKind::Address, "ann@example.org", &[id])],
    );
    assert!(matches!(e, Err(BlockError::NoTrash)), "{e:?}");
    assert!(f.entries().is_empty());
    let h = f.store.get_message_header(id).expect("get").expect("there");
    assert!(!h.details.flags.seen);
}

#[test]
fn a_message_already_in_the_trash_stays_and_its_sender_is_blocked() {
    let f = fixture(true);
    let bin = trash(&f.store, f.account).expect("ok").expect("trash");
    let id = f.add_in(bin, 1, Some("ann@example.org"));
    let done = many(
        &f,
        &[choice(&f, BlockKind::Address, "ann@example.org", &[id])],
    )
    .expect("blocked");
    assert!(done.messages.is_empty());
    assert_eq!(f.visible(bin), [1]);
    assert_eq!(f.entries(), ["ann@example.org"]);
}

#[test]
fn an_entry_is_shown_in_unicode_only_when_it_reads_back() {
    for (kind, value, want) in [
        (
            BlockKind::Domain,
            "xn--bcher-kva.example",
            "b\u{fc}cher.example",
        ),
        (
            BlockKind::Address,
            "a@xn--bcher-kva.example",
            "a@b\u{fc}cher.example",
        ),
        (BlockKind::Address, "ann@example.org", "ann@example.org"),
        // Not valid punycode: as stored.
        (BlockKind::Domain, "xn--a.example", "xn--a.example"),
    ] {
        assert_eq!(display(kind, value), want);
    }
}

/// Two rows that look the same must not be two senders: a domain that can
/// pass for a Latin one is shown as mail carries it.
#[test]
fn a_lookalike_domain_is_shown_as_stored() {
    for (unicode, shown_in_unicode) in [
        // Cyrillic a in a Latin word.
        ("ex\u{430}mple.com", false),
        // All Cyrillic, reads "apple".
        ("\u{430}\u{440}\u{440}\u{4cf}\u{435}.example", false),
        ("b\u{fc}cher.example", true),
        (
            "\u{43f}\u{440}\u{438}\u{43c}\u{435}\u{440}.\u{440}\u{444}",
            true,
        ),
    ] {
        let stored = normalize(BlockKind::Domain, unicode).expect("a domain");
        assert!(stored.contains("xn--"), "{stored}");
        let want = if shown_in_unicode { unicode } else { &stored };
        assert_eq!(display(BlockKind::Domain, &stored), want);
        assert_eq!(
            display(BlockKind::Address, &format!("a@{stored}")),
            format!("a@{want}")
        );
    }
}
