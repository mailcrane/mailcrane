//! Folders deleted or renamed on the server by another client leave the
//! store too (#323).

// Lets clippy's test allowances (clippy.toml) cover the helpers too.
#![cfg(test)]

use mailcrane_imap::{save_folder_list, FolderList, ImapConfig, ImapSecurity, Secret, Session};
use mailcrane_store::{
    AccountId, FolderId, NewAccount, NewRule, RuleAction, RuleCondition, Security, Store,
};
use mailcrane_testkit::{FakeImap, Fault};
use std::time::Duration;

const USER: &str = "ann@example.org";
const PASSWORD: &str = "app-password";

fn raw(n: u32) -> Vec<u8> {
    format!("From: a@example.net\r\nSubject: {n}\r\nMessage-ID: <{n}@example.net>\r\n\r\nHi\r\n")
        .into_bytes()
}

async fn fake(faults: &[Fault]) -> FakeImap {
    let mut builder = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![raw(1)])
        .folder("Projects", Vec::new())
        .folder("Projects/2026", Vec::new())
        .folder("Notes", vec![raw(2), raw(3)])
        .folder("Trash", Vec::new());
    for f in faults {
        builder = builder.fault(f.clone());
    }
    builder.start().await.expect("fake imap starts")
}

async fn connect(imap: &FakeImap) -> Result<Session, mailcrane_imap::ImapError> {
    let mut config = ImapConfig::new("localhost", imap.addr().port(), ImapSecurity::ImplicitTls)
        .with_extra_root_cert(imap.root_cert_der().to_vec());
    config.command_timeout = Duration::from_millis(500);
    Session::connect(&config, USER, &Secret::new(PASSWORD)).await
}

fn account(store: &Store) -> AccountId {
    store
        .insert_account(&NewAccount {
            display_name: "Ann".into(),
            email: USER.into(),
            imap_host: "localhost".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "localhost".into(),
            smtp_port: 465,
            smtp_security: Security::Tls,
            username: USER.into(),
        })
        .expect("account")
}

fn id_of(store: &Store, account: AccountId, remote: &str) -> Option<FolderId> {
    store
        .list_folders(account)
        .expect("list")
        .into_iter()
        .find(|f| f.details.remote_name == remote)
        .map(|f| f.id)
}

fn names(store: &Store, account: AccountId) -> Vec<String> {
    let mut n: Vec<String> = store
        .list_folders(account)
        .expect("list")
        .into_iter()
        .map(|f| f.details.remote_name)
        .collect();
    n.sort();
    n
}

#[tokio::test]
async fn folders_gone_from_the_server_are_removed_and_standard_ones_rematched() {
    let imap = fake(&[]).await;
    let store = Store::open_in_memory().expect("store");
    let account = account(&store);
    let mut session = connect(&imap).await.expect("connects");
    save_folder_list(
        &store,
        account,
        &session.list_folders().await.expect("list"),
    )
    .expect("save");
    let notes = id_of(&store, account, "Notes").expect("notes");
    let trash = id_of(&store, account, "Trash").expect("trash");
    // Pretend Notes was synced: a message stored in it.
    store
        .upsert_message_header(&mailcrane_store::NewMessageHeader {
            folder_id: notes,
            uid: 1,
            message_id_header: Some("<2@example.net>".into()),
            subject: "2".into(),
            from_name: None,
            from_addr: Some("a@example.net".into()),
            to_json: "[]".into(),
            cc_json: "[]".into(),
            date: 1_790_000_000,
            internal_date: 1_790_000_000,
            size: 10,
            flags: Default::default(),
            keywords_json: "[]".into(),
            has_attachments: false,
            snippet: String::new(),
            in_reply_to: None,
            references_json: "[]".into(),
            thread_id: None,
            attachment_names: None,
        })
        .expect("message");
    let rule = store
        .insert_rule(&NewRule {
            account_id: Some(account),
            name: "To notes".into(),
            enabled: true,
            match_all: true,
            stop_processing: false,
            conditions: vec![RuleCondition::Subject("note".into())],
            actions: vec![RuleAction::Move(notes), RuleAction::Flag],
        })
        .expect("rule");

    // Another client deletes Notes, renames Projects (with its subfolder)
    // and renames Trash to a name that still means Trash.
    let mailbox = imap.mailbox();
    mailbox.delete_folder("Notes").await;
    assert!(mailbox.rename_folder("Projects", "Work").await);
    assert!(mailbox.rename_folder("Trash", "Deleted Items").await);

    let saved = save_folder_list(
        &store,
        account,
        &session.list_folders().await.expect("list"),
    )
    .expect("save");
    session.logout().await;

    assert_eq!(
        names(&store, account),
        ["Deleted Items", "INBOX", "Work", "Work/2026"]
    );
    // Notes and the two Projects folders are reported as removed; Trash kept
    // its row under the new name.
    assert_eq!(saved.removed.len(), 3);
    assert!(saved.removed.contains(&notes));
    assert_eq!(id_of(&store, account, "Deleted Items"), Some(trash));
    assert!(store.get_folder(notes).expect("get").is_none());
    assert!(store
        .list_messages(notes, 10, 0)
        .expect("messages")
        .is_empty());

    // The rule is turned off and says why; its move went with the folder.
    let r = store.get_rule(rule).expect("get").expect("rule");
    assert!(!r.rule.enabled);
    assert_eq!(r.missing_folder.as_deref(), Some("Notes"));
    assert_eq!(r.rule.actions, vec![RuleAction::Flag]);
    // Turning it back on clears the note.
    store.set_rule_enabled(rule, true).expect("enable");
    assert_eq!(
        store
            .get_rule(rule)
            .expect("get")
            .expect("rule")
            .missing_folder,
        None
    );
}

#[tokio::test]
async fn an_empty_or_failed_list_removes_nothing() {
    let imap = fake(&[]).await;
    let store = Store::open_in_memory().expect("store");
    let account = account(&store);
    let mut session = connect(&imap).await.expect("connects");
    save_folder_list(
        &store,
        account,
        &session.list_folders().await.expect("list"),
    )
    .expect("save");
    session.logout().await;
    let before = names(&store, account);

    let saved = save_folder_list(&store, account, &FolderList::default()).expect("save");
    assert!(saved.removed.is_empty());
    assert_eq!(names(&store, account), before);

    // A connection dropped during LIST: nothing to save, nothing changes.
    let mut hit = false;
    for after in 1..=6 {
        let flaky = fake(&[Fault::DropAfterCommands(after)]).await;
        let Ok(mut session) = connect(&flaky).await else {
            continue;
        };
        match session.list_folders().await {
            Ok(_) => {}
            Err(_) => {
                hit = true;
                assert_eq!(names(&store, account), before);
            }
        }
    }
    assert!(hit, "some fault dropped the LIST");
}

#[tokio::test]
async fn the_inbox_is_never_removed() {
    let imap = fake(&[]).await;
    let store = Store::open_in_memory().expect("store");
    let account = account(&store);
    let mut session = connect(&imap).await.expect("connects");
    let listed = session.list_folders().await.expect("list");
    save_folder_list(&store, account, &listed).expect("save");
    session.logout().await;
    // A list without INBOX (a broken server) keeps it.
    let without: FolderList = listed
        .into_iter()
        .filter(|f| !f.raw_name.eq_ignore_ascii_case("INBOX"))
        .collect();
    save_folder_list(&store, account, &without).expect("save");
    assert!(id_of(&store, account, "INBOX").is_some());
}

#[tokio::test]
async fn a_renamed_virtual_folder_keeps_its_row() {
    // #461: Gmail renames "[Gmail]/Starred" when its interface language
    // changes. A virtual folder has no standard role, so it's matched by
    // its virtual role instead, and keeps its row (and its messages)
    // rather than being removed and fetched again.
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![raw(1)])
        .folder("Starred", Vec::new())
        // Both names mean starred mail (RFC 6154 \Flagged, on any server).
        .special_use("Starred", "\\Flagged")
        .special_use("Com estrela", "\\Flagged")
        .start()
        .await
        .expect("fake imap starts");
    let store = Store::open_in_memory().expect("store");
    let account = account(&store);
    let mut session = connect(&imap).await.expect("connects");
    save_folder_list(
        &store,
        account,
        &session.list_folders().await.expect("list"),
    )
    .expect("save");
    let starred = id_of(&store, account, "Starred").expect("starred");

    assert!(imap.mailbox().rename_folder("Starred", "Com estrela").await);
    let saved = save_folder_list(
        &store,
        account,
        &session.list_folders().await.expect("list"),
    )
    .expect("save");
    session.logout().await;

    assert!(saved.removed.is_empty(), "nothing removed");
    assert_eq!(id_of(&store, account, "Com estrela"), Some(starred));
    assert_eq!(names(&store, account), ["Com estrela", "INBOX"]);
    assert_eq!(
        store
            .get_folder(starred)
            .expect("get")
            .expect("folder")
            .details
            .virtual_role,
        Some(mailcrane_store::VirtualRole::Starred)
    );
}

#[tokio::test]
async fn ambiguous_virtual_folders_are_not_paired_by_order() {
    // #482 review: every \\Flagged folder has the same virtual role, so two
    // gone and two new ones can't be told apart: they're removed and added,
    // never paired by LIST order.
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![raw(1)])
        .folder("Pins", Vec::new())
        .folder("Marked", Vec::new())
        .special_use("Pins", "\\Flagged")
        .special_use("Marked", "\\Flagged")
        .special_use("Pins 2", "\\Flagged")
        .special_use("Marked 2", "\\Flagged")
        .start()
        .await
        .expect("fake imap starts");
    let store = Store::open_in_memory().expect("store");
    let account = account(&store);
    let mut session = connect(&imap).await.expect("connects");
    save_folder_list(
        &store,
        account,
        &session.list_folders().await.expect("list"),
    )
    .expect("save");
    let pins = id_of(&store, account, "Pins").expect("pins");
    let marked = id_of(&store, account, "Marked").expect("marked");
    assert!(imap.mailbox().rename_folder("Pins", "Pins 2").await);
    assert!(imap.mailbox().rename_folder("Marked", "Marked 2").await);
    let saved = save_folder_list(
        &store,
        account,
        &session.list_folders().await.expect("list"),
    )
    .expect("save");
    session.logout().await;
    assert!(saved.removed.contains(&pins) && saved.removed.contains(&marked));
    assert_eq!(names(&store, account), ["INBOX", "Marked 2", "Pins 2"]);
    assert_ne!(id_of(&store, account, "Pins 2"), Some(pins));
    assert_ne!(id_of(&store, account, "Pins 2"), Some(marked));
}

fn listed(raw_name: &str, role: Option<mailcrane_store::FolderRole>) -> mailcrane_imap::ImapFolder {
    mailcrane_imap::ImapFolder {
        raw_name: raw_name.to_string(),
        name: raw_name.to_string(),
        delimiter: Some('/'),
        attributes: Vec::new(),
        role,
        virtual_role: None,
    }
}

fn list(folders: Vec<mailcrane_imap::ImapFolder>, skipped: &[&str]) -> FolderList {
    FolderList {
        folders,
        skipped: skipped.iter().map(|s| (*s).to_owned()).collect(),
    }
}

#[test]
fn a_folder_whose_name_is_too_long_to_list_is_kept() {
    // #1286 review: `list_folders` now skips names over 1,000 bytes. A
    // folder synced before that, whose name LIST still returns but was
    // skipped, is unknown, not gone, and keeps its row and messages.
    let store = Store::open_in_memory().expect("store");
    let account = account(&store);
    let long = format!("Projects/{}", "&MKMwpDDz-".repeat(110));
    assert!(long.len() > 1_000);
    save_folder_list(
        &store,
        account,
        &list(vec![listed("INBOX", None), listed(&long, None)], &[]),
    )
    .expect("save");
    let kept = id_of(&store, account, &long).expect("saved");
    let saved = save_folder_list(
        &store,
        account,
        &list(
            vec![listed("INBOX", None), listed("Notes", None)],
            &[long.as_str()],
        ),
    )
    .expect("save");
    assert!(saved.removed.is_empty(), "nothing removed");
    assert_eq!(id_of(&store, account, &long), Some(kept));
    // #2480: a long name can still be sent, so it isn't marked like one
    // holding a NUL.
    assert!(details(&store, kept).selectable, "still selectable");
}

#[test]
fn a_long_named_folder_the_server_no_longer_lists_is_removed() {
    // #1286 review: a stored folder whose name is over the limit, which
    // LIST no longer returns at all, not even as a skipped name, was
    // deleted on the server and goes, like any other.
    let store = Store::open_in_memory().expect("store");
    let account = account(&store);
    let long = format!("Projects/{}", "&MKMwpDDz-".repeat(110));
    let other_long = format!("Archive/{}", "a".repeat(1_001));
    save_folder_list(
        &store,
        account,
        &list(vec![listed("INBOX", None), listed(&long, None)], &[]),
    )
    .expect("save");
    let gone = id_of(&store, account, &long).expect("saved");
    // Another long name was skipped; this one wasn't listed at all.
    let saved = save_folder_list(
        &store,
        account,
        &list(vec![listed("INBOX", None)], &[other_long.as_str()]),
    )
    .expect("save");
    assert_eq!(saved.removed, vec![gone]);
    assert_eq!(id_of(&store, account, &long), None);
}

#[test]
fn ten_thousand_gone_folders_sharing_a_role_are_matched_quickly() {
    // #1285 review: each gone folder with a role used to scan every listed
    // folder and every rename so far, about 3 * 10^11 steps here.
    use mailcrane_store::FolderRole;
    let store = Store::open_in_memory().expect("store");
    let account = account(&store);
    let n = 10_000;
    let mut first = vec![listed("INBOX", None)];
    first.extend((0..n).map(|i| listed(&format!("Old{i}"), Some(FolderRole::Spam))));
    save_folder_list(&store, account, &first.into()).expect("save");
    let ids = |store: &Store| {
        let mut ids: Vec<FolderId> = store
            .list_folders(account)
            .expect("list")
            .into_iter()
            .map(|f| f.id)
            .collect();
        ids.sort_by_key(|id| id.0);
        ids
    };
    let before = ids(&store);
    let mut second = vec![listed("INBOX", None)];
    second.extend((0..n).map(|i| listed(&format!("New{i}"), Some(FolderRole::Spam))));
    let started = std::time::Instant::now();
    let saved = save_folder_list(&store, account, &second.into()).expect("save");
    let took = started.elapsed();
    assert!(saved.removed.is_empty(), "every one renamed");
    // Every row kept, now under a new name.
    assert_eq!(ids(&store), before);
    assert!(names(&store, account)
        .iter()
        .all(|n| n == "INBOX" || n.starts_with("New")));
    assert!(took < Duration::from_secs(20), "{took:?}");
}

fn details(store: &Store, id: FolderId) -> mailcrane_store::NewFolder {
    store.get_folder(id).expect("get").expect("kept").details
}

/// A folder stored under `name` as a sync before #2476 did, with sync
/// state, a role, no subscription and one message, so a test can check
/// that marking it changes nothing else.
fn stored_before_2476(store: &Store, account: AccountId, name: &str) -> FolderId {
    let id = store
        .upsert_folder(&mailcrane_store::NewFolder {
            account_id: account,
            remote_name: name.to_owned(),
            display_name: format!("shown {}", name.replace('\0', "?")),
            delimiter: Some("/".into()),
            role: Some(mailcrane_store::FolderRole::Archive),
            uidvalidity: Some(7),
            uidnext: Some(9),
            highestmodseq: Some(42),
            is_subscribed: false,
            selectable: true,
            virtual_role: None,
        })
        .expect("folder");
    store
        .upsert_message_header(&mailcrane_store::NewMessageHeader {
            folder_id: id,
            uid: 3,
            message_id_header: Some("<3@example.net>".into()),
            in_reply_to: None,
            references_json: "[]".into(),
            thread_id: None,
            subject: "Kept".into(),
            from_name: None,
            from_addr: Some("a@example.net".into()),
            to_json: "[]".into(),
            cc_json: "[]".into(),
            date: 1_790_000_000,
            internal_date: 1_790_000_000,
            size: 40,
            flags: mailcrane_store::Flags::default(),
            keywords_json: "[]".into(),
            has_attachments: false,
            snippet: String::new(),
            attachment_names: None,
        })
        .expect("header");
    id
}

/// Names holding a NUL, as a server could list them before #2476: in the
/// middle, alone, at either end, after a delimiter, and under a NUL parent.
const NUL_NAMES: [&str; 7] = ["a\0b", "a\0c", "\0", "\0x", "x\0", "INBOX/\0x", "a\0b/kid"];

#[test]
fn a_stored_folder_whose_name_holds_a_nul_is_kept_but_not_selectable() {
    // #2480: `list_folders` skips a name holding a NUL (#2476), which can
    // never be sent, so a folder stored under one before is kept with its
    // messages but can't be selected: a sync passes over it as over a
    // `\Noselect` folder instead of failing on every pass.
    let store = Store::open_in_memory().expect("store");
    let account = account(&store);
    let first = save_folder_list(
        &store,
        account,
        &list(vec![listed("INBOX", None), listed("Notes", None)], &[]),
    )
    .expect("save");
    let marked: Vec<(FolderId, mailcrane_store::NewFolder)> = NUL_NAMES
        .iter()
        .map(|name| {
            let id = stored_before_2476(&store, account, name);
            (id, details(&store, id))
        })
        .collect();
    let answer = list(
        vec![listed("INBOX", None), listed("Notes", None)],
        &NUL_NAMES,
    );
    for pass in 0..2 {
        let saved = save_folder_list(&store, account, &answer).expect("save");
        assert!(saved.removed.is_empty(), "pass {pass}: nothing removed");
        // Only the listed folders, in order: callers zip them with the list.
        assert_eq!(saved.ids, first.ids, "pass {pass}");
        // Reported as changed once, when marked; not again.
        let mut reported = saved.marked.clone();
        reported.sort_by_key(|id| id.0);
        let mut expected: Vec<FolderId> = marked.iter().map(|(id, _)| *id).collect();
        expected.sort_by_key(|id| id.0);
        if pass > 0 {
            expected.clear();
        }
        assert_eq!(reported, expected, "pass {pass}");
        for (id, before) in &marked {
            let after = details(&store, *id);
            assert!(!after.selectable, "pass {pass}: {:?}", before.remote_name);
            assert_eq!(
                mailcrane_store::NewFolder {
                    selectable: true,
                    ..after
                },
                *before,
                "pass {pass}: nothing else changed"
            );
            assert_eq!(store.list_uids(*id).expect("uids"), [3], "pass {pass}");
        }
        for name in ["INBOX", "Notes"] {
            let id = id_of(&store, account, name).expect("listed");
            assert!(details(&store, id).selectable, "pass {pass}: {name}");
        }
    }
}

#[test]
fn a_nul_named_folder_the_server_no_longer_lists_is_removed() {
    // #2480: the mark is for a folder the server still lists. One it no
    // longer lists at all, not even as a skipped name, is gone like any
    // other, not kept forever.
    let store = Store::open_in_memory().expect("store");
    let account = account(&store);
    save_folder_list(&store, account, &list(vec![listed("INBOX", None)], &[])).expect("save");
    let gone = stored_before_2476(&store, account, "a\0b");
    let kept = stored_before_2476(&store, account, "a\0c");
    let saved = save_folder_list(
        &store,
        account,
        &list(vec![listed("INBOX", None)], &["a\0c"]),
    )
    .expect("save");
    assert_eq!(saved.removed, vec![gone]);
    assert_eq!(id_of(&store, account, "a\0b"), None);
    assert!(!details(&store, kept).selectable);
}

#[test]
fn an_empty_list_marks_no_nul_named_folder() {
    // #2480: an empty answer proves nothing (#323), so it neither removes
    // nor marks, whatever it says it skipped.
    let store = Store::open_in_memory().expect("store");
    let account = account(&store);
    save_folder_list(&store, account, &list(vec![listed("INBOX", None)], &[])).expect("save");
    let id = stored_before_2476(&store, account, "a\0b");
    let saved = save_folder_list(&store, account, &list(Vec::new(), &["a\0b"])).expect("save");
    assert!(saved.removed.is_empty());
    assert!(saved.ids.is_empty());
    assert!(details(&store, id).selectable);
}
