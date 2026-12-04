//! "Back from snooze" notices wait for the app's acknowledgement (#1350).

use mailcrane_store::*;

type R = Result<(), Box<dyn std::error::Error>>;

const WAKE: i64 = 1_795_600_000;

fn account(store: &Store) -> Result<AccountId, StoreError> {
    store.insert_account(&NewAccount {
        display_name: "A".into(),
        email: "a@example.org".into(),
        imap_host: "imap.example.org".into(),
        imap_port: 993,
        imap_security: Security::Tls,
        smtp_host: "smtp.example.org".into(),
        smtp_port: 465,
        smtp_security: Security::Tls,
        username: "a".into(),
    })
}

/// A snooze of `header` on the server, due at `WAKE`.
fn snoozed(
    store: &Store,
    account: AccountId,
    header: &str,
) -> Result<SnoozeId, Box<dyn std::error::Error>> {
    let id = store
        .snooze_message(&NewSnooze {
            account_id: account,
            message_id_header: header.into(),
            original_folder_id: None,
            hide_message: None,
            snapshot_from: None,
            wake_at: WAKE,
        })?
        .ok_or("snooze refused")?;
    store.finish_snooze(id, true)?;
    Ok(id)
}

fn headers(notices: &[SnoozeNotice]) -> Vec<&str> {
    notices
        .iter()
        .map(|n| n.message_id_header.as_str())
        .collect()
}

#[test]
fn waking_writes_one_notice_per_woken_snooze() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    snoozed(&store, a, "<m1@example.org>")?;
    snoozed(&store, a, "<m2@example.org>")?;
    assert!(
        store.pending_snooze_notices(WAKE)?.is_empty(),
        "none woke yet"
    );
    assert_eq!(store.take_due_snoozes(WAKE)?.len(), 2);
    let notices = store.pending_snooze_notices(WAKE)?;
    assert_eq!(headers(&notices), ["<m1@example.org>", "<m2@example.org>"]);
    assert!(notices
        .iter()
        .all(|n| n.account_id == a && n.woken_at == WAKE && n.deliveries == 1));
    // A second take wakes nothing more and writes no more notices.
    assert!(store.take_due_snoozes(WAKE + 60)?.is_empty());
    assert_eq!(store.pending_snooze_notices(WAKE + 60)?.len(), 2);
    Ok(())
}

#[test]
fn a_notice_comes_back_until_acknowledged_at_most_three_times() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    snoozed(&store, a, "<m1@example.org>")?;
    snoozed(&store, a, "<m2@example.org>")?;
    store.take_due_snoozes(WAKE)?;
    let first = store.pending_snooze_notices(WAKE)?;
    assert_eq!(first.len(), 2);
    // m1 is acknowledged; m2 never is.
    assert_eq!(store.ack_snooze_notices(&[first[0].id])?, 1);
    for n in 2..=3 {
        let again = store.pending_snooze_notices(WAKE)?;
        assert_eq!(headers(&again), ["<m2@example.org>"], "delivery {n}");
        assert_eq!(again[0].deliveries, n);
    }
    assert!(store.pending_snooze_notices(WAKE)?.is_empty(), "4th call");
    Ok(())
}

#[test]
fn acknowledging_unknown_notices_is_no_error_and_removed_accounts_cascade() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    snoozed(&store, a, "<m1@example.org>")?;
    store.take_due_snoozes(WAKE)?;
    assert_eq!(store.ack_snooze_notices(&[9_999])?, 0);
    let notices = store.pending_snooze_notices(WAKE)?;
    assert_eq!(notices.len(), 1);
    store.delete_account(a)?;
    assert_eq!(store.ack_snooze_notices(&[notices[0].id])?, 0);
    assert!(store.pending_snooze_notices(WAKE)?.is_empty());
    Ok(())
}

#[test]
fn a_notice_is_pruned_after_ninety_days() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    snoozed(&store, a, "<m1@example.org>")?;
    store.take_due_snoozes(WAKE)?;
    assert!(store
        .pending_snooze_notices(WAKE + 91 * 24 * 3600)?
        .is_empty());
    Ok(())
}

fn folder(
    store: &Store,
    account: AccountId,
    name: &str,
    role: Option<FolderRole>,
) -> Result<FolderId, StoreError> {
    store.upsert_folder(&NewFolder {
        account_id: account,
        remote_name: name.into(),
        display_name: name.into(),
        delimiter: Some("/".into()),
        role,
        uidvalidity: Some(1),
        uidnext: Some(100),
        highestmodseq: None,
        is_subscribed: true,
        selectable: true,
        virtual_role: None,
    })
}

/// A synced message in `folder`.
#[allow(clippy::too_many_arguments)]
fn row_in(
    store: &Store,
    folder: FolderId,
    uid: u32,
    header: &str,
    subject: &str,
    from_name: Option<&str>,
    from_addr: Option<&str>,
) -> Result<MessageId, StoreError> {
    store.upsert_message_header(&NewMessageHeader {
        folder_id: folder,
        uid,
        message_id_header: Some(header.into()),
        in_reply_to: None,
        references_json: "[]".into(),
        thread_id: None,
        subject: subject.into(),
        from_name: from_name.map(Into::into),
        from_addr: from_addr.map(Into::into),
        to_json: "[]".into(),
        cc_json: "[]".into(),
        date: WAKE - 3600,
        internal_date: WAKE - 3600,
        size: 100,
        flags: Flags::default(),
        keywords_json: "[]".into(),
        has_attachments: false,
        snippet: String::new(),
    })
}

/// A synced message in a folder named "Snoozed", for the notice to point at.
fn snoozed_row(
    store: &Store,
    account: AccountId,
    header: &str,
    from_name: Option<&str>,
) -> Result<MessageId, StoreError> {
    let snoozed = folder(store, account, "Snoozed", None)?;
    row_in(
        store,
        snoozed,
        7,
        header,
        "Lunch on Friday",
        from_name,
        Some("bob@example.net"),
    )
}

/// Whether row `id` is hidden, read straight from the database file.
fn hidden(path: &std::path::Path, id: MessageId) -> Result<bool, rusqlite::Error> {
    rusqlite::Connection::open(path)?.query_row(
        "SELECT hidden FROM messages WHERE id = ?1",
        [id.0],
        |r| r.get(0),
    )
}

fn seen(store: &Store, id: MessageId) -> Result<(), StoreError> {
    store.set_flags(
        id,
        Flags {
            seen: true,
            ..Flags::default()
        },
    )?;
    Ok(())
}

/// #1368 item 4: taking a due snooze fills its notice and hides its row in
/// the same transaction, so a crash right after the take loses nothing. On
/// main the notice had no row, subject or sender until `wake_due` went on.
#[test]
fn a_take_alone_fills_the_notice_and_hides_the_row() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    let store = Store::open(&path)?;
    let a = account(&store)?;
    snoozed(&store, a, "<m1@example.org>")?;
    let row = snoozed_row(&store, a, "<m1@example.org>", Some("Bob"))?;
    let due = store.take_due_snoozes(WAKE)?;
    assert_eq!(due.len(), 1);
    assert!(due[0].hidden_in.is_some());
    // Nothing else runs between the take and the delivery.
    let notices = store.pending_snooze_notices(WAKE)?;
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].local_message_id, Some(row));
    assert_eq!(notices[0].subject, "Lunch on Friday");
    assert_eq!(notices[0].sender, "Bob");
    assert!(hidden(&path, row)?, "the Snoozed row is hidden");
    Ok(())
}

/// #1368 tricky input: no Snoozed folder at wake: no row, nothing hidden,
/// no failure.
#[test]
fn a_take_without_a_snoozed_folder_still_writes_the_notice() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    snoozed(&store, a, "<m1@example.org>")?;
    let due = store.take_due_snoozes(WAKE)?;
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].hidden_in, None);
    let notices = store.pending_snooze_notices(WAKE)?;
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].local_message_id, None);
    Ok(())
}

/// A snooze made from the Inbox, its move to Snoozed done (the hidden row
/// deleted), with no Snoozed sync since.
fn snoozed_from_inbox(
    store: &Store,
    account: AccountId,
    header: &str,
    from_name: Option<&str>,
    from_addr: Option<&str>,
) -> Result<(SnoozeId, FolderId), Box<dyn std::error::Error>> {
    let inbox = folder(store, account, "INBOX", Some(FolderRole::Inbox))?;
    let row = row_in(
        store,
        inbox,
        3,
        header,
        "Test message 174",
        from_name,
        from_addr,
    )?;
    let id = store
        .snooze_message(&NewSnooze {
            account_id: account,
            message_id_header: header.into(),
            original_folder_id: Some(inbox),
            hide_message: Some(row),
            snapshot_from: Some(row),
            wake_at: WAKE,
        })?
        .ok_or("snooze refused")?;
    store.finish_snooze(id, true)?;
    assert_eq!(
        store.find_message_by_header(inbox, header)?,
        None,
        "the hidden row is gone"
    );
    Ok((id, inbox))
}

/// #1386: the subject and sender are kept when the snooze is made, so a
/// notice has them with no row anywhere, on every delivery.
#[test]
fn a_notice_without_any_row_has_the_snapshot_on_every_delivery() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    snoozed_from_inbox(
        &store,
        a,
        "<m1@example.org>",
        Some("Dev Mail"),
        Some("dev@example.org"),
    )?;
    let kept = store.get_snooze(a, "<m1@example.org>")?.ok_or("snooze")?;
    assert_eq!(
        (kept.subject.as_str(), kept.sender.as_str()),
        ("Test message 174", "Dev Mail")
    );
    store.take_due_snoozes(WAKE)?;
    for delivery in 1..=3 {
        let notices = store.pending_snooze_notices(WAKE)?;
        assert_eq!(notices.len(), 1, "delivery {delivery}");
        assert_eq!(notices[0].subject, "Test message 174");
        assert_eq!(notices[0].sender, "Dev Mail");
        assert_eq!(notices[0].local_message_id, None);
    }
    Ok(())
}

/// #1386: a blank display name gives the address, as for new mail.
#[test]
fn a_blank_sender_name_falls_back_to_the_address() -> R {
    for name in [None, Some(""), Some("   ")] {
        let store = Store::open_in_memory()?;
        let a = account(&store)?;
        snoozed_from_inbox(&store, a, "<m1@example.org>", name, Some("dev@example.org"))?;
        store.take_due_snoozes(WAKE)?;
        let notices = store.pending_snooze_notices(WAKE)?;
        assert_eq!(notices[0].sender, "dev@example.org", "{name:?}");
    }
    // A Snoozed row with a blank name, for a snooze with no snapshot.
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    snoozed(&store, a, "<m1@example.org>")?;
    snoozed_row(&store, a, "<m1@example.org>", Some(" "))?;
    store.take_due_snoozes(WAKE)?;
    assert_eq!(
        store.pending_snooze_notices(WAKE)?[0].sender,
        "bob@example.net"
    );
    Ok(())
}

/// #1386: snoozing again keeps the snapshot where the new one has nothing,
/// and takes the new text where it has some.
#[test]
fn snoozing_again_never_blanks_the_snapshot() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    let (_, inbox) = snoozed_from_inbox(
        &store,
        a,
        "<m1@example.org>",
        Some("Dev Mail"),
        Some("dev@example.org"),
    )?;
    // Again from Snoozed, before it wakes, with no row to read.
    let again = NewSnooze {
        account_id: a,
        message_id_header: "<m1@example.org>".into(),
        original_folder_id: None,
        hide_message: None,
        snapshot_from: None,
        wake_at: WAKE + 60,
    };
    store.snooze_message(&again)?;
    let kept = store.get_snooze(a, "<m1@example.org>")?.ok_or("snooze")?;
    assert_eq!(
        (kept.subject.as_str(), kept.sender.as_str(), kept.wake_at),
        ("Test message 174", "Dev Mail", WAKE + 60)
    );
    // Again from a row with an empty subject but a sender: only the sender
    // changes.
    let row = row_in(&store, inbox, 9, "<m1@example.org>", "", Some("Eve"), None)?;
    store.snooze_message(&NewSnooze {
        snapshot_from: Some(row),
        ..again
    })?;
    let kept = store.get_snooze(a, "<m1@example.org>")?.ok_or("snooze")?;
    assert_eq!(
        (kept.subject.as_str(), kept.sender.as_str()),
        ("Test message 174", "Eve")
    );
    Ok(())
}

/// #1386: a snooze learnt from another install's keyword keeps the
/// keyworded row's subject and sender.
#[test]
fn a_learnt_snooze_keeps_the_keyworded_rows_text() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    let row = snoozed_row(&store, a, "<m1@example.org>", Some("Bob"))?;
    assert!(store.learn_snooze(a, "<m1@example.org>", WAKE, Some(row))?);
    let learnt = store.get_snooze(a, "<m1@example.org>")?.ok_or("snooze")?;
    assert_eq!(
        (learnt.subject.as_str(), learnt.sender.as_str()),
        ("Lunch on Friday", "Bob")
    );
    // The row is gone by the wake; the notice keeps the text.
    store.delete_message_row(row)?;
    store.take_due_snoozes(WAKE)?;
    let notices = store.pending_snooze_notices(WAKE)?;
    assert_eq!(
        (notices[0].subject.as_str(), notices[0].sender.as_str()),
        ("Lunch on Friday", "Bob")
    );
    Ok(())
}

#[test]
fn a_notice_redelivered_after_its_row_is_gone_keeps_its_subject_and_sender() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    let id = snoozed(&store, a, "<m1@example.org>")?;
    let row = snoozed_row(&store, a, "<m1@example.org>", Some("Bob"))?;
    store.take_due_snoozes(WAKE)?;
    let first = store.pending_snooze_notices(WAKE)?;
    assert_eq!(first[0].subject, "Lunch on Friday");
    assert_eq!(first[0].sender, "Bob");
    // Not acknowledged; meanwhile the message is moved back: its Snoozed row
    // and the snooze row are gone.
    store.delete_message_row(row)?;
    store.delete_snooze(id, false)?;
    let again = store.pending_snooze_notices(WAKE)?;
    assert_eq!(again.len(), 1);
    assert_eq!(again[0].id, first[0].id);
    assert_eq!(again[0].subject, "Lunch on Friday");
    assert_eq!(again[0].sender, "Bob");
    assert_eq!(again[0].local_message_id, None, "never a dead id");
    Ok(())
}

/// A snooze made before migration 0045 has no snapshot: the Snoozed row
/// fills the notice, as before; with no row it stays empty.
#[test]
fn a_notice_without_a_snapshot_falls_back_to_the_snoozed_row() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    snoozed(&store, a, "<m1@example.org>")?;
    snoozed(&store, a, "<m2@example.org>")?;
    snoozed_row(&store, a, "<m1@example.org>", None)?;
    store.take_due_snoozes(WAKE)?;
    let notices = store.pending_snooze_notices(WAKE)?;
    assert_eq!(headers(&notices), ["<m1@example.org>", "<m2@example.org>"]);
    assert_eq!(notices[0].subject, "Lunch on Friday");
    assert_eq!(notices[0].sender, "bob@example.net");
    assert_eq!(
        (notices[1].subject.as_str(), notices[1].sender.as_str()),
        ("", "")
    );
    Ok(())
}

/// #1368 item 2: the notice points at the message's current row: the
/// stored Snoozed row while it exists, the moved-back copy once synced
/// (before Gmail's All Mail copy), and never a row that's gone.
#[test]
fn a_notice_points_at_the_current_row() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    let id = snoozed(&store, a, "<m1@example.org>")?;
    let row = snoozed_row(&store, a, "<m1@example.org>", Some("Bob"))?;
    store.take_due_snoozes(WAKE)?;
    assert_eq!(
        store.pending_snooze_notices(WAKE)?[0].local_message_id,
        Some(row)
    );
    // Moved back: the Snoozed row and the snooze row go.
    store.delete_snooze(id, false)?;
    store.delete_message_row(row)?;
    // Gmail's All Mail copy is synced first, then the Inbox copy.
    let all = folder(&store, a, "[Gmail]/All Mail", Some(FolderRole::All))?;
    let all_row = row_in(&store, all, 1, "<m1@example.org>", "Lunch", None, None)?;
    let inbox = folder(&store, a, "INBOX", Some(FolderRole::Inbox))?;
    let inbox_row = row_in(&store, inbox, 1, "<m1@example.org>", "Lunch", None, None)?;
    let notices = store.pending_snooze_notices(WAKE)?;
    assert_eq!(notices[0].local_message_id, Some(inbox_row));
    assert_ne!(Some(all_row), notices[0].local_message_id);
    Ok(())
}

/// #1368 item 5a: a message snoozed again before its notice is delivered
/// loses the notice; the next wake makes exactly one fresh one.
#[test]
fn snoozing_again_drops_the_pending_notice() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    snoozed(&store, a, "<m1@example.org>")?;
    store.take_due_snoozes(WAKE)?;
    let later = WAKE + 600;
    let id = store
        .snooze_message(&NewSnooze {
            account_id: a,
            message_id_header: "<m1@example.org>".into(),
            original_folder_id: None,
            hide_message: None,
            snapshot_from: None,
            wake_at: later,
        })?
        .ok_or("snooze refused")?;
    assert!(store.pending_snooze_notices(WAKE)?.is_empty());
    store.finish_snooze(id, true)?;
    assert_eq!(store.take_due_snoozes(later)?.len(), 1);
    assert_eq!(store.pending_snooze_notices(later)?.len(), 1);
    Ok(())
}

/// #1368 item 5b: woke twice before any delivery: only the newest notice.
#[test]
fn of_two_notices_for_one_message_only_the_newest_is_delivered() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    let id = snoozed(&store, a, "<m1@example.org>")?;
    store.take_due_snoozes(WAKE)?;
    // Snoozed again and due again, with no delivery in between.
    store.snooze_message(&NewSnooze {
        account_id: a,
        message_id_header: "<m1@example.org>".into(),
        original_folder_id: None,
        hide_message: None,
        snapshot_from: None,
        wake_at: WAKE,
    })?;
    store.finish_snooze(id, true)?;
    store.take_due_snoozes(WAKE + 60)?;
    let notices = store.pending_snooze_notices(WAKE + 60)?;
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].woken_at, WAKE + 60);
    Ok(())
}

/// #1368 item 5c: once back, a notice whose current row is read or deleted
/// is dropped; unread, or with no row synced yet, it stays. A read copy in
/// All Mail alone doesn't drop it.
#[test]
fn a_notice_for_a_message_read_since_it_came_back_is_dropped() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    let id = snoozed(&store, a, "<m1@example.org>")?;
    store.take_due_snoozes(WAKE)?;
    store.delete_snooze(id, false)?;
    assert_eq!(store.pending_snooze_notices(WAKE)?.len(), 1, "no row yet");
    let all = folder(&store, a, "[Gmail]/All Mail", Some(FolderRole::All))?;
    let all_row = row_in(&store, all, 1, "<m1@example.org>", "Lunch", None, None)?;
    seen(&store, all_row)?;
    assert_eq!(
        store.pending_snooze_notices(WAKE)?.len(),
        1,
        "All Mail's read copy"
    );
    let inbox = folder(&store, a, "INBOX", Some(FolderRole::Inbox))?;
    let inbox_row = row_in(&store, inbox, 1, "<m1@example.org>", "Lunch", None, None)?;
    seen(&store, inbox_row)?;
    // The 3rd delivery, still allowed: empty only because it was read.
    assert!(store.pending_snooze_notices(WAKE)?.is_empty(), "read");
    Ok(())
}

/// #1368 item 5c, unread: the notice stays while the row is unread.
#[test]
fn a_notice_for_an_unread_returned_message_stays() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    let id = snoozed(&store, a, "<m1@example.org>")?;
    store.take_due_snoozes(WAKE)?;
    store.delete_snooze(id, false)?;
    let inbox = folder(&store, a, "INBOX", Some(FolderRole::Inbox))?;
    let row = row_in(&store, inbox, 1, "<m1@example.org>", "Lunch", None, None)?;
    let notices = store.pending_snooze_notices(WAKE)?;
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].local_message_id, Some(row));
    Ok(())
}

/// #1368 item 5c (self-review): only the row in the folder the wake moved
/// the message to counts. A Gmail label copy still marked read from before
/// the snooze doesn't drop the notice, with or without the moved-back row.
#[test]
fn a_read_label_copy_keeps_the_notice() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    let (id, inbox) = snoozed_from_inbox(&store, a, "<m1@example.org>", Some("Bob"), None)?;
    store.take_due_snoozes(WAKE)?;
    store.delete_snooze(id, false)?;
    let work = folder(&store, a, "Work", None)?;
    let label = row_in(&store, work, 1, "<m1@example.org>", "Lunch", None, None)?;
    seen(&store, label)?;
    assert_eq!(
        store.pending_snooze_notices(WAKE)?.len(),
        1,
        "the label's read copy, no Inbox row yet"
    );
    let back = row_in(&store, inbox, 9, "<m1@example.org>", "Lunch", None, None)?;
    let notices = store.pending_snooze_notices(WAKE)?;
    assert_eq!(notices.len(), 1, "the moved-back row is unread");
    assert_eq!(notices[0].local_message_id, Some(back));
    seen(&store, back)?;
    assert!(store.pending_snooze_notices(WAKE)?.is_empty(), "read");
    Ok(())
}

/// #1368 item 5c: the destination is the folder the message was snoozed
/// from, not the Inbox, when that folder still exists.
#[test]
fn the_wake_destination_decides_not_the_inbox() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    let inbox = folder(&store, a, "INBOX", Some(FolderRole::Inbox))?;
    let work = folder(&store, a, "Work", None)?;
    let row = row_in(&store, work, 2, "<m1@example.org>", "Lunch", None, None)?;
    let id = store
        .snooze_message(&NewSnooze {
            account_id: a,
            message_id_header: "<m1@example.org>".into(),
            original_folder_id: Some(work),
            hide_message: Some(row),
            snapshot_from: Some(row),
            wake_at: WAKE,
        })?
        .ok_or("snooze refused")?;
    store.finish_snooze(id, true)?;
    store.take_due_snoozes(WAKE)?;
    store.delete_snooze(id, false)?;
    let copy = row_in(&store, inbox, 4, "<m1@example.org>", "Lunch", None, None)?;
    seen(&store, copy)?;
    assert_eq!(
        store.pending_snooze_notices(WAKE)?.len(),
        1,
        "an Inbox copy"
    );
    let back = row_in(&store, work, 5, "<m1@example.org>", "Lunch", None, None)?;
    seen(&store, back)?;
    assert!(
        store.pending_snooze_notices(WAKE)?.is_empty(),
        "read where it went back"
    );
    Ok(())
}

/// #1368 item 5c (self-review): a message moved to Trash since it came back
/// counts as deleted once no other visible copy is left, and a Trash row is
/// never the notice's row.
#[test]
fn a_notice_for_a_message_moved_to_trash_is_dropped() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    let (id, inbox) = snoozed_from_inbox(&store, a, "<m1@example.org>", Some("Bob"), None)?;
    store.take_due_snoozes(WAKE)?;
    store.delete_snooze(id, false)?;
    let back = row_in(&store, inbox, 9, "<m1@example.org>", "Lunch", None, None)?;
    let trash = folder(&store, a, "Trash", Some(FolderRole::Trash))?;
    row_in(&store, trash, 1, "<m1@example.org>", "Lunch", None, None)?;
    let notices = store.pending_snooze_notices(WAKE)?;
    assert_eq!(notices.len(), 1, "still in the Inbox too");
    assert_eq!(notices[0].local_message_id, Some(back));
    store.delete_message_row(back)?;
    assert!(
        store.pending_snooze_notices(WAKE)?.is_empty(),
        "only in Trash"
    );
    Ok(())
}

/// Two accounts with the same `Message-ID`: each notice keeps its own
/// account's text, and reading one account's copy drops only its notice.
#[test]
fn two_accounts_with_one_message_id_stay_apart() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    let b = store.insert_account(&NewAccount {
        display_name: "B".into(),
        email: "b@example.org".into(),
        imap_host: "imap.example.org".into(),
        imap_port: 993,
        imap_security: Security::Tls,
        smtp_host: "smtp.example.org".into(),
        smtp_port: 465,
        smtp_security: Security::Tls,
        username: "b".into(),
    })?;
    let (ia, _) = snoozed_from_inbox(&store, a, "<m1@example.org>", Some("Ann"), None)?;
    let (ib, inbox_b) = snoozed_from_inbox(&store, b, "<m1@example.org>", Some("Ben"), None)?;
    store.take_due_snoozes(WAKE)?;
    let notices = store.pending_snooze_notices(WAKE)?;
    let senders: Vec<(AccountId, &str)> = notices
        .iter()
        .map(|n| (n.account_id, n.sender.as_str()))
        .collect();
    assert_eq!(senders, [(a, "Ann"), (b, "Ben")]);
    store.delete_snooze(ia, false)?;
    store.delete_snooze(ib, false)?;
    let row_b = row_in(&store, inbox_b, 1, "<m1@example.org>", "x", None, None)?;
    seen(&store, row_b)?;
    let left = store.pending_snooze_notices(WAKE)?;
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].account_id, a);
    Ok(())
}
