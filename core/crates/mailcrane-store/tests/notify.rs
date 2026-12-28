//! New-mail notifications (M4-05): each message is notified until the app
//! acknowledges it (#1350), at most 3 times, the first look at an account
//! notifies nothing, and resyncs don't repeat.

use mailcrane_store::*;

type R = Result<(), Box<dyn std::error::Error>>;

const NOW: i64 = 1_800_000_000;
const SINCE: i64 = NOW - 7 * 24 * 3600;

fn account() -> NewAccount {
    NewAccount {
        display_name: "Alice".into(),
        email: "alice@example.org".into(),
        imap_host: "imap.example.org".into(),
        imap_port: 993,
        imap_security: Security::Tls,
        smtp_host: "smtp.example.org".into(),
        smtp_port: 587,
        smtp_security: Security::Starttls,
        username: "alice".into(),
    }
}

fn inbox(account_id: AccountId, uidvalidity: Option<i64>) -> NewFolder {
    NewFolder {
        account_id,
        remote_name: "INBOX".into(),
        display_name: "Inbox".into(),
        delimiter: Some("/".into()),
        role: Some(FolderRole::Inbox),
        uidvalidity,
        uidnext: Some(100),
        highestmodseq: None,
        is_subscribed: true,
        selectable: true,
        virtual_role: None,
    }
}

fn mail(
    folder_id: FolderId,
    uid: u32,
    message_id: Option<&str>,
    from: &str,
    date: i64,
) -> NewMessageHeader {
    NewMessageHeader {
        folder_id,
        uid,
        message_id_header: message_id.map(Into::into),
        in_reply_to: None,
        references_json: "[]".into(),
        thread_id: None,
        subject: format!("Message {uid}"),
        from_name: Some("Bob".into()),
        from_addr: Some(from.into()),
        to_json: "[]".into(),
        cc_json: "[]".into(),
        date,
        internal_date: date,
        size: 100,
        flags: Flags::default(),
        keywords_json: "[]".into(),
        has_attachments: false,
        snippet: String::new(),
        attachment_names: None,
    }
}

struct Fixture {
    store: Store,
    account: AccountId,
    inbox: FolderId,
}

fn fixture() -> Result<Fixture, Box<dyn std::error::Error>> {
    let store = Store::open_in_memory()?;
    let account = store.insert_account(&account())?;
    let inbox = store.upsert_folder(&inbox(account, Some(1)))?;
    Ok(Fixture {
        store,
        account,
        inbox,
    })
}

impl Fixture {
    fn take(&self) -> Result<Vec<NewMail>, StoreError> {
        self.store.take_new_mail(
            self.account,
            self.inbox,
            "alice@example.org",
            SINCE,
            NOW,
            50,
        )
    }

    /// Takes, then acknowledges what it took, as the app does once it has
    /// posted the notifications.
    fn take_acked(&self) -> Result<Vec<NewMail>, StoreError> {
        let got = self.take()?;
        self.store.ack_new_mail(got.iter().map(NewMail::ack_key))?;
        Ok(got)
    }
}

#[test]
fn the_first_look_notifies_nothing_already_there() -> R {
    let f = fixture()?;
    f.store.upsert_message_header(&mail(
        f.inbox,
        1,
        Some("<a@example.net>"),
        "bob@example.net",
        NOW - 60,
    ))?;
    assert!(f.take()?.is_empty());
    // And it stays quiet afterwards about that message.
    assert!(f.take()?.is_empty());
    Ok(())
}

#[test]
fn nothing_happens_before_the_inbox_has_synced() -> R {
    let store = Store::open_in_memory()?;
    let account = store.insert_account(&account())?;
    let inbox = store.upsert_folder(&inbox(account, None))?;
    assert!(store
        .take_new_mail(account, inbox, "alice@example.org", SINCE, NOW, 50)?
        .is_empty());
    // The first sync brings 3 unread messages: still only the first look, no flood.
    store.upsert_folder(&self::inbox(account, Some(7)))?;
    for uid in 1..=3 {
        store.upsert_message_header(&mail(
            inbox,
            uid,
            Some(&format!("<{uid}@example.net>")),
            "bob@example.net",
            NOW - 60,
        ))?;
    }
    assert!(store
        .take_new_mail(account, inbox, "alice@example.org", SINCE, NOW, 50)?
        .is_empty());
    Ok(())
}

#[test]
fn new_mail_is_notified_once() -> R {
    let f = fixture()?;
    assert!(f.take()?.is_empty()); // first look
    f.store.upsert_message_header(&mail(
        f.inbox,
        2,
        Some("<b@example.net>"),
        "bob@example.net",
        NOW - 30,
    ))?;
    let got = f.take_acked()?;
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].subject, "Message 2");
    assert_eq!(got[0].from_addr.as_deref(), Some("bob@example.net"));
    assert!(f.take()?.is_empty(), "never twice");
    Ok(())
}

#[test]
fn a_placeholder_for_an_unreadable_message_is_not_notified() -> R {
    // #3219 review: it has no sender or subject, and its date is its
    // neighbour's; unread on the server, it would notify a blank message.
    let f = fixture()?;
    assert!(f.take()?.is_empty()); // first look
    f.store.owe_headers(f.inbox, &[5], false, 0)?;
    assert_eq!(
        f.store
            .store_unreadable_placeholders(f.inbox, &[5], NOW - 30)?,
        [5]
    );
    for (_, id) in f.store.message_ids_for_uids(f.inbox, &[5])? {
        f.store.set_flags(id, Flags::default())?;
    }
    assert!(f.take()?.is_empty());
    // Read at last, it is new mail like any other.
    f.store.upsert_message_header(&mail(
        f.inbox,
        5,
        Some("<e@example.net>"),
        "bob@example.net",
        NOW - 30,
    ))?;
    assert_eq!(subjects(&f.take()?), ["Message 5"]);
    Ok(())
}

#[test]
fn a_resync_with_new_rows_and_uids_does_not_notify_again() -> R {
    let f = fixture()?;
    assert!(f.take()?.is_empty());
    f.store.upsert_message_header(&mail(
        f.inbox,
        2,
        Some("<b@example.net>"),
        "bob@example.net",
        NOW - 30,
    ))?;
    assert_eq!(f.take_acked()?.len(), 1);
    // UIDVALIDITY reset: the folder's messages are dropped and come back with new UIDs.
    assert!(f.store.reset_folder(f.inbox, 2, 1000)?);
    f.store.upsert_message_header(&mail(
        f.inbox,
        900,
        Some("<b@example.net>"),
        "bob@example.net",
        NOW - 30,
    ))?;
    assert!(f.take()?.is_empty());
    Ok(())
}

#[test]
fn read_old_own_and_draft_messages_are_skipped() -> R {
    let f = fixture()?;
    assert!(f.take()?.is_empty());
    let mut read = mail(
        f.inbox,
        3,
        Some("<read@example.net>"),
        "bob@example.net",
        NOW - 10,
    );
    read.flags.seen = true;
    f.store.upsert_message_header(&read)?;
    f.store.upsert_message_header(&mail(
        f.inbox,
        4,
        Some("<old@example.net>"),
        "bob@example.net",
        SINCE - 1,
    ))?;
    f.store.upsert_message_header(&mail(
        f.inbox,
        5,
        Some("<own@example.net>"),
        "Alice@Example.org",
        NOW - 10,
    ))?;
    let mut draft = mail(
        f.inbox,
        6,
        Some("<draft@example.net>"),
        "bob@example.net",
        NOW - 10,
    );
    draft.flags.draft = true;
    f.store.upsert_message_header(&draft)?;
    assert!(f.take()?.is_empty());
    Ok(())
}

#[test]
fn messages_without_a_message_id_are_notified_once() -> R {
    let f = fixture()?;
    assert!(f.take()?.is_empty());
    f.store
        .upsert_message_header(&mail(f.inbox, 7, None, "bob@example.net", NOW - 10))?;
    f.store
        .upsert_message_header(&mail(f.inbox, 8, None, "bob@example.net", NOW - 10))?;
    assert_eq!(f.take_acked()?.len(), 2);
    assert!(f.take()?.is_empty());
    Ok(())
}

#[test]
fn the_limit_leaves_the_rest_for_next_time() -> R {
    let f = fixture()?;
    assert!(f.take()?.is_empty());
    for uid in 10..15 {
        f.store.upsert_message_header(&mail(
            f.inbox,
            uid,
            Some(&format!("<{uid}@example.net>")),
            "bob@example.net",
            NOW - 100 + i64::from(uid),
        ))?;
    }
    let first = f
        .store
        .take_new_mail(f.account, f.inbox, "alice@example.org", SINCE, NOW, 3)?;
    assert_eq!(
        first.iter().map(|m| m.subject.as_str()).collect::<Vec<_>>(),
        ["Message 10", "Message 11", "Message 12"]
    );
    f.store.ack_new_mail(first.iter().map(NewMail::ack_key))?;
    assert_eq!(f.take()?.len(), 2);
    Ok(())
}

#[test]
fn reopening_the_same_store_does_not_notify_again() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("n.db");
    let (account, inbox) = {
        let store = Store::open(&path)?;
        let account = store.insert_account(&account())?;
        let inbox = store.upsert_folder(&self::inbox(account, Some(1)))?;
        assert!(store
            .take_new_mail(account, inbox, "alice@example.org", SINCE, NOW, 50)?
            .is_empty());
        store.upsert_message_header(&mail(
            inbox,
            2,
            Some("<b@example.net>"),
            "bob@example.net",
            NOW - 30,
        ))?;
        let got = store.take_new_mail(account, inbox, "alice@example.org", SINCE, NOW, 50)?;
        assert_eq!(got.len(), 1);
        store.ack_new_mail([got[0].ack_key()])?;
        (account, inbox)
    };
    let store = Store::open(&path)?;
    assert!(store
        .take_new_mail(account, inbox, "alice@example.org", SINCE, NOW, 50)?
        .is_empty());
    Ok(())
}

// #1350: a take is final only once the app acknowledges it.

/// A store in a file, so the tests can read `notified` directly.
struct FileFixture {
    _dir: tempfile::TempDir,
    path: std::path::PathBuf,
    f: Fixture,
}

fn file_fixture() -> Result<FileFixture, Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("n.db");
    let store = Store::open(&path)?;
    let account = store.insert_account(&account())?;
    let inbox = store.upsert_folder(&inbox(account, Some(1)))?;
    Ok(FileFixture {
        _dir: dir,
        path,
        f: Fixture {
            store,
            account,
            inbox,
        },
    })
}

/// `(key, acked, deliveries)` of a `notified` row.
type Row = (String, i64, i64);

impl FileFixture {
    /// Every `notified` row, by key.
    fn rows(&self) -> Result<Vec<Row>, Box<dyn std::error::Error>> {
        let conn = rusqlite::Connection::open(&self.path)?;
        let mut stmt = conn.prepare("SELECT key, acked, deliveries FROM notified ORDER BY key")?;
        let rows = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}

fn subjects(mail: &[NewMail]) -> Vec<&str> {
    mail.iter().map(|m| m.subject.as_str()).collect()
}

#[test]
fn unacknowledged_mail_comes_back_until_acknowledged() -> R {
    let ff = file_fixture()?;
    let f = &ff.f;
    assert!(f.take()?.is_empty()); // first look
    f.store.upsert_message_header(&mail(
        f.inbox,
        2,
        Some("<m@example.net>"),
        "bob@example.net",
        NOW - 30,
    ))?;
    assert_eq!(subjects(&f.take()?), ["Message 2"]);
    assert_eq!(ff.rows()?, [("<m@example.net>".to_string(), 0, 1)]);
    let again = f.take()?;
    assert_eq!(subjects(&again), ["Message 2"], "no ack: returned again");
    assert_eq!(ff.rows()?, [("<m@example.net>".to_string(), 0, 2)]);
    assert_eq!(f.store.ack_new_mail(again.iter().map(NewMail::ack_key))?, 1);
    assert_eq!(ff.rows()?, [("<m@example.net>".to_string(), 1, 2)]);
    assert!(f.take()?.is_empty(), "acknowledged: never again");
    assert!(f.take()?.is_empty());
    Ok(())
}

#[test]
fn unacknowledged_mail_is_returned_at_most_three_times() -> R {
    let f = fixture()?;
    assert!(f.take()?.is_empty());
    f.store.upsert_message_header(&mail(
        f.inbox,
        2,
        Some("<m@example.net>"),
        "bob@example.net",
        NOW - 30,
    ))?;
    for n in 1..=3 {
        assert_eq!(subjects(&f.take()?), ["Message 2"], "delivery {n}");
    }
    assert!(f.take()?.is_empty(), "4th take");
    assert!(f.take()?.is_empty());
    Ok(())
}

#[test]
fn unacknowledged_mail_read_meanwhile_is_not_returned_again() -> R {
    let f = fixture()?;
    assert!(f.take()?.is_empty());
    let m = mail(
        f.inbox,
        2,
        Some("<m@example.net>"),
        "bob@example.net",
        NOW - 30,
    );
    let id = f.store.upsert_message_header(&m)?;
    assert_eq!(f.take()?.len(), 1);
    // Read in the app before the next take.
    let seen = Flags {
        seen: true,
        ..Flags::default()
    };
    f.store.set_flags(id, seen)?;
    assert!(f.take()?.is_empty());
    // Marked unread again later: still not "new mail".
    f.store.set_flags(id, Flags::default())?;
    assert!(f.take()?.is_empty());
    Ok(())
}

#[test]
fn unacknowledged_mail_deleted_or_moved_meanwhile_is_not_returned_again() -> R {
    let f = fixture()?;
    assert!(f.take()?.is_empty());
    let deleted = f.store.upsert_message_header(&mail(
        f.inbox,
        2,
        Some("<deleted@example.net>"),
        "bob@example.net",
        NOW - 30,
    ))?;
    let moved = f.store.upsert_message_header(&mail(
        f.inbox,
        3,
        Some("<moved@example.net>"),
        "bob@example.net",
        NOW - 20,
    ))?;
    assert_eq!(f.take()?.len(), 2);
    let flagged = Flags {
        deleted: true,
        ..Flags::default()
    };
    f.store.set_flags(deleted, flagged)?;
    // Moved away: its inbox row goes and a row in another folder comes.
    let archive = f.store.upsert_folder(&NewFolder {
        remote_name: "Archive".into(),
        display_name: "Archive".into(),
        role: Some(FolderRole::Archive),
        ..inbox(f.account, Some(1))
    })?;
    f.store.delete_message_rows(&[moved])?;
    f.store.upsert_message_header(&mail(
        archive,
        9,
        Some("<moved@example.net>"),
        "bob@example.net",
        NOW - 20,
    ))?;
    assert!(f.take()?.is_empty());
    // The deleted flag taken back, the move undone: still not new.
    f.store.set_flags(deleted, Flags::default())?;
    f.store.upsert_message_header(&mail(
        f.inbox,
        4,
        Some("<moved@example.net>"),
        "bob@example.net",
        NOW - 20,
    ))?;
    assert!(f.take()?.is_empty());
    Ok(())
}

#[test]
fn unacknowledged_mail_whose_row_is_briefly_gone_comes_back_with_it() -> R {
    // The inbox is downloaded again (a UIDVALIDITY change): for a while the
    // message has no row at all. That isn't "read or moved" (#1350 review).
    let f = fixture()?;
    assert!(f.take()?.is_empty());
    let m = f.store.upsert_message_header(&mail(
        f.inbox,
        2,
        Some("<gap@example.net>"),
        "bob@example.net",
        NOW - 30,
    ))?;
    assert_eq!(f.take()?.len(), 1);
    f.store.delete_message_rows(&[m])?;
    assert!(f.take()?.is_empty(), "no row, nothing to show");
    f.store.upsert_message_header(&mail(
        f.inbox,
        50,
        Some("<gap@example.net>"),
        "bob@example.net",
        NOW - 30,
    ))?;
    let back = f.take()?;
    assert_eq!(subjects(&back), ["Message 50"]);
    Ok(())
}

#[test]
fn the_first_look_records_the_inbox_as_acknowledged() -> R {
    let ff = file_fixture()?;
    let f = &ff.f;
    f.store.upsert_message_header(&mail(
        f.inbox,
        1,
        Some("<a@example.net>"),
        "bob@example.net",
        NOW - 60,
    ))?;
    assert!(f.take()?.is_empty());
    assert_eq!(ff.rows()?, [("<a@example.net>".to_string(), 1, 0)]);
    assert!(f.take()?.is_empty());
    Ok(())
}

#[test]
fn a_message_without_a_message_id_is_acknowledged_by_its_uid_key() -> R {
    let ff = file_fixture()?;
    let f = &ff.f;
    assert!(f.take()?.is_empty());
    f.store
        .upsert_message_header(&mail(f.inbox, 7, None, "bob@example.net", NOW - 10))?;
    assert_eq!(f.take()?.len(), 1);
    let again = f.take()?;
    assert_eq!(again.len(), 1, "no ack: returned again");
    f.store.ack_new_mail(again.iter().map(NewMail::ack_key))?;
    let key = format!("uid:{}:7", f.inbox.0);
    assert_eq!(ff.rows()?, [(key, 1, 2)]);
    assert!(f.take()?.is_empty());
    Ok(())
}

#[test]
fn mail_deleted_after_its_take_is_still_acknowledged_and_unknown_keys_are_ignored() -> R {
    let f = fixture()?;
    assert!(f.take()?.is_empty());
    let m = f.store.upsert_message_header(&mail(
        f.inbox,
        2,
        Some("<m@example.net>"),
        "bob@example.net",
        NOW - 30,
    ))?;
    let got = f.take()?;
    assert_eq!(got.len(), 1);
    f.store.delete_message_rows(&[m])?;
    let unknown = [
        (f.account, "<unknown@example.net>"),
        (AccountId(9_999), "<m@example.net>"),
    ];
    assert_eq!(f.store.ack_new_mail(unknown)?, 0);
    assert_eq!(f.store.ack_new_mail(got.iter().map(NewMail::ack_key))?, 1);
    assert!(f.take()?.is_empty());
    Ok(())
}

/// The row a take returned can be replaced before the ack: a folder
/// downloaded again after a UIDVALIDITY change, a move, Gmail's copies. The
/// ack still lands, so the new row isn't notified again (#1350).
#[test]
fn mail_whose_row_is_replaced_after_its_take_is_still_acknowledged() -> R {
    let f = fixture()?;
    assert!(f.take()?.is_empty());
    let old = f.store.upsert_message_header(&mail(
        f.inbox,
        2,
        Some("<m@example.net>"),
        "bob@example.net",
        NOW - 30,
    ))?;
    let got = f.take()?;
    assert_eq!(got.len(), 1);
    f.store.delete_message_rows(&[old])?;
    let new = f.store.upsert_message_header(&mail(
        f.inbox,
        40,
        Some("<m@example.net>"),
        "bob@example.net",
        NOW - 30,
    ))?;
    assert_ne!(new, old);
    assert_eq!(f.store.ack_new_mail(got.iter().map(NewMail::ack_key))?, 1);
    assert!(f.take()?.is_empty(), "the new row has the acknowledged key");
    Ok(())
}

#[test]
fn a_removed_account_takes_its_pending_rows_with_it() -> R {
    let ff = file_fixture()?;
    let f = &ff.f;
    assert!(f.take()?.is_empty());
    f.store.upsert_message_header(&mail(
        f.inbox,
        2,
        Some("<m@example.net>"),
        "bob@example.net",
        NOW - 30,
    ))?;
    let got = f.take()?;
    assert_eq!(got.len(), 1);
    f.store.delete_account(f.account)?;
    assert_eq!(f.store.ack_new_mail(got.iter().map(NewMail::ack_key))?, 0);
    assert!(ff.rows()?.is_empty());
    Ok(())
}

#[test]
fn pending_mail_counts_toward_the_limit_oldest_first() -> R {
    let f = fixture()?;
    assert!(f.take()?.is_empty());
    f.store.upsert_message_header(&mail(
        f.inbox,
        2,
        Some("<old@example.net>"),
        "bob@example.net",
        NOW - 60,
    ))?;
    let take_one = || {
        f.store
            .take_new_mail(f.account, f.inbox, "alice@example.org", SINCE, NOW, 1)
    };
    assert_eq!(subjects(&take_one()?), ["Message 2"]);
    f.store.upsert_message_header(&mail(
        f.inbox,
        3,
        Some("<new@example.net>"),
        "bob@example.net",
        NOW - 10,
    ))?;
    assert_eq!(
        subjects(&take_one()?),
        ["Message 2"],
        "the pending one first"
    );
    Ok(())
}

#[test]
fn a_pending_row_is_pruned_after_ninety_days() -> R {
    let ff = file_fixture()?;
    let f = &ff.f;
    assert!(f.take()?.is_empty());
    f.store.upsert_message_header(&mail(
        f.inbox,
        2,
        Some("<m@example.net>"),
        "bob@example.net",
        NOW - 30,
    ))?;
    assert_eq!(f.take()?.len(), 1);
    assert_eq!(ff.rows()?.len(), 1);
    let later = NOW + 91 * 24 * 3600;
    f.store.take_new_mail(
        f.account,
        f.inbox,
        "alice@example.org",
        later - 7 * 24 * 3600,
        later,
        50,
    )?;
    assert!(ff.rows()?.is_empty());
    Ok(())
}

/// #1454: each stored copy of a key, and whether it still looks like new
/// mail. The folder is returned, not judged: the core decides which one is
/// the inbox.
#[test]
fn copies_of_key_tell_whether_each_copy_still_looks_new() -> R {
    let f = fixture()?;
    let row = |uid: u32| {
        f.store.upsert_message_header(&mail(
            f.inbox,
            uid,
            Some(&format!("<{uid}@example.net>")),
            "bob@example.net",
            NOW - 60,
        ))
    };
    let flag = |id: MessageId, flags: Flags| f.store.set_flags(id, flags);
    row(1)?; // unread
    let read = row(2)?;
    flag(
        read,
        Flags {
            seen: true,
            ..Flags::default()
        },
    )?;
    let deleted = row(3)?;
    flag(
        deleted,
        Flags {
            deleted: true,
            ..Flags::default()
        },
    )?;
    let hidden = row(4)?;
    f.store.set_message_hidden(hidden, true)?;
    let draft = row(5)?;
    flag(
        draft,
        Flags {
            draft: true,
            ..Flags::default()
        },
    )?;
    // Snoozed: the snooze hides the row; it's shown again here so that only
    // the snooze itself can leave it out.
    let snoozed = row(6)?;
    f.store.snooze_message(&NewSnooze {
        account_id: f.account,
        message_id_header: "<6@example.net>".into(),
        original_folder_id: Some(f.inbox),
        hide_message: Some(snoozed),
        snapshot_from: Some(snoozed),
        wake_at: NOW + 3600,
    })?;
    f.store.set_message_hidden(snoozed, false)?;
    let archive = f.store.upsert_folder(&NewFolder {
        remote_name: "Archive".into(),
        display_name: "Archive".into(),
        role: Some(FolderRole::Archive),
        ..inbox(f.account, Some(1))
    })?;
    f.store.upsert_message_header(&mail(
        archive,
        7,
        Some("<7@example.net>"),
        "bob@example.net",
        NOW - 60,
    ))?;
    // The same message twice: in the inbox, read, and in the archive, unread.
    f.store.upsert_message_header(&mail(
        archive,
        8,
        Some("<2@example.net>"),
        "bob@example.net",
        NOW - 60,
    ))?;
    let copies = |key: &str| f.store.copies_of_key(f.account, key);
    assert_eq!(copies("<1@example.net>")?, vec![(f.inbox, true)]);
    assert_eq!(
        copies("<2@example.net>")?,
        vec![(f.inbox, false), (archive, true)]
    );
    for gone in 3..=6 {
        assert_eq!(
            copies(&format!("<{gone}@example.net>"))?,
            vec![(f.inbox, false)],
            "message {gone}"
        );
    }
    assert_eq!(copies("<7@example.net>")?, vec![(archive, true)]);
    assert!(copies("<unknown@example.net>")?.is_empty());

    // Another account's copy of the same message is never one of these.
    let other = f.store.insert_account(&NewAccount {
        email: "carol@example.org".into(),
        username: "carol".into(),
        ..account()
    })?;
    let other_inbox = f.store.upsert_folder(&inbox(other, Some(1)))?;
    f.store.upsert_message_header(&mail(
        other_inbox,
        1,
        Some("<1@example.net>"),
        "bob@example.net",
        NOW - 60,
    ))?;
    assert_eq!(copies("<1@example.net>")?, vec![(f.inbox, true)]);
    assert_eq!(
        f.store.copies_of_key(other, "<1@example.net>")?,
        vec![(other_inbox, true)]
    );
    Ok(())
}

/// #1548: a message without a Message-ID is found by the key the take gave
/// it, and a folder downloaded again (a new UIDVALIDITY) finds a message
/// with one under its new row.
#[test]
fn copies_of_key_match_the_keys_the_take_gives() -> R {
    let f = fixture()?;
    assert!(f.take()?.is_empty()); // the first look
    f.store
        .upsert_message_header(&mail(f.inbox, 1, None, "bob@example.net", NOW - 60))?;
    f.store.upsert_message_header(&mail(
        f.inbox,
        2,
        Some("<2@example.net>"),
        "bob@example.net",
        NOW - 60,
    ))?;
    let taken = f.take()?;
    assert_eq!(taken.len(), 2);
    for m in &taken {
        assert_eq!(
            f.store.copies_of_key(f.account, &m.key)?,
            vec![(f.inbox, true)],
            "{}",
            m.key
        );
    }
    // A key that only looks like the UID form matches nothing else.
    assert!(f.store.copies_of_key(f.account, "uid:x:1")?.is_empty());

    // The server renumbered the inbox: every row goes, then comes back new.
    f.store.reset_folder(f.inbox, 2, 100)?;
    for m in &taken {
        assert!(f.store.copies_of_key(f.account, &m.key)?.is_empty());
    }
    f.store.upsert_message_header(&mail(
        f.inbox,
        7,
        Some("<2@example.net>"),
        "bob@example.net",
        NOW - 60,
    ))?;
    assert_eq!(
        f.store.copies_of_key(f.account, "<2@example.net>")?,
        vec![(f.inbox, true)]
    );
    Ok(())
}

#[test]
fn with_a_block_list_new_mail_waits_for_the_rules() -> R {
    // #3017: a blocked sender's mail must never notify before the rules
    // have moved it to the Trash.
    let f = fixture()?;
    assert!(f.take()?.is_empty()); // first look
    let id = f.store.upsert_message_header(&mail(
        f.inbox,
        2,
        Some("<b@example.net>"),
        "bob@example.net",
        NOW - 30,
    ))?;
    f.store
        .block_sender(f.account, BlockKind::Domain, "example.com", NOW)?;
    assert!(f.take()?.is_empty(), "the rules haven't run yet");
    // Not acked meanwhile: once the rules have run, it is new mail.
    f.store
        .mark_rules_done(f.account, id, Some("<b@example.net>"))?;
    assert_eq!(f.take_acked()?.len(), 1);

    // Without a block list nothing waits for the rules.
    f.store
        .unblock_sender(f.account, BlockKind::Domain, "example.com")?;
    f.store.upsert_message_header(&mail(
        f.inbox,
        3,
        Some("<c@example.net>"),
        "carol@example.net",
        NOW - 20,
    ))?;
    assert_eq!(f.take_acked()?.len(), 1);
    Ok(())
}
