//! An overdue snooze the server never confirmed (#1874 QA): snoozed offline,
//! still `to_snooze` at its wake time. `next_snooze_wake` counted it while
//! `take_due_snoozes` never took it, so the background wake found it due
//! again at once and rescheduled itself about 25 times a second.

use mailcrane_store::*;

type R = Result<(), Box<dyn std::error::Error>>;

const WAKE: i64 = 1_795_600_000;
const HEADER: &str = "<lunch@example.org>";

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

/// A synced message in `folder`, read when `seen`.
fn row_in(store: &Store, folder: FolderId, uid: u32, seen: bool) -> Result<MessageId, StoreError> {
    store.upsert_message_header(&NewMessageHeader {
        folder_id: folder,
        uid,
        message_id_header: Some(HEADER.into()),
        in_reply_to: None,
        references_json: "[]".into(),
        thread_id: None,
        subject: "Re: Lunch on Friday?".into(),
        from_name: Some("Ana".into()),
        from_addr: Some("ana@example.org".into()),
        to_json: "[]".into(),
        cc_json: "[]".into(),
        date: WAKE - 3600,
        internal_date: WAKE - 3600,
        size: 100,
        flags: Flags {
            seen,
            ..Flags::default()
        },
        keywords_json: "[]".into(),
        has_attachments: false,
        snippet: String::new(),
        attachment_names: None,
    })
}

/// Whether row `id` is hidden, and whether it is read, straight from the
/// database file.
fn hidden_and_seen(path: &std::path::Path, id: MessageId) -> Result<(bool, bool), rusqlite::Error> {
    rusqlite::Connection::open(path)?.query_row(
        "SELECT hidden, seen FROM messages WHERE id = ?1",
        [id.0],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
}

/// The Inbox message read and snoozed until `WAKE` on this device, never
/// synced: `to_snooze` at step 0, its row hidden.
fn snoozed_offline(
    store: &Store,
    account: AccountId,
) -> Result<(SnoozeId, FolderId, MessageId), Box<dyn std::error::Error>> {
    let inbox = folder(store, account, "INBOX", Some(FolderRole::Inbox))?;
    let row = row_in(store, inbox, 3, true)?;
    let id = store
        .snooze_message(&NewSnooze {
            account_id: account,
            message_id_header: HEADER.into(),
            original_folder_id: Some(inbox),
            hide_message: Some(row),
            snapshot_from: Some(row),
            wake_at: WAKE,
        })?
        .ok_or("snooze refused")?;
    Ok((id, inbox, row))
}

/// The lead's invariant (#1874 QA): a next wake at or before `now` always
/// has something for `take_due_snoozes(now)` to take.
fn assert_never_due_for_nothing(store: &Store, now: i64) -> R {
    if let Some(next) = store.next_snooze_wake(now)? {
        if next <= now {
            assert!(
                !store.take_due_snoozes(now)?.is_empty(),
                "next wake {next} is due at {now}, but nothing is taken"
            );
        }
    }
    Ok(())
}

/// #1874 QA row 2: snoozed offline, still offline at the wake time. On the
/// PR's head nothing was taken and the next wake stayed `WAKE`, in the past,
/// for ever. Now the message comes back on this device: shown, unread (a
/// queued action tells the server), with its notice, and nothing is due.
#[test]
fn an_overdue_snooze_the_server_never_had_comes_back_on_this_device() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    let store = Store::open(&path)?;
    let a = account(&store)?;
    let (id, inbox, row) = snoozed_offline(&store, a)?;
    assert_eq!(store.next_snooze_wake(WAKE - 60)?, Some(WAKE));
    assert_eq!(hidden_and_seen(&path, row)?, (true, true));
    assert!(store.take_due_snoozes(WAKE - 1)?.is_empty(), "not due yet");

    let now = WAKE + 120;
    let due = store.take_due_snoozes(now)?;
    assert_eq!(due.len(), 1, "the unconfirmed snooze is taken");
    assert_eq!(due[0].snooze.id, id);
    assert_eq!((due[0].hidden_in, due[0].shown_in), (None, Some(inbox)));
    assert_eq!(store.get_snooze_by_id(id)?, None, "the snooze is done");
    assert_eq!(
        hidden_and_seen(&path, row)?,
        (false, false),
        "shown and unread"
    );
    let ops = store.pending_ops(a)?;
    assert_eq!(ops.len(), 1, "the unread mark is queued for the server");
    assert_eq!((ops[0].kind, ops[0].folder_id), (OpKind::MarkUnread, inbox));

    let notices = store.pending_snooze_notices(now)?;
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].local_message_id, Some(row));
    assert_eq!(notices[0].subject, "Re: Lunch on Friday?");
    assert_eq!(notices[0].sender, "Ana");

    assert_eq!(store.next_snooze_wake(now)?, None, "nothing left to wake");
    assert!(store.take_due_snoozes(now + 60)?.is_empty(), "taken once");
    Ok(())
}

/// Unread already: shown, with no action queued.
#[test]
fn an_unread_unconfirmed_snooze_comes_back_without_an_action() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    let inbox = folder(&store, a, "INBOX", Some(FolderRole::Inbox))?;
    let row = row_in(&store, inbox, 3, false)?;
    store.snooze_message(&NewSnooze {
        account_id: a,
        message_id_header: HEADER.into(),
        original_folder_id: Some(inbox),
        hide_message: Some(row),
        snapshot_from: Some(row),
        wake_at: WAKE,
    })?;
    assert_eq!(store.take_due_snoozes(WAKE)?.len(), 1);
    assert!(store.pending_ops(a)?.is_empty());
    assert_eq!(store.pending_snooze_notices(WAKE)?.len(), 1);
    Ok(())
}

/// Its hidden row removed by a sync meanwhile: the snooze is dropped, so the
/// next sync of the folder brings the message back, and the notice keeps
/// the snapshot.
#[test]
fn an_unconfirmed_snooze_whose_row_is_gone_still_wakes() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    let (id, _inbox, row) = snoozed_offline(&store, a)?;
    store.delete_message_row(row)?;
    let due = store.take_due_snoozes(WAKE)?;
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].shown_in, None);
    assert_eq!(store.get_snooze_by_id(id)?, None);
    assert!(store.pending_ops(a)?.is_empty());
    let notices = store.pending_snooze_notices(WAKE)?;
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].subject, "Re: Lunch on Friday?");
    assert_eq!(store.next_snooze_wake(WAKE)?, None);
    Ok(())
}

/// Snoozed again while already in Snoozed (`to_snooze` at step 0 with no
/// hidden row): the message is in Snoozed on the server, so it wakes like
/// any snooze there, `to_wake`, for the sync to move it back.
#[test]
fn an_unconfirmed_snooze_again_in_snoozed_wakes_for_the_move_back() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    let snoozed = folder(&store, a, "Snoozed", None)?;
    let row = row_in(&store, snoozed, 7, true)?;
    let id = store
        .snooze_message(&NewSnooze {
            account_id: a,
            message_id_header: HEADER.into(),
            original_folder_id: None,
            hide_message: None,
            snapshot_from: Some(row),
            wake_at: WAKE,
        })?
        .ok_or("snooze refused")?;
    let due = store.take_due_snoozes(WAKE)?;
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].hidden_in, Some(snoozed));
    let s = store
        .get_snooze_by_id(id)?
        .ok_or("kept for the move back")?;
    assert_eq!((s.state, s.step), (SnoozeState::ToWake, 0));
    assert_eq!(
        store.next_snooze_wake(WAKE)?,
        None,
        "woken rows don't count"
    );
    Ok(())
}

/// #1874 self-review: the snooze's row id now names another message (ids are
/// reused once the highest row is gone). The wake leaves that message alone.
#[test]
fn an_unconfirmed_wake_never_touches_another_message_with_the_same_id() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    let store = Store::open(&path)?;
    let a = account(&store)?;
    let (id, _inbox, row) = snoozed_offline(&store, a)?;
    rusqlite::Connection::open(&path)?.execute(
        "UPDATE messages SET message_id_header = '<other@example.org>' WHERE id = ?1",
        [row.0],
    )?;
    let due = store.take_due_snoozes(WAKE)?;
    assert_eq!((due.len(), due[0].shown_in), (1, None));
    assert_eq!(hidden_and_seen(&path, row)?, (true, true), "left alone");
    assert!(store.pending_ops(a)?.is_empty());
    assert!(store.get_snooze_by_id(id)?.is_none());
    Ok(())
}

/// #1874 self-review: snoozed again from another copy (a Gmail label) while a
/// copy is in Snoozed. It has a hidden row, but the server has the message
/// in Snoozed, so the snooze is kept for the move back, not dropped here,
/// and the label copy, which never left its folder, is shown again.
#[test]
fn a_snooze_from_a_label_copy_with_a_copy_in_snoozed_wakes_for_the_move_back() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    let store = Store::open(&path)?;
    let a = account(&store)?;
    let work = folder(&store, a, "Work", None)?;
    let snoozed = folder(&store, a, "Snoozed", None)?;
    let label_copy = row_in(&store, work, 4, true)?;
    row_in(&store, snoozed, 8, true)?;
    let id = store
        .snooze_message(&NewSnooze {
            account_id: a,
            message_id_header: HEADER.into(),
            original_folder_id: Some(work),
            hide_message: Some(label_copy),
            snapshot_from: Some(label_copy),
            wake_at: WAKE,
        })?
        .ok_or("snooze refused")?;
    let due = store.take_due_snoozes(WAKE)?;
    assert_eq!(due.len(), 1);
    assert_eq!(
        (due[0].hidden_in, due[0].shown_in),
        (Some(snoozed), Some(work))
    );
    let s = store
        .get_snooze_by_id(id)?
        .ok_or("kept for the move back")?;
    assert_eq!(s.state, SnoozeState::ToWake);
    // The label copy never left Work: shown again now (#1874 review), and
    // the snooze no longer points at it.
    assert_eq!(hidden_and_seen(&path, label_copy)?, (false, true));
    assert_eq!(s.local_message_id, None);
    assert!(store.pending_ops(a)?.is_empty());
    Ok(())
}

/// A due snooze whose move to Snoozed is under way (past step 0) can't be
/// taken until a sync finishes the move: the next wake is put off by
/// `SNOOZE_RECHECK_SECS`, never due at once. Once the move is done it wakes.
#[test]
fn a_due_snooze_mid_move_is_rechecked_later_not_at_once() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    let (id, _inbox, _row) = snoozed_offline(&store, a)?;
    store.set_snooze_step(id, 2, Some(42))?;
    // Not due yet: its own time.
    assert_eq!(
        store.next_snooze_wake(WAKE - SNOOZE_RECHECK_SECS - 1)?,
        Some(WAKE)
    );
    let now = WAKE + 600;
    assert!(store.take_due_snoozes(now)?.is_empty(), "left to the sync");
    assert_eq!(
        store.next_snooze_wake(now)?,
        Some(now + SNOOZE_RECHECK_SECS)
    );
    assert_never_due_for_nothing(&store, now)?;
    // The sync finishes the move: it is takeable, and due.
    store.finish_snooze(id, true)?;
    assert_eq!(store.next_snooze_wake(now)?, Some(WAKE));
    assert_eq!(store.take_due_snoozes(now)?.len(), 1);
    Ok(())
}

/// The earliest takeable row wins over a row put off mid-move.
#[test]
fn a_takeable_row_is_still_the_next_wake_beside_a_row_mid_move() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    let (id, _inbox, _row) = snoozed_offline(&store, a)?;
    store.set_snooze_step(id, 1, Some(42))?;
    let other = store
        .snooze_message(&NewSnooze {
            account_id: a,
            message_id_header: "<other@example.org>".into(),
            original_folder_id: None,
            hide_message: None,
            snapshot_from: None,
            wake_at: WAKE + 60,
        })?
        .ok_or("snooze refused")?;
    store.finish_snooze(other, true)?;
    assert_eq!(store.next_snooze_wake(WAKE + 30)?, Some(WAKE + 60));
    assert_never_due_for_nothing(&store, WAKE + 30)?;
    assert_eq!(store.next_snooze_wake(WAKE + 90)?, Some(WAKE + 60));
    assert_never_due_for_nothing(&store, WAKE + 90)?;
    Ok(())
}
