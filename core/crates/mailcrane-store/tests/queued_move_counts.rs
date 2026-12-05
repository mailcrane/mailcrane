//! A folder's unread count includes the unread messages of queued moves into
//! it (#1448), so a never-opened destination shows them at once.

use mailcrane_store::*;

type R = Result<(), Box<dyn std::error::Error>>;

fn account(email: &str) -> NewAccount {
    NewAccount {
        display_name: "Alice".into(),
        email: email.into(),
        imap_host: "imap.example.org".into(),
        imap_port: 993,
        imap_security: Security::Tls,
        smtp_host: "smtp.example.org".into(),
        smtp_port: 587,
        smtp_security: Security::Starttls,
        username: "alice".into(),
    }
}

fn folder(account_id: AccountId, name: &str, role: Option<FolderRole>) -> NewFolder {
    NewFolder {
        account_id,
        remote_name: name.into(),
        display_name: name.into(),
        delimiter: Some("/".into()),
        role,
        uidvalidity: Some(1),
        uidnext: Some(10),
        highestmodseq: None,
        is_subscribed: true,
        selectable: true,
        virtual_role: None,
    }
}

fn header(folder_id: FolderId, uid: u32, seen: bool) -> NewMessageHeader {
    NewMessageHeader {
        folder_id,
        uid,
        message_id_header: Some(format!("<{uid}@example.org>")),
        in_reply_to: None,
        references_json: "[]".into(),
        thread_id: None,
        subject: "Hello".into(),
        from_name: Some("Bob".into()),
        from_addr: Some("bob@example.org".into()),
        to_json: "[]".into(),
        cc_json: "[]".into(),
        date: 1_700_000_000 + i64::from(uid),
        internal_date: 1_700_000_000,
        size: 10,
        flags: Flags {
            seen,
            ..Flags::default()
        },
        keywords_json: "[]".into(),
        has_attachments: false,
        snippet: String::new(),
        attachment_names: Vec::new(),
    }
}

struct Fixture {
    store: Store,
    account: AccountId,
    inbox: FolderId,
    dest: FolderId,
    /// 3 unread, then 1 read.
    messages: Vec<OpMessage>,
}

fn fixture() -> Result<Fixture, StoreError> {
    let store = Store::open_in_memory()?;
    let account = store.insert_account(&account("alice@example.org"))?;
    let inbox = store.upsert_folder(&folder(account, "INBOX", Some(FolderRole::Inbox)))?;
    let dest = store.upsert_folder(&folder(account, "QAf1", None))?;
    let mut messages = Vec::new();
    for (uid, seen) in [(1, false), (2, false), (3, false), (4, true)] {
        let message_id = store.upsert_message_header(&header(inbox, uid, seen))?;
        messages.push(OpMessage { message_id, uid });
    }
    Ok(Fixture {
        store,
        account,
        inbox,
        dest,
        messages,
    })
}

impl Fixture {
    fn move_all(&self) -> Result<OpId, Box<dyn std::error::Error>> {
        Ok(self
            .store
            .queue_op(
                self.account,
                OpKind::Move,
                self.inbox,
                Some(self.dest),
                &self.messages,
                100,
            )?
            .ok_or("queued")?)
    }
}

#[test]
fn count_unread_includes_queued_moves_in() -> R {
    let f = fixture()?;
    assert_eq!(f.store.count_unread(f.inbox)?, 3);
    f.move_all()?;
    assert_eq!(f.store.count_unread(f.dest)?, 3);
    assert_eq!(f.store.count_unread(f.inbox)?, 0);
    Ok(())
}

#[test]
fn undo_of_a_queued_move_takes_its_count_back() -> R {
    let f = fixture()?;
    f.move_all()?;
    f.store
        .cancel_queued_many(&f.messages.iter().map(|m| m.message_id).collect::<Vec<_>>())?;
    assert_eq!(f.store.count_unread(f.dest)?, 0);
    assert_eq!(f.store.count_unread(f.inbox)?, 3);
    Ok(())
}

#[test]
fn a_refused_move_takes_its_count_back() -> R {
    let f = fixture()?;
    let op = f.move_all()?;
    f.store.fail_op(op)?;
    assert_eq!(f.store.count_unread(f.dest)?, 0);
    assert_eq!(f.store.count_unread(f.inbox)?, 3);
    Ok(())
}

#[test]
fn a_completed_move_counts_only_what_the_destination_stores() -> R {
    let f = fixture()?;
    let op = f.move_all()?;
    f.store.complete_op(op, true)?;
    assert_eq!(f.store.count_unread(f.dest)?, 0);
    for uid in 1..=3 {
        f.store
            .upsert_message_header(&header(f.dest, 10 + uid, false))
            .map(|_| ())?;
    }
    assert_eq!(f.store.count_unread(f.dest)?, 3);
    Ok(())
}

/// A half-done move whose copy was synced into the destination already
/// counts there once (same Message-ID).
#[test]
fn a_half_done_move_counts_its_synced_copy_once() -> R {
    let f = fixture()?;
    let op = f.move_all()?;
    f.store.set_op_step(op, 1)?;
    let mut copy = header(f.dest, 11, false);
    copy.message_id_header = Some("<1@example.org>".into());
    f.store.upsert_message_header(&copy)?;
    assert_eq!(f.store.count_unread(f.dest)?, 3);
    Ok(())
}

#[test]
fn a_message_read_while_its_move_is_queued_is_not_counted() -> R {
    let f = fixture()?;
    f.move_all()?;
    let first = f.messages[0];
    f.store.set_flags(
        first.message_id,
        Flags {
            seen: true,
            ..Flags::default()
        },
    )?;
    assert_eq!(f.store.count_unread(f.dest)?, 2);
    Ok(())
}

#[test]
fn a_flagged_deleted_message_is_not_counted() -> R {
    let f = fixture()?;
    let mut gone = header(f.inbox, 5, false);
    gone.flags.deleted = true;
    let gone = f.store.upsert_message_header(&gone)?;
    f.store.queue_op(
        f.account,
        OpKind::Move,
        f.inbox,
        Some(f.dest),
        &[OpMessage {
            message_id: gone,
            uid: 5,
        }],
        100,
    )?;
    assert_eq!(f.store.count_unread(f.dest)?, 0);
    Ok(())
}

/// The All inboxes count (and the widget) includes moves into an Inbox
/// ("Not spam").
#[test]
fn unified_unread_includes_queued_moves_into_an_inbox() -> R {
    let store = Store::open_in_memory()?;
    let account = store.insert_account(&account("alice@example.org"))?;
    let inbox = store.upsert_folder(&folder(account, "INBOX", Some(FolderRole::Inbox)))?;
    let spam = store.upsert_folder(&folder(account, "Spam", Some(FolderRole::Spam)))?;
    let other = store.upsert_folder(&folder(account, "Other", None))?;
    store.upsert_message_header(&header(inbox, 1, false))?;
    let mut moved = Vec::new();
    for uid in [2, 3, 4] {
        let message_id = store.upsert_message_header(&header(spam, uid, false))?;
        moved.push(OpMessage { message_id, uid });
    }
    assert_eq!(store.count_unified_unread()?, 1);
    store.queue_op(account, OpKind::Move, spam, Some(inbox), &moved[..2], 100)?;
    store.queue_op(account, OpKind::Move, spam, Some(other), &moved[2..], 100)?;
    assert_eq!(store.count_unified_unread()?, 3);
    Ok(())
}

/// Two accounts that each have a `QAf1`: the count goes by folder.
#[test]
fn the_count_goes_by_destination_folder() -> R {
    let f = fixture()?;
    let second = f.store.insert_account(&account("bob@example.org"))?;
    let theirs = f.store.upsert_folder(&folder(second, "QAf1", None))?;
    f.move_all()?;
    assert_eq!(f.store.count_unread(theirs)?, 0);
    assert_eq!(f.store.count_unread(f.dest)?, 3);
    Ok(())
}
