//! Snoozes on an account with no snooze replay (JMAP, local-only) are
//! finished on the device (#1918). Only IMAP's `sync_snoozes` moved a snooze
//! on, so such an account's row stayed `to_snooze` or `to_wake` for good,
//! and a message snoozed or unsnoozed from its Snoozed mailbox was hidden
//! there and never came back. Now its wake (or unsnooze) drops the snooze and
//! queues an ordinary move back, which the account's replay carries out.
//!
//! Expected folder ids come from the fixture's own folder inserts; store
//! state is read back with SQL.

use mailcrane_store::*;

type R = Result<(), Box<dyn std::error::Error>>;

const WAKE: i64 = 1_795_600_000;
const HEADER: &str = "<lunch@example.org>";

fn new_account(name: &str) -> NewAccount {
    NewAccount {
        display_name: name.into(),
        email: format!("{name}@example.org"),
        imap_host: "imap.example.org".into(),
        imap_port: 993,
        imap_security: Security::Tls,
        smtp_host: "smtp.example.org".into(),
        smtp_port: 465,
        smtp_security: Security::Tls,
        username: name.into(),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Imap,
    Jmap,
    Local,
}

fn account(store: &Store, kind: Kind, name: &str) -> Result<AccountId, StoreError> {
    match kind {
        Kind::Imap => store.insert_account(&new_account(name)),
        Kind::Jmap => {
            store.insert_jmap_account(&new_account(name), "https://jmap.example.org/session")
        }
        Kind::Local => store.insert_local_account(&new_account(name)),
    }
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

fn row(store: &Store, folder: FolderId, uid: u32, seen: bool) -> Result<MessageId, StoreError> {
    store.upsert_message_header(&NewMessageHeader {
        folder_id: folder,
        uid,
        message_id_header: Some(HEADER.into()),
        in_reply_to: None,
        references_json: "[]".into(),
        thread_id: None,
        subject: "Lunch on Friday?".into(),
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

/// An account of `kind` with an Inbox (unless `inbox` is false), a Snoozed
/// folder and a "Work" folder, in a database file the test can read with SQL.
struct Fixture {
    _dir: tempfile::TempDir,
    path: std::path::PathBuf,
    store: Store,
    account: AccountId,
    inbox: Option<FolderId>,
    snoozed: FolderId,
    work: FolderId,
}

fn fixture(kind: Kind, inbox: bool) -> Result<Fixture, Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    let store = Store::open(&path)?;
    let account = account(&store, kind, "a")?;
    let inbox = if inbox {
        Some(folder(&store, account, "Inbox", Some(FolderRole::Inbox))?)
    } else {
        None
    };
    let snoozed = folder(&store, account, "Snoozed", None)?;
    let work = folder(&store, account, "Work", None)?;
    Ok(Fixture {
        _dir: dir,
        path,
        store,
        account,
        inbox,
        snoozed,
        work,
    })
}

/// Snoozes `HEADER`, already in Snoozed (row `in_snoozed`, nothing hidden),
/// until `WAKE`, coming back to `original`.
fn snooze_in_snoozed(
    f: &Fixture,
    in_snoozed: MessageId,
    original: Option<FolderId>,
) -> Result<SnoozeId, Box<dyn std::error::Error>> {
    Ok(f.store
        .snooze_message(&NewSnooze {
            account_id: f.account,
            message_id_header: HEADER.into(),
            original_folder_id: original,
            hide_message: None,
            snapshot_from: Some(in_snoozed),
            wake_at: WAKE,
        })?
        .ok_or("snooze refused")?)
}

fn sql(f: &Fixture) -> Result<rusqlite::Connection, rusqlite::Error> {
    rusqlite::Connection::open(&f.path)
}

fn snoozes(f: &Fixture) -> Result<i64, rusqlite::Error> {
    sql(f)?.query_row("SELECT count(*) FROM snoozes", [], |r| r.get(0))
}

fn notices(f: &Fixture) -> Result<i64, rusqlite::Error> {
    sql(f)?.query_row("SELECT count(*) FROM snooze_notices", [], |r| r.get(0))
}

fn hidden(f: &Fixture, m: MessageId) -> Result<bool, rusqlite::Error> {
    sql(f)?.query_row("SELECT hidden FROM messages WHERE id = ?1", [m.0], |r| {
        r.get(0)
    })
}

fn seen(f: &Fixture, m: MessageId) -> Result<bool, rusqlite::Error> {
    sql(f)?.query_row("SELECT seen FROM messages WHERE id = ?1", [m.0], |r| {
        r.get(0)
    })
}

/// The account's queued ops as (kind, folder, destination), in order.
fn ops(f: &Fixture) -> Result<Vec<(OpKind, FolderId, Option<FolderId>)>, StoreError> {
    Ok(f.store
        .pending_ops(f.account)?
        .into_iter()
        .map(|o| (o.kind, o.folder_id, o.dest_folder_id))
        .collect())
}

fn ids(list: &[MessageHeader]) -> Vec<MessageId> {
    list.iter().map(|m| m.id).collect()
}

/// #1918 criterion 1: a JMAP message snoozed from Snoozed wakes: no snooze
/// row is left, "mark unread" and a move Snoozed to the Inbox are queued, and
/// the account has server work. Meanwhile the Inbox lists it, unread (#1840).
#[test]
fn a_jmap_wake_queues_the_move_back_and_drops_the_snooze() -> R {
    let f = fixture(Kind::Jmap, true)?;
    let inbox = f.inbox.ok_or("inbox")?;
    let m = row(&f.store, f.snoozed, 7, true)?;
    snooze_in_snoozed(&f, m, None)?;
    assert!(f.store.take_due_snoozes(WAKE - 1)?.is_empty());

    let due = f.store.take_due_snoozes(WAKE)?;
    assert_eq!(due.len(), 1);
    assert_eq!(
        (due[0].hidden_in, due[0].shown_in, due[0].back_in),
        (Some(f.snoozed), None, Some(inbox))
    );
    assert_eq!(snoozes(&f)?, 0, "the snooze is finished");
    assert!(f.store.get_snooze(f.account, HEADER)?.is_none());
    assert_eq!(
        ops(&f)?,
        [
            (OpKind::MarkUnread, f.snoozed, None),
            (OpKind::Move, f.snoozed, Some(inbox)),
        ]
    );
    assert_eq!(f.store.accounts_with_server_work()?, [f.account]);
    assert_eq!(notices(&f)?, 1, "the notice is written as for any wake");
    assert_eq!(
        f.store.pending_snooze_notices(WAKE)?.len(),
        1,
        "and not held back"
    );

    let listed = f.store.list_messages(inbox, 10, 0)?;
    assert_eq!(ids(&listed), [m]);
    assert!(!listed[0].details.flags.seen);
    assert_eq!(f.store.count_unread(inbox)?, 1);
    assert_eq!(f.store.count_unified_unread()?, 1);
    assert!(f.store.list_messages(f.snoozed, 10, 0)?.is_empty());
    // Taken once.
    assert!(f.store.take_due_snoozes(WAKE + 60)?.is_empty());
    assert_eq!(f.store.pending_ops(f.account)?.len(), 2);
    // A second move or a delete of it from the Inbox would cross the queued
    // move back: refused, nothing queued.
    let message = [OpMessage {
        message_id: m,
        uid: 7,
    }];
    for (kind, dest) in [(OpKind::Move, Some(inbox)), (OpKind::Expunge, None)] {
        assert!(
            matches!(
                f.store
                    .queue_op(f.account, kind, f.snoozed, dest, &message, WAKE + 61),
                Err(StoreError::Waking)
            ),
            "{kind:?} is refused"
        );
    }
    assert_eq!(f.store.pending_ops(f.account)?.len(), 2);
    Ok(())
}

/// #1918: snoozed from Work, it goes back to Work; Work deleted since, to
/// the Inbox. A row that was unread gets no "mark unread".
#[test]
fn the_move_back_goes_to_the_original_folder_else_the_inbox() -> R {
    let f = fixture(Kind::Jmap, true)?;
    let m = row(&f.store, f.snoozed, 7, false)?;
    snooze_in_snoozed(&f, m, Some(f.work))?;
    f.store.take_due_snoozes(WAKE)?;
    assert_eq!(ops(&f)?, [(OpKind::Move, f.snoozed, Some(f.work))]);
    assert_eq!(ids(&f.store.list_messages(f.work, 10, 0)?), [m]);

    let g = fixture(Kind::Jmap, true)?;
    let inbox = g.inbox.ok_or("inbox")?;
    let m = row(&g.store, g.snoozed, 7, false)?;
    snooze_in_snoozed(&g, m, Some(g.work))?;
    g.store.delete_folder(g.work)?;
    g.store.take_due_snoozes(WAKE)?;
    assert_eq!(ops(&g)?, [(OpKind::Move, g.snoozed, Some(inbox))]);
    Ok(())
}

/// #1918 tricky input: no original folder and no Inbox: nothing to move to,
/// so the row shows in Snoozed again, never hidden, and the snooze goes.
#[test]
fn with_nowhere_to_go_the_row_stays_shown_in_snoozed() -> R {
    let f = fixture(Kind::Jmap, false)?;
    let m = row(&f.store, f.snoozed, 7, true)?;
    snooze_in_snoozed(&f, m, None)?;
    let due = f.store.take_due_snoozes(WAKE)?;
    assert_eq!((due[0].hidden_in, due[0].back_in), (None, None));
    assert_eq!(snoozes(&f)?, 0);
    assert!(ops(&f)?.is_empty());
    assert!(!hidden(&f, m)?);
    assert_eq!(ids(&f.store.list_messages(f.snoozed, 10, 0)?), [m]);
    Ok(())
}

/// #1918 tricky input: the Snoozed row is gone (a JMAP sync removed it,
/// moved on another device): no move, but the snooze is dropped and the
/// notice written.
#[test]
fn with_no_row_in_snoozed_the_snooze_still_ends_with_its_notice() -> R {
    let f = fixture(Kind::Jmap, true)?;
    assert!(f.store.learn_snooze(f.account, HEADER, WAKE, None)?);
    f.store.take_due_snoozes(WAKE)?;
    assert_eq!(snoozes(&f)?, 0);
    assert_eq!(notices(&f)?, 1);
    assert!(ops(&f)?.is_empty());
    Ok(())
}

/// #1918 tricky input: the user already queued a move of the Snoozed copy
/// during the snooze: no second move is queued, and the user's move is
/// neither listed in Work early nor locked. The snooze waits, `to_wake`
/// with no notice, until that move lands or is undone (#1840 review):
/// undone, the next wake moves it back to the Inbox.
#[test]
fn a_move_already_queued_on_the_snoozed_copy_is_not_doubled() -> R {
    let f = fixture(Kind::Jmap, true)?;
    let inbox = f.inbox.ok_or("inbox")?;
    let m = row(&f.store, f.snoozed, 7, true)?;
    snooze_in_snoozed(&f, m, None)?;
    let message = [OpMessage {
        message_id: m,
        uid: 7,
    }];
    f.store
        .queue_op(
            f.account,
            OpKind::Move,
            f.snoozed,
            Some(f.work),
            &message,
            WAKE - 60,
        )?
        .ok_or("queued")?;
    let due = f.store.take_due_snoozes(WAKE)?;
    assert_eq!(
        (due[0].hidden_in, due[0].shown_in, due[0].back_in),
        (None, None, None)
    );
    let s = f
        .store
        .get_snooze(f.account, HEADER)?
        .ok_or("snooze kept")?;
    assert_eq!((s.state, s.step), (SnoozeState::ToWake, 0));
    assert_eq!(notices(&f)?, 0, "the user's move replaced the wake");
    assert_eq!(ops(&f)?, [(OpKind::Move, f.snoozed, Some(f.work))]);
    assert!(f.store.list_messages(f.work, 10, 0)?.is_empty());
    assert!(f.store.list_messages(inbox, 10, 0)?.is_empty());
    // Not taken again, nor reported due, while the move is queued.
    assert!(f.store.take_due_snoozes(WAKE + 60)?.is_empty());
    assert_eq!(f.store.next_snooze_wake(WAKE + 60)?, None);

    assert_eq!(f.store.cancel_queued(m)?, Some(f.snoozed));
    assert_eq!(f.store.next_snooze_wake(WAKE + 120)?, Some(WAKE + 120));
    assert_eq!(f.store.take_due_snoozes(WAKE + 120)?.len(), 1);
    assert_eq!(snoozes(&f)?, 0);
    assert_eq!(
        ops(&f)?,
        [
            (OpKind::MarkUnread, f.snoozed, None),
            (OpKind::Move, f.snoozed, Some(inbox)),
        ]
    );
    Ok(())
}

/// #1840 review: a move queued out of Snoozed to Trash, with no snooze left
/// (a message a wake or unsnooze moved back already shows this way), is
/// listed by Trash until it lands, but its thread leaves it out, as it
/// leaves out every message in Trash.
#[test]
fn a_move_out_of_snoozed_to_trash_leaves_its_thread() -> R {
    let f = fixture(Kind::Jmap, true)?;
    let trash = folder(&f.store, f.account, "Trash", Some(FolderRole::Trash))?;
    let thread = f.store.create_thread(f.account, "Lunch", WAKE)?;
    let m = row(&f.store, f.snoozed, 7, true)?;
    sql(&f)?.execute("UPDATE messages SET thread_id = ?1", [thread.0])?;
    assert_eq!(
        ids(&f.store.thread_messages(thread, None, ThreadRead::ALL)?),
        [m]
    );
    let message = [OpMessage {
        message_id: m,
        uid: 7,
    }];
    f.store
        .queue_op(
            f.account,
            OpKind::Move,
            f.snoozed,
            Some(trash),
            &message,
            WAKE,
        )?
        .ok_or("queued")?;
    assert_eq!(ids(&f.store.list_messages(trash, 10, 0)?), [m]);
    assert!(f
        .store
        .thread_messages(thread, None, ThreadRead::ALL)?
        .is_empty());
    Ok(())
}

/// #1918 criterion 3: unsnoozing a JMAP `snoozed` row queues the move back
/// with no "mark unread", and deletes the row.
#[test]
fn a_jmap_unsnooze_queues_the_move_back_without_marking_unread() -> R {
    let f = fixture(Kind::Jmap, true)?;
    let inbox = f.inbox.ok_or("inbox")?;
    let m = row(&f.store, f.snoozed, 7, true)?;
    assert!(f.store.learn_snooze(f.account, HEADER, WAKE, Some(m))?);
    assert!(f.store.request_unsnooze(f.account, HEADER, WAKE - 3000)?);
    assert_eq!(snoozes(&f)?, 0);
    assert_eq!(ops(&f)?, [(OpKind::Move, f.snoozed, Some(inbox))]);
    assert!(hidden(&f, m)?, "the queued move hides it");
    let listed = f.store.list_messages(inbox, 10, 0)?;
    assert_eq!(ids(&listed), [m]);
    assert!(
        listed[0].details.flags.seen,
        "an unsnooze doesn't mark it unread"
    );
    Ok(())
}

/// #1918, same root cause: on JMAP a snooze made from Snoozed stays
/// `to_snooze` until its wake (no replay moves it). "Bring back now" queues
/// the move back the same way. One made from the Inbox (its row hidden
/// there) is just shown again, with nothing queued.
#[test]
fn a_jmap_unsnooze_before_the_wake_brings_it_back_from_snoozed() -> R {
    let f = fixture(Kind::Jmap, true)?;
    let inbox = f.inbox.ok_or("inbox")?;
    let m = row(&f.store, f.snoozed, 7, true)?;
    snooze_in_snoozed(&f, m, None)?;
    assert!(f.store.request_unsnooze(f.account, HEADER, WAKE - 3000)?);
    assert_eq!(snoozes(&f)?, 0);
    assert_eq!(ops(&f)?, [(OpKind::Move, f.snoozed, Some(inbox))]);
    assert_eq!(ids(&f.store.list_messages(inbox, 10, 0)?), [m]);

    let g = fixture(Kind::Jmap, true)?;
    let g_inbox = g.inbox.ok_or("inbox")?;
    let local = row(&g.store, g_inbox, 8, true)?;
    g.store
        .snooze_message(&NewSnooze {
            account_id: g.account,
            message_id_header: HEADER.into(),
            original_folder_id: Some(g_inbox),
            hide_message: Some(local),
            snapshot_from: Some(local),
            wake_at: WAKE,
        })?
        .ok_or("snooze refused")?;
    assert!(hidden(&g, local)?);
    assert!(g.store.request_unsnooze(g.account, HEADER, WAKE - 3000)?);
    assert_eq!(snoozes(&g)?, 0);
    assert!(ops(&g)?.is_empty());
    assert!(!hidden(&g, local)?);
    Ok(())
}

/// #1918 criterion 4: a `to_wake` row at step 0 an older version left on a
/// JMAP account (its Snoozed row hidden) is finished by the next call, even
/// before its wake time would matter, with no second notice.
#[test]
fn a_to_wake_row_left_by_an_older_version_is_finished() -> R {
    let f = fixture(Kind::Jmap, true)?;
    let inbox = f.inbox.ok_or("inbox")?;
    let m = row(&f.store, f.snoozed, 7, true)?;
    snooze_in_snoozed(&f, m, None)?;
    sql(&f)?.execute_batch(
        "UPDATE snoozes SET state = 'to_wake', step = 0, wake_at = 1795600000; \
         UPDATE messages SET hidden = 1;",
    )?;
    assert_eq!(
        f.store.next_snooze_wake(WAKE - 86_400)?,
        Some(WAKE - 86_400),
        "due at once, so the background wake takes it"
    );
    let due = f.store.take_due_snoozes(WAKE - 86_400)?;
    assert_eq!(due.len(), 1);
    assert_eq!(snoozes(&f)?, 0);
    assert_eq!(notices(&f)?, 0, "its notice came with its first wake");
    assert_eq!(
        ops(&f)?,
        [
            (OpKind::MarkUnread, f.snoozed, None),
            (OpKind::Move, f.snoozed, Some(inbox)),
        ]
    );
    assert_eq!(ids(&f.store.list_messages(inbox, 10, 0)?), [m]);
    Ok(())
}

/// #1918 criterion 6: a local-only account's wake queues the same move,
/// which `complete_local_move` (its replay) carries out on the device.
#[test]
fn a_local_only_wake_moves_the_row_back_on_the_device() -> R {
    let f = fixture(Kind::Local, true)?;
    let inbox = f.inbox.ok_or("inbox")?;
    let m = row(&f.store, f.snoozed, 7, false)?;
    snooze_in_snoozed(&f, m, None)?;
    f.store.take_due_snoozes(WAKE)?;
    assert_eq!(snoozes(&f)?, 0);
    let queued = f.store.pending_ops(f.account)?;
    assert_eq!(queued.len(), 1);
    assert!(f.store.complete_local_move(queued[0].id)?);
    assert!(f.store.pending_ops(f.account)?.is_empty());
    let listed = f.store.list_messages(inbox, 10, 0)?;
    assert_eq!(listed.len(), 1, "once, in the Inbox");
    assert_eq!(listed[0].details.folder_id, inbox);
    assert!(f.store.list_messages(f.snoozed, 10, 0)?.is_empty());
    Ok(())
}

/// #1918 criterion 7: a JMAP snooze from the Inbox (its row hidden there,
/// never in Snoozed) still comes back on the device as before (#1874 QA).
#[test]
fn a_jmap_snooze_from_the_inbox_wakes_as_before() -> R {
    let f = fixture(Kind::Jmap, true)?;
    let inbox = f.inbox.ok_or("inbox")?;
    let m = row(&f.store, inbox, 3, false)?;
    f.store
        .snooze_message(&NewSnooze {
            account_id: f.account,
            message_id_header: HEADER.into(),
            original_folder_id: Some(inbox),
            hide_message: Some(m),
            snapshot_from: Some(m),
            wake_at: WAKE,
        })?
        .ok_or("snooze refused")?;
    let due = f.store.take_due_snoozes(WAKE)?;
    assert_eq!((due[0].shown_in, due[0].back_in), (Some(inbox), None));
    assert_eq!(snoozes(&f)?, 0);
    assert!(ops(&f)?.is_empty());
    assert_eq!(ids(&f.store.list_messages(inbox, 10, 0)?), [m]);
    Ok(())
}

/// #1918 tricky input: due rows on an IMAP and a JMAP account in one call:
/// the IMAP one becomes `to_wake` for its sync, only the JMAP one is
/// finished here.
#[test]
fn only_the_account_without_replay_is_finished_here() -> R {
    let f = fixture(Kind::Jmap, true)?;
    let m = row(&f.store, f.snoozed, 7, true)?;
    snooze_in_snoozed(&f, m, None)?;
    let imap = account(&f.store, Kind::Imap, "b")?;
    folder(&f.store, imap, "INBOX", Some(FolderRole::Inbox))?;
    let imap_snoozed = folder(&f.store, imap, "Snoozed", None)?;
    let n = row(&f.store, imap_snoozed, 8, true)?;
    assert!(f.store.learn_snooze(imap, HEADER, WAKE, Some(n))?);
    assert!(f.store.has_snooze_replay(imap)?);
    assert!(!f.store.has_snooze_replay(f.account)?);

    assert_eq!(f.store.take_due_snoozes(WAKE)?.len(), 2);
    let left = f.store.list_snoozes(None)?;
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].account_id, imap);
    assert_eq!(left[0].state, SnoozeState::ToWake);
    assert!(
        f.store.pending_ops(imap)?.is_empty(),
        "IMAP's sync moves it"
    );
    assert_eq!(f.store.pending_ops(f.account)?.len(), 2);
    Ok(())
}

/// #1918 tricky inputs: snoozed again right after the wake, before the move
/// replayed, it is a fresh `to_snooze`; and the account deleted before the
/// replay takes its ops with it.
#[test]
fn snoozed_again_after_the_wake_and_the_account_deleted() -> R {
    let f = fixture(Kind::Jmap, true)?;
    let m = row(&f.store, f.snoozed, 7, true)?;
    snooze_in_snoozed(&f, m, None)?;
    f.store.take_due_snoozes(WAKE)?;
    let again = f.store.snooze_messages(&[NewSnooze {
        account_id: f.account,
        message_id_header: HEADER.into(),
        original_folder_id: f.inbox,
        hide_message: None,
        snapshot_from: Some(m),
        wake_at: WAKE + 86_400,
    }])?;
    assert!(matches!(again, Snoozing::Done(_)), "{again:?}");
    let s = f.store.get_snooze(f.account, HEADER)?.ok_or("snooze")?;
    assert_eq!(s.state, SnoozeState::ToSnooze);
    // Snoozed again from the Inbox listing: the move back is undone, with
    // its "mark unread", so it stays in Snoozed, shown and read as it was
    // (#1840 review, #1931 review).
    assert!(ops(&f)?.is_empty());
    assert!(!hidden(&f, m)?);
    assert!(seen(&f, m)?);
    assert!(f
        .store
        .list_messages(f.inbox.ok_or("inbox")?, 10, 0)?
        .is_empty());
    assert_eq!(ids(&f.store.list_messages(f.snoozed, 10, 0)?), [m]);

    assert!(f.store.delete_account(f.account)?);
    let left: i64 = sql(&f)?.query_row("SELECT count(*) FROM pending_ops", [], |r| r.get(0))?;
    assert_eq!(left, 0);
    assert!(f.store.take_due_snoozes(WAKE + 90_000)?.is_empty());
    Ok(())
}

/// #1931 review: the woken message is opened in the Inbox (a "mark read"
/// queued on its row in Snoozed, after the wake's move back), then snoozed
/// again. The wake's own move and "mark unread" are undone; the read stays.
#[test]
fn opened_after_the_wake_then_snoozed_again() -> R {
    let f = fixture(Kind::Jmap, true)?;
    let m = row(&f.store, f.snoozed, 7, true)?;
    snooze_in_snoozed(&f, m, None)?;
    f.store.take_due_snoozes(WAKE)?;
    let message = [OpMessage {
        message_id: m,
        uid: 7,
    }];
    f.store
        .queue_op(
            f.account,
            OpKind::MarkRead,
            f.snoozed,
            None,
            &message,
            WAKE + 30,
        )?
        .ok_or("queued")?;
    let again = f.store.snooze_messages(&[NewSnooze {
        account_id: f.account,
        message_id_header: HEADER.into(),
        original_folder_id: f.inbox,
        hide_message: None,
        snapshot_from: Some(m),
        wake_at: WAKE + 86_400,
    }])?;
    assert!(matches!(again, Snoozing::Done(_)), "{again:?}");
    let s = f.store.get_snooze(f.account, HEADER)?.ok_or("snooze")?;
    assert_eq!(s.state, SnoozeState::ToSnooze);
    assert_eq!(ops(&f)?, [(OpKind::MarkRead, f.snoozed, None)]);
    assert!(!hidden(&f, m)?);
    assert!(seen(&f, m)?);
    assert!(f
        .store
        .list_messages(f.inbox.ok_or("inbox")?, 10, 0)?
        .is_empty());
    assert_eq!(ids(&f.store.list_messages(f.snoozed, 10, 0)?), [m]);
    Ok(())
}

/// Queues `kind` (a flag action) on `m`, uid 7, in Snoozed at `at`.
fn queue_flag(f: &Fixture, m: MessageId, kind: OpKind, at: i64) -> R {
    let message = [OpMessage {
        message_id: m,
        uid: 7,
    }];
    f.store
        .queue_op(f.account, kind, f.snoozed, None, &message, at)?
        .ok_or("queued")?;
    Ok(())
}

/// Snoozes `m`, the woken row in Snoozed, again from its Inbox listing.
fn snooze_again(f: &Fixture, m: MessageId) -> Result<Snoozing, StoreError> {
    f.store.snooze_messages(&[NewSnooze {
        account_id: f.account,
        message_id_header: HEADER.into(),
        original_folder_id: f.inbox,
        hide_message: None,
        snapshot_from: Some(m),
        wake_at: WAKE + 86_400,
    }])
}

/// #1931 self-review: read, then unread again after the wake, then snoozed
/// again. Both of the user's actions stay queued and the row shows the
/// last one, unread, not the state from before the wake.
#[test]
fn read_and_unread_after_the_wake_survive_snoozing_again() -> R {
    let f = fixture(Kind::Jmap, true)?;
    let m = row(&f.store, f.snoozed, 7, true)?;
    snooze_in_snoozed(&f, m, None)?;
    f.store.take_due_snoozes(WAKE)?;
    queue_flag(&f, m, OpKind::MarkRead, WAKE + 30)?;
    queue_flag(&f, m, OpKind::MarkUnread, WAKE + 40)?;
    assert!(matches!(snooze_again(&f, m)?, Snoozing::Done(_)));
    assert_eq!(
        ops(&f)?,
        [
            (OpKind::MarkRead, f.snoozed, None),
            (OpKind::MarkUnread, f.snoozed, None)
        ]
    );
    assert!(!hidden(&f, m)?);
    assert!(!seen(&f, m)?);
    Ok(())
}

/// #1931 self-review: the user marked the snoozed message unread before the
/// wake, so the wake queued no "mark unread" of its own. Snoozing it again
/// undoes only the wake's move; the user's "mark unread" stays.
#[test]
fn a_users_mark_unread_from_before_the_wake_is_kept() -> R {
    let f = fixture(Kind::Jmap, true)?;
    let m = row(&f.store, f.snoozed, 7, true)?;
    snooze_in_snoozed(&f, m, None)?;
    queue_flag(&f, m, OpKind::MarkUnread, WAKE - 60)?;
    f.store.take_due_snoozes(WAKE)?;
    assert!(matches!(snooze_again(&f, m)?, Snoozing::Done(_)));
    assert_eq!(ops(&f)?, [(OpKind::MarkUnread, f.snoozed, None)]);
    assert!(!hidden(&f, m)?);
    assert!(!seen(&f, m)?);
    Ok(())
}

/// #1931 self-review: the replay has tried the wake's "mark unread" (it is
/// waiting to retry) but not its move: snoozing again is refused as
/// waking, nothing changed, as when the move itself was tried.
#[test]
fn snoozed_again_once_the_mark_unread_was_tried_is_refused() -> R {
    let f = fixture(Kind::Jmap, true)?;
    let m = row(&f.store, f.snoozed, 7, true)?;
    snooze_in_snoozed(&f, m, None)?;
    f.store.take_due_snoozes(WAKE)?;
    sql(&f)?.execute(
        "UPDATE pending_ops SET attempts = 1 WHERE kind = 'mark_unread'",
        [],
    )?;
    assert_eq!(snooze_again(&f, m)?, Snoozing::Waking);
    assert_eq!(snoozes(&f)?, 0);
    assert!(hidden(&f, m)?);
    assert_eq!(ops(&f)?.len(), 2);
    Ok(())
}

/// #1840 review: snoozed again from the Inbox listing after the replay has
/// tried the move back, which can't be undone any more: refused as waking,
/// nothing changed.
#[test]
fn snoozed_again_once_the_move_back_was_tried_is_refused() -> R {
    let f = fixture(Kind::Jmap, true)?;
    let m = row(&f.store, f.snoozed, 7, true)?;
    snooze_in_snoozed(&f, m, None)?;
    f.store.take_due_snoozes(WAKE)?;
    sql(&f)?.execute(
        "UPDATE pending_ops SET attempts = 1 WHERE kind = 'move'",
        [],
    )?;
    let again = f.store.snooze_messages(&[NewSnooze {
        account_id: f.account,
        message_id_header: HEADER.into(),
        original_folder_id: None,
        hide_message: None,
        snapshot_from: Some(m),
        wake_at: WAKE + 86_400,
    }])?;
    assert_eq!(again, Snoozing::Waking);
    assert_eq!(snoozes(&f)?, 0);
    assert!(hidden(&f, m)?);
    assert_eq!(ops(&f)?.len(), 2);
    Ok(())
}

/// #1840 review: a JMAP message snoozed from the Inbox (its copy there
/// hidden) that also has a copy in Snoozed comes back once: its Inbox copy
/// is shown and the Snoozed copy stays where it is, not moved in as well.
#[test]
fn a_shown_copy_is_not_doubled_by_a_move_back() -> R {
    let f = fixture(Kind::Jmap, true)?;
    let inbox = f.inbox.ok_or("inbox")?;
    let local = row(&f.store, inbox, 3, true)?;
    let in_snoozed = row(&f.store, f.snoozed, 7, true)?;
    f.store
        .snooze_message(&NewSnooze {
            account_id: f.account,
            message_id_header: HEADER.into(),
            original_folder_id: Some(inbox),
            hide_message: Some(local),
            snapshot_from: Some(local),
            wake_at: WAKE,
        })?
        .ok_or("snooze refused")?;
    let due = f.store.take_due_snoozes(WAKE)?;
    assert_eq!((due[0].shown_in, due[0].back_in), (Some(inbox), None));
    assert!(ops(&f)?.is_empty());
    assert_eq!(ids(&f.store.list_messages(inbox, 10, 0)?), [local]);
    assert_eq!(ids(&f.store.list_messages(f.snoozed, 10, 0)?), [in_snoozed]);
    assert_eq!(snoozes(&f)?, 0);
    Ok(())
}
