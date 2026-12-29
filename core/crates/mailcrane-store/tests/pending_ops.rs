//! The queue of message actions (M1-14).

use mailcrane_store::*;

type R = Result<(), Box<dyn std::error::Error>>;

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

fn folder(account_id: AccountId, name: &str) -> NewFolder {
    NewFolder {
        account_id,
        remote_name: name.into(),
        display_name: name.into(),
        delimiter: Some("/".into()),
        role: None,
        uidvalidity: Some(1),
        uidnext: Some(10),
        highestmodseq: None,
        is_subscribed: true,
        selectable: true,
        virtual_role: None,
    }
}

fn header(folder_id: FolderId, uid: u32) -> NewMessageHeader {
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
    archive: FolderId,
    messages: Vec<OpMessage>,
}

fn fixture(store: Store) -> Result<Fixture, StoreError> {
    let account = store.insert_account(&account())?;
    let inbox = store.upsert_folder(&folder(account, "INBOX"))?;
    let archive = store.upsert_folder(&folder(account, "Archive"))?;
    let mut messages = Vec::new();
    for uid in [1, 2, 3] {
        let message_id = store.upsert_message_header(&header(inbox, uid))?;
        messages.push(OpMessage { message_id, uid });
    }
    Ok(Fixture {
        store,
        account,
        inbox,
        archive,
        messages,
    })
}

/// A fixture on a file, so a test can reach the database underneath and make
/// SQLite reuse a deleted row's id as it did before migration 0027 (#631):
/// the guards #503 added still matter for ids reused before the upgrade.
fn reuse_fixture() -> Result<(tempfile::TempDir, Fixture), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let f = fixture(Store::open(dir.path().join("m.db"))?)?;
    Ok((dir, f))
}

/// Makes the next message row take the highest deleted id again, as a plain
/// INTEGER PRIMARY KEY did before migration 0027.
fn forget_deleted_ids(dir: &tempfile::TempDir) -> Result<(), Box<dyn std::error::Error>> {
    let conn = rusqlite::Connection::open(dir.path().join("m.db"))?;
    conn.execute(
        "UPDATE sqlite_sequence SET seq = (SELECT coalesce(max(id), 0) FROM messages)          WHERE name = 'messages'",
        [],
    )?;
    Ok(())
}

fn seen(store: &Store, m: OpMessage) -> Result<bool, StoreError> {
    Ok(store
        .get_message_header(m.message_id)?
        .map(|h| h.details.flags.seen)
        .unwrap_or(false))
}

#[test]
fn flag_action_applies_locally_and_queues() -> R {
    let f = fixture(Store::open_in_memory()?)?;
    let first = f.messages[0];
    let op = f
        .store
        .queue_op(f.account, OpKind::MarkRead, f.inbox, None, &[first], 100)?;
    assert!(op.is_some());
    assert!(seen(&f.store, first)?);
    assert_eq!(f.store.count_unread(f.inbox)?, 2);

    let ops = f.store.pending_ops(f.account)?;
    assert_eq!(ops.len(), 1);
    assert_eq!(ops[0].kind, OpKind::MarkRead);
    assert_eq!(ops[0].messages, vec![first]);
    assert_eq!(ops[0].next_attempt_at, 100);
    assert_eq!((ops[0].attempts, ops[0].step), (0, 0));
    Ok(())
}

/// #1112 (the lead's decision): an opposite action queued behind an untried one doesn't cancel
/// it; both are sent, in order, so the last one wins on the server too.
#[test]
fn opposite_actions_are_both_queued_and_the_last_wins() -> R {
    let f = fixture(Store::open_in_memory()?)?;
    let first = f.messages[0];
    f.store
        .queue_op(f.account, OpKind::MarkRead, f.inbox, None, &[first], 100)?;
    let again = f
        .store
        .queue_op(f.account, OpKind::MarkUnread, f.inbox, None, &[first], 101)?;
    assert!(again.is_some(), "queued, not cancelled");
    assert!(!seen(&f.store, first)?, "the last action shows");
    let kinds: Vec<OpKind> = f
        .store
        .pending_ops(f.account)?
        .into_iter()
        .map(|o| o.kind)
        .collect();
    assert_eq!(
        kinds,
        [OpKind::MarkRead, OpKind::MarkUnread],
        "sent in order"
    );
    Ok(())
}

#[test]
fn an_action_already_tried_is_not_cancelled() -> R {
    let f = fixture(Store::open_in_memory()?)?;
    let first = f.messages[0];
    let op = f
        .store
        .queue_op(f.account, OpKind::Flag, f.inbox, None, &[first], 100)?
        .ok_or("queued")?;
    // It may have reached the server before the connection dropped.
    f.store.defer_op(op, 1, 105, "network")?;
    f.store
        .queue_op(f.account, OpKind::Unflag, f.inbox, None, &[first], 101)?;
    let kinds: Vec<OpKind> = f
        .store
        .pending_ops(f.account)?
        .iter()
        .map(|o| o.kind)
        .collect();
    assert_eq!(kinds, [OpKind::Flag, OpKind::Unflag]);
    Ok(())
}

/// #1112: an opposite action on one message of a shared action is queued after it.
#[test]
fn an_opposite_action_on_one_message_of_a_shared_action_is_queued_after_it() -> R {
    let f = fixture(Store::open_in_memory()?)?;
    let (a, b) = (f.messages[0], f.messages[1]);
    f.store
        .queue_op(f.account, OpKind::MarkRead, f.inbox, None, &[a, b], 100)?;
    f.store
        .queue_op(f.account, OpKind::MarkUnread, f.inbox, None, &[a], 101)?;
    let ops = f.store.pending_ops(f.account)?;
    assert_eq!(ops.len(), 2);
    assert_eq!(ops[0].messages, vec![a, b]);
    assert_eq!(ops[1].messages, vec![a]);
    Ok(())
}

#[test]
fn move_hides_then_completes_or_fails() -> R {
    let f = fixture(Store::open_in_memory()?)?;
    let (a, b) = (f.messages[0], f.messages[1]);
    let moved = f
        .store
        .queue_op(f.account, OpKind::Move, f.inbox, Some(f.archive), &[a], 100)?
        .ok_or("queued")?;
    let kept = f
        .store
        .queue_op(f.account, OpKind::Move, f.inbox, Some(f.archive), &[b], 100)?
        .ok_or("queued")?;
    assert_eq!(f.store.list_messages(f.inbox, 10, 0)?.len(), 1);
    assert_eq!(f.store.count_unread(f.inbox)?, 1);
    // A sync still knows the hidden UIDs, so it won't fetch them again.
    assert_eq!(f.store.list_uids(f.inbox)?, [1, 2, 3]);

    f.store.complete_op(moved, true)?;
    assert!(f.store.get_message_header(a.message_id)?.is_none());

    let reverted = f.store.fail_op(kept)?;
    assert_eq!(reverted, [b.message_id]);
    assert_eq!(f.store.list_messages(f.inbox, 10, 0)?.len(), 2);
    assert!(f.store.pending_ops(f.account)?.is_empty());
    Ok(())
}

/// #2197: a move's destination floor is read back with the op, is kept
/// once per UIDVALIDITY (a later attempt never raises it past a copy an
/// earlier COPY may have made), and is replaced by a new UIDVALIDITY.
#[test]
fn a_moves_target_floor_is_kept_once_per_uidvalidity() -> R {
    let f = fixture(Store::open_in_memory()?)?;
    let a = f.messages[0];
    let op = f
        .store
        .queue_op(f.account, OpKind::Move, f.inbox, Some(f.archive), &[a], 100)?
        .ok_or("queued")?;
    let target = |f: &Fixture| -> Result<Option<OpTarget>, StoreError> {
        Ok(f.store
            .pending_ops(f.account)?
            .first()
            .and_then(|op| op.target))
    };
    assert_eq!(target(&f)?, None, "a new op has none");

    let first = OpTarget {
        uidvalidity: 7,
        uidnext: 40,
    };
    f.store.set_op_target(op, first)?;
    assert_eq!(target(&f)?, Some(first));
    f.store.set_op_target(
        op,
        OpTarget {
            uidvalidity: 7,
            uidnext: 45,
        },
    )?;
    assert_eq!(target(&f)?, Some(first), "not raised by a later attempt");
    let renumbered = OpTarget {
        uidvalidity: 8,
        uidnext: 3,
    };
    f.store.set_op_target(op, renumbered)?;
    assert_eq!(target(&f)?, Some(renumbered));

    // The Message-ID and size of each message, from its row while it is
    // still that message (#503).
    let other = OpMessage {
        message_id: a.message_id,
        uid: 99,
    };
    let ids = f.store.op_message_ids(op, f.inbox, &[a, other])?;
    let read: Vec<_> = ids
        .iter()
        .map(|m| (m.message_id_header.as_deref(), m.size.is_some()))
        .collect();
    assert_eq!(read, [(Some("<1@example.org>"), true), (None, false)]);
    Ok(())
}

#[test]
fn failed_flag_action_is_undone() -> R {
    let f = fixture(Store::open_in_memory()?)?;
    let first = f.messages[0];
    let op = f
        .store
        .queue_op(f.account, OpKind::MarkRead, f.inbox, None, &[first], 100)?
        .ok_or("queued")?;
    f.store.fail_op(op)?;
    assert!(!seen(&f.store, first)?);
    // Failing an action that is gone already does nothing.
    assert!(f.store.fail_op(op)?.is_empty());
    Ok(())
}

#[test]
fn deferring_and_steps_are_saved_and_survive_a_reopen() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("q.db");
    let f = fixture(Store::open(&path)?)?;
    let op = f
        .store
        .queue_op(
            f.account,
            OpKind::Move,
            f.inbox,
            Some(f.archive),
            &f.messages,
            100,
        )?
        .ok_or("queued")?;
    f.store.set_op_step(op, 1)?;
    f.store.defer_op(op, 3, 140, "timeout")?;
    let account = f.account;
    drop(f);

    let store = Store::open(&path)?;
    let ops = store.pending_ops(account)?;
    assert_eq!(ops.len(), 1);
    assert_eq!(
        (ops[0].step, ops[0].attempts, ops[0].next_attempt_at),
        (1, 3, 140)
    );
    assert_eq!(ops[0].messages.len(), 3);
    assert_eq!(store.count_pending_ops(account)?, 1);
    Ok(())
}

#[test]
fn a_sync_does_not_undo_a_queued_flag_change() -> R {
    let f = fixture(Store::open_in_memory()?)?;
    let (a, b) = (f.messages[0], f.messages[1]);
    f.store
        .queue_op(f.account, OpKind::MarkRead, f.inbox, None, &[a], 100)?;
    // The server still says both are unread; b changed elsewhere to read.
    let stale = |uid, seen| RemoteFlags {
        uid,
        flags: Flags {
            seen,
            ..Flags::default()
        },
        keywords_json: "[]".into(),
    };
    let applied =
        f.store
            .apply_remote_changes(f.inbox, &[], &[stale(a.uid, false), stale(b.uid, true)])?;
    assert!(seen(&f.store, a)?, "queued change kept");
    assert!(seen(&f.store, b)?, "other messages still update");
    // #632: the caller learns a's change was held back, so it keeps its
    // modseq and asks again; b's was applied.
    assert_eq!(applied.held_back, 1);
    assert_eq!(applied.changed, 1);
    // The server agreeing with the queued change is still held back: an Undo
    // would put the row back to unread, and only asking again brings the
    // server's read (#659 oracle).
    let agreed = f
        .store
        .apply_remote_changes(f.inbox, &[], &[stale(a.uid, true)])?;
    assert_eq!(agreed.held_back, 1);
    Ok(())
}

#[test]
fn queueing_for_an_unknown_account_changes_nothing() -> R {
    let f = fixture(Store::open_in_memory()?)?;
    let first = f.messages[0];
    let result = f.store.queue_op(
        AccountId(999),
        OpKind::MarkRead,
        f.inbox,
        None,
        &[first],
        100,
    );
    assert!(result.is_err());
    assert!(
        !seen(&f.store, first)?,
        "rolled back with the failed insert"
    );
    Ok(())
}

#[test]
fn an_untried_action_can_be_undone() -> R {
    let f = fixture(Store::open_in_memory()?)?;
    let (a, b) = (f.messages[0], f.messages[1]);
    f.store.queue_op(
        f.account,
        OpKind::Move,
        f.inbox,
        Some(f.archive),
        &[a, b],
        100,
    )?;
    assert_eq!(f.store.cancel_queued(a.message_id)?, Some(f.inbox));
    // a is back; b is still on its way.
    assert_eq!(f.store.list_messages(f.inbox, 10, 0)?.len(), 2);
    let ops = f.store.pending_ops(f.account)?;
    assert_eq!(ops[0].messages, vec![b]);
    assert_eq!(
        f.store.cancel_queued(a.message_id)?,
        None,
        "nothing left to undo"
    );

    // Once tried, it may have reached the server: too late to undo here.
    f.store.defer_op(ops[0].id, 1, 200, "network")?;
    assert_eq!(f.store.cancel_queued(b.message_id)?, None);
    Ok(())
}

#[test]
fn a_folder_reset_drops_only_that_folders_queued_actions() -> R {
    // #517: the reset folder's UIDs name other messages now; other folders'
    // actions, and actions moving mail into the reset folder, are kept.
    let f = fixture(Store::open_in_memory()?)?;
    let in_archive = f.store.upsert_message_header(&header(f.archive, 1))?;
    let flagged = f.messages[0];
    f.store
        .queue_op(f.account, OpKind::Flag, f.inbox, None, &[flagged], 100)?
        .ok_or("queued")?;
    let back = OpMessage {
        message_id: in_archive,
        uid: 1,
    };
    f.store
        .queue_op(
            f.account,
            OpKind::Move,
            f.archive,
            Some(f.inbox),
            &[back],
            100,
        )?
        .ok_or("queued")?;
    let dropped = f
        .store
        .reset_folder_reporting(f.inbox, 2, 1)?
        .ok_or("the folder exists")?;
    assert_eq!(dropped.len(), 1);
    assert_eq!(dropped[0].kind, OpKind::Flag);
    assert_eq!(dropped[0].message_ids, [flagged.message_id]);
    let left = f.store.pending_ops(f.account)?;
    assert_eq!(left.len(), 1, "the move from Archive into the inbox stays");
    assert_eq!(left[0].folder_id, f.archive);
    // An unknown folder: nothing changes.
    assert!(f
        .store
        .reset_folder_reporting(FolderId(999), 1, 1)?
        .is_none());
    Ok(())
}

#[test]
fn a_late_revert_or_undo_leaves_a_row_that_took_the_id_alone() -> R {
    // #503: row ids are reused (before migration 0027). A flag queued for
    // UID 3; the sync deletes it and stores UID 9, which gets the same row id
    // and is flagged.
    let (dir, f) = reuse_fixture()?;
    let third = f.messages[2];
    let op = f
        .store
        .queue_op(f.account, OpKind::Flag, f.inbox, None, &[third], 100)?
        .ok_or("queued")?;
    f.store.delete_message_row(third.message_id)?;
    forget_deleted_ids(&dir)?;
    let mut newer = header(f.inbox, 9);
    newer.flags.flagged = true;
    let reused = f.store.upsert_message_header(&newer)?;
    assert_eq!(reused, third.message_id, "the id was reused");
    let flagged = |store: &Store| -> Result<bool, StoreError> {
        Ok(store
            .get_message_header(reused)?
            .is_some_and(|h| h.details.flags.flagged))
    };

    // Undo finds no action for the message the row holds now.
    assert_eq!(f.store.cancel_queued(reused)?, None);
    assert!(flagged(&f.store)?);
    // Nor does the server refusing the flag unflag UID 9, or name it.
    assert!(f.store.fail_op(op)?.is_empty());
    assert!(flagged(&f.store)?);
    Ok(())
}

/// Queues `kind` for UID 3, then deletes its row as a sync does and stores
/// UID 9, which takes the same row id. Returns the action, UID 9's row and
/// UID 9 as the message to queue for (#503).
fn reused_after(
    dir: &tempfile::TempDir,
    f: &Fixture,
    kind: OpKind,
    flagged: bool,
) -> Result<(OpId, OpMessage), Box<dyn std::error::Error>> {
    let third = f.messages[2];
    let dest = (kind == OpKind::Move).then_some(f.archive);
    let op = f
        .store
        .queue_op(f.account, kind, f.inbox, dest, &[third], 100)?
        .ok_or("queued")?;
    f.store.delete_message_row(third.message_id)?;
    forget_deleted_ids(dir)?;
    let mut newer = header(f.inbox, 9);
    newer.flags.flagged = flagged;
    let reused = f.store.upsert_message_header(&newer)?;
    assert_eq!(reused, third.message_id, "the id was reused");
    Ok((
        op,
        OpMessage {
            message_id: reused,
            uid: 9,
        },
    ))
}

#[test]
fn an_opposite_action_on_a_reused_row_does_not_cancel_the_old_one() -> R {
    // #503 review: an Unflag for UID 9 isn't the opposite of the Flag
    // queued for UID 3, whatever row id they share.
    let (dir, f) = reuse_fixture()?;
    let (_, nine) = reused_after(&dir, &f, OpKind::Flag, true)?;
    let queued = f
        .store
        .queue_op(f.account, OpKind::Unflag, f.inbox, None, &[nine], 101)?;
    assert!(queued.is_some(), "the unflag is queued");
    let kinds: Vec<OpKind> = f
        .store
        .pending_ops(f.account)?
        .iter()
        .map(|o| o.kind)
        .collect();
    assert_eq!(kinds, [OpKind::Flag, OpKind::Unflag]);
    Ok(())
}

#[test]
fn a_completed_move_never_deletes_a_row_that_took_the_id() -> R {
    // #503 review: UID 9 took the row id and is hidden by its own pending
    // action; completing the move of UID 3 must leave it.
    let (dir, f) = reuse_fixture()?;
    let (op, nine) = reused_after(&dir, &f, OpKind::Move, false)?;
    f.store.set_message_hidden(nine.message_id, true)?;
    f.store.complete_op(op, true)?;
    assert!(f.store.get_message_header(nine.message_id)?.is_some());
    Ok(())
}

#[test]
fn a_partly_refused_action_leaves_a_row_that_took_the_id_alone() -> R {
    // #503 review: fail_op_messages reverts only the message it queued.
    let (dir, f) = reuse_fixture()?;
    let (op, nine) = reused_after(&dir, &f, OpKind::Flag, true)?;
    assert!(f.store.fail_op_messages(op, &[nine.message_id])?.is_empty());
    assert!(f
        .store
        .get_message_header(nine.message_id)?
        .is_some_and(|h| h.details.flags.flagged));
    Ok(())
}

#[test]
fn half_done_actions_are_listed_with_what_finds_them_again() -> R {
    // #541: a half-done move is found again by Message-ID and size after a
    // renumber, before the reset; the reset then reports its step.
    let f = fixture(Store::open_in_memory()?)?;
    let first = f.messages[0];
    let op = f
        .store
        .queue_op(
            f.account,
            OpKind::Move,
            f.inbox,
            Some(f.archive),
            &[first],
            100,
        )?
        .ok_or("queued")?;
    f.store.set_op_step(op, 1)?;
    let flagged = f.messages[1];
    f.store
        .queue_op(f.account, OpKind::Flag, f.inbox, None, &[flagged], 100)?
        .ok_or("queued")?;
    let half = f.store.half_done_ops(f.inbox)?;
    assert_eq!(half.len(), 1, "only the move: a flag is never half done");
    assert_eq!(
        (half[0].id, half[0].kind, half[0].step),
        (op, OpKind::Move, 1)
    );
    let m = &half[0].messages[0];
    assert_eq!(m.message_id, first.message_id);
    assert_eq!(
        m.message_id_header,
        Some(format!("<{}@example.org>", first.uid))
    );
    assert!(m.size.is_some());
    let dropped = f
        .store
        .reset_folder_reporting(f.inbox, 2, 1)?
        .ok_or("the folder exists")?;
    assert_eq!(dropped.len(), 2);
    let moved = &dropped[0];
    assert_eq!((moved.kind, moved.step), (OpKind::Move, 1));
    assert!(moved.half_done());
    assert_eq!(moved.message_ids, [first.message_id]);
    assert!(!dropped[1].half_done(), "a flag never is");
    Ok(())
}

#[test]
fn a_move_not_yet_copied_is_listed_only_with_its_destination_recorded() -> R {
    // #2204: a move at step 0 whose UID COPY may have run (its destination
    // recorded) is listed with what finds its copy; one that never got that
    // far isn't, and the reset still reports both as not started.
    let f = fixture(Store::open_in_memory()?)?;
    let (first, second) = (f.messages[0], f.messages[1]);
    let recorded = f
        .store
        .queue_op(
            f.account,
            OpKind::Move,
            f.inbox,
            Some(f.archive),
            &[first],
            100,
        )?
        .ok_or("queued")?;
    let target = mailcrane_store::OpTarget {
        uidvalidity: 7,
        uidnext: 42,
    };
    f.store.set_op_target(recorded, target)?;
    f.store.defer_op(recorded, 1, 0, "network")?;
    f.store
        .queue_op(
            f.account,
            OpKind::Move,
            f.inbox,
            Some(f.archive),
            &[second],
            100,
        )?
        .ok_or("queued")?;
    let half = f.store.half_done_ops(f.inbox)?;
    assert_eq!(half.len(), 1, "only the move with its destination recorded");
    let op = &half[0];
    assert_eq!((op.id, op.kind, op.step), (recorded, OpKind::Move, 0));
    assert_eq!(op.dest_folder_id, Some(f.archive));
    assert_eq!(op.target, Some(target));
    assert_eq!(op.attempts, 1);
    assert_eq!(op.messages[0].message_id, first.message_id);
    assert!(op.messages[0].size.is_some());
    let dropped = f
        .store
        .reset_folder_reporting(f.inbox, 2, 1)?
        .ok_or("the folder exists")?;
    assert_eq!(dropped.len(), 2);
    assert!(
        dropped.iter().all(|op| !op.half_done()),
        "step 0: not started"
    );
    assert!(
        f.store.half_done_ops(f.inbox)?.is_empty(),
        "gone with the reset"
    );
    Ok(())
}

#[test]
fn a_copy_found_for_a_message_is_kept_until_its_action_ends_or_the_folder_renumbers() -> R {
    // #2995: the destination UID found for a message is read back with the
    // half-done action, counts as taken for every move into that folder at
    // that UIDVALIDITY, follows a split, and goes with a new UIDVALIDITY;
    // since #3167 it outlives its action.
    let f = fixture(Store::open_in_memory()?)?;
    let (a, b, c) = (f.messages[0], f.messages[1], f.messages[2]);
    let target = mailcrane_store::OpTarget {
        uidvalidity: 7,
        uidnext: 40,
    };
    let queue = |m: OpMessage| -> Result<OpId, Box<dyn std::error::Error>> {
        let op = f
            .store
            .queue_op(f.account, OpKind::Move, f.inbox, Some(f.archive), &[m], 100)?
            .ok_or("queued")?;
        f.store.set_op_target(op, target)?;
        Ok(op)
    };
    let first = f
        .store
        .queue_op(
            f.account,
            OpKind::Move,
            f.inbox,
            Some(f.archive),
            &[a, b],
            100,
        )?
        .ok_or("queued")?;
    f.store.set_op_target(first, target)?;
    let second = queue(c)?;
    f.store.record_copied_uids(&[
        (first, a.message_id, Some(41)),
        (first, c.message_id, Some(9)),
        (second, c.message_id, Some(44)),
    ])?;
    let copied = |op: OpId| -> Result<Vec<Option<u32>>, Box<dyn std::error::Error>> {
        let half = f.store.half_done_ops(f.inbox)?;
        let op = half.iter().find(|h| h.id == op).ok_or("listed")?;
        Ok(op.messages.iter().map(|m| m.copied_uid).collect())
    };
    assert_eq!(copied(first)?, [Some(41), None], "c isn't in this action");
    let read = f.store.op_message_ids(first, f.inbox, &[a, b])?;
    assert_eq!(read[0].copied_uid, Some(41));
    assert_eq!(f.store.claimed_copies(f.archive, 7)?, [41, 44]);
    assert!(f.store.claimed_copies(f.archive, 8)?.is_empty());
    assert!(f.store.claimed_copies(f.inbox, 7)?.is_empty());

    // The same UIDVALIDITY again keeps it; a split takes it along.
    f.store.set_op_target(first, target)?;
    let split = f
        .store
        .split_op_messages(first, &[a.message_id], 1)?
        .ok_or("split")?;
    assert_eq!(copied(split)?, [Some(41)]);
    assert_eq!(copied(first)?, [None]);
    assert_eq!(f.store.claimed_copies(f.archive, 7)?, [41, 44]);

    // #3167: still claimed once its message is finished and taken out of
    // the action, and once the action itself is done, while a move into
    // the folder is queued.
    f.store.drop_op_messages(split, &[a.message_id])?;
    assert_eq!(f.store.claimed_copies(f.archive, 7)?, [41, 44]);
    f.store
        .record_copied_uids(&[(first, b.message_id, Some(42))])?;
    f.store.complete_op(first, false)?;
    assert_eq!(f.store.claimed_copies(f.archive, 7)?, [41, 42, 44]);

    // Cleared by a new UIDVALIDITY.
    f.store.set_op_target(
        second,
        mailcrane_store::OpTarget {
            uidvalidity: 8,
            uidnext: 3,
        },
    )?;
    assert!(f.store.claimed_copies(f.archive, 7)?.is_empty());
    assert!(f.store.claimed_copies(f.archive, 8)?.is_empty());
    assert_eq!(copied(second)?, [None]);
    Ok(())
}

#[test]
fn a_claimed_copy_outlives_its_move_until_renumbered_or_no_move_is_left() -> R {
    // #3167: a copy made (COPYUID) or found for a move stays claimed for
    // its destination after the move ends, done or refused, while a move
    // into that folder is queued; a new UIDVALIDITY and the last move into
    // the folder ending give the claims up.
    let f = fixture(Store::open_in_memory()?)?;
    let work = f.store.upsert_folder(&folder(f.account, "Work"))?;
    let (a, b, c) = (f.messages[0], f.messages[1], f.messages[2]);
    let target = mailcrane_store::OpTarget {
        uidvalidity: 7,
        uidnext: 40,
    };
    let queue = |m: OpMessage, dest: FolderId| -> Result<OpId, Box<dyn std::error::Error>> {
        let op = f
            .store
            .queue_op(f.account, OpKind::Move, f.inbox, Some(dest), &[m], 100)?
            .ok_or("queued")?;
        f.store.set_op_target(op, target)?;
        Ok(op)
    };
    let (first, second, third) = (queue(a, f.archive)?, queue(b, f.archive)?, queue(c, work)?);

    // A COPYUID under another numbering than the recorded one is not kept.
    f.store
        .record_copies_made(first, 8, &[(a.message_id, 40)])?;
    assert!(f.store.claimed_copies(f.archive, 7)?.is_empty());
    assert!(f.store.claimed_copies(f.archive, 8)?.is_empty());
    f.store
        .record_copies_made(first, 7, &[(a.message_id, 40)])?;
    f.store
        .record_copies_made(third, 7, &[(c.message_id, 40)])?;
    // Twins to two destinations don't share claims.
    assert_eq!(f.store.claimed_copies(f.archive, 7)?, [40]);
    assert_eq!(f.store.claimed_copies(work, 7)?, [40]);

    // Done: still claimed, as the second move into Archive is queued.
    f.store.complete_op(first, false)?;
    assert_eq!(f.store.claimed_copies(f.archive, 7)?, [40]);
    let read = f.store.op_message_ids(second, f.inbox, &[b])?;
    assert_eq!(read[0].copied_uid, None, "not the second's own copy");

    // A record cleared (its copy gone) gives its claim up.
    f.store
        .record_copied_uids(&[(second, b.message_id, Some(41))])?;
    assert_eq!(f.store.claimed_copies(f.archive, 7)?, [40, 41]);
    f.store
        .record_copied_uids(&[(second, b.message_id, None)])?;
    assert_eq!(f.store.claimed_copies(f.archive, 7)?, [40]);

    // Refused and reported: its copy is still in Archive, so it stays
    // claimed.
    f.store
        .record_copied_uids(&[(second, b.message_id, Some(41))])?;
    let d = OpMessage {
        message_id: f.store.upsert_message_header(&header(f.inbox, 4))?,
        uid: 4,
    };
    let fourth = queue(d, f.archive)?;
    f.store.fail_op(second)?;
    assert_eq!(f.store.claimed_copies(f.archive, 7)?, [40, 41]);

    // A new UIDVALIDITY of the destination releases the old numbering.
    f.store.set_op_target(
        fourth,
        mailcrane_store::OpTarget {
            uidvalidity: 9,
            uidnext: 1,
        },
    )?;
    assert!(f.store.claimed_copies(f.archive, 7)?.is_empty());
    assert_eq!(f.store.claimed_copies(work, 7)?, [40], "another folder's");

    // The last move into a folder ending releases the rest.
    f.store.complete_op(third, false)?;
    assert!(f.store.claimed_copies(work, 7)?.is_empty());
    Ok(())
}

#[test]
fn a_folder_reset_leaves_no_claim_once_no_move_into_the_folder_is_left() -> R {
    // #3167: moves dropped and reported with a reset of their folder keep
    // their claims, as their copies stay in the destination, while a move
    // into that folder is queued; after many moves, the reset and the last
    // move none is left (bounded).
    let f = fixture(Store::open_in_memory()?)?;
    let work = f.store.upsert_folder(&folder(f.account, "Work"))?;
    let target = mailcrane_store::OpTarget {
        uidvalidity: 7,
        uidnext: 40,
    };
    let queue = |m: OpMessage, from: FolderId| -> Result<OpId, Box<dyn std::error::Error>> {
        let op = f
            .store
            .queue_op(f.account, OpKind::Move, from, Some(f.archive), &[m], 100)?
            .ok_or("queued")?;
        f.store.set_op_target(op, target)?;
        Ok(op)
    };
    let mut ops = Vec::new();
    for (m, uid) in f.messages.iter().zip(40..) {
        let op = queue(*m, f.inbox)?;
        f.store.record_copies_made(op, 7, &[(m.message_id, uid)])?;
        ops.push(op);
    }
    let elsewhere = OpMessage {
        message_id: f.store.upsert_message_header(&header(work, 1))?,
        uid: 1,
    };
    let from_work = queue(elsewhere, work)?;
    f.store.complete_op(ops[0], false)?;
    assert_eq!(f.store.claimed_copies(f.archive, 7)?, [40, 41, 42]);

    let dropped = f
        .store
        .reset_folder_reporting(f.inbox, 2, 10)?
        .ok_or("reset")?;
    assert_eq!(dropped.len(), 2);
    assert_eq!(f.store.claimed_copies(f.archive, 7)?, [40, 41, 42]);
    f.store.complete_op(from_work, false)?;
    assert!(f.store.claimed_copies(f.archive, 7)?.is_empty());
    assert_eq!(f.store.count_pending_ops(f.account)?, 0);
    Ok(())
}

#[test]
fn dropping_messages_from_an_action_leaves_their_rows_alone() -> R {
    // #541: the finished messages of a half-done action come out of it
    // before the rest is dropped; their rows are left alone.
    let (dir, f) = reuse_fixture()?;
    let (op, reused) = reused_after(&dir, &f, OpKind::Expunge, false)?;
    let other = f.messages[0];
    assert_eq!(
        f.store
            .drop_op_messages(op, &[reused.message_id, other.message_id])?,
        [reused.message_id],
        "only the action's own message"
    );
    f.store.complete_op(op, true)?;
    assert!(f.store.get_message_header(reused.message_id)?.is_some());
    assert_eq!(f.store.count_pending_ops(f.account)?, 0);
    Ok(())
}

/// A wake past step 0 for the message with this header, from `inbox`.
fn waking(f: &Fixture, header: &str) -> Result<SnoozeId, Box<dyn std::error::Error>> {
    let id = f
        .store
        .snooze_message(&NewSnooze {
            account_id: f.account,
            message_id_header: header.into(),
            original_folder_id: Some(f.inbox),
            hide_message: None,
            snapshot_from: None,
            wake_at: 1_795_600_000,
        })?
        .ok_or("waking")?;
    f.store.finish_snooze(id, true)?;
    assert_eq!(f.store.take_due_snoozes(1_796_000_000)?.len(), 1);
    f.store.set_snooze_step(id, 1, Some(42))?;
    Ok(id)
}

fn archive_all(f: &Fixture) -> NewOp {
    NewOp {
        account: f.account,
        kind: OpKind::Move,
        folder: f.inbox,
        dest: Some(f.archive),
        messages: f.messages.clone(),
    }
}

/// #544: one message a wake is moving no longer refuses a bulk archive.
/// The others are archived and queued, the waking one is left as it is
/// and reported.
#[test]
fn a_bulk_move_skips_a_waking_message_and_reports_it() -> R {
    let f = fixture(Store::open_in_memory()?)?;
    waking(&f, "<2@example.org>")?;
    let queued = f.store.queue_ops(&[archive_all(&f)], 1_800_000_000)?;
    assert_eq!(queued.skipped_waking, [f.messages[1].message_id]);
    let id = queued.ids[0].ok_or("queued")?;
    let ops = f.store.pending_ops(f.account)?;
    assert_eq!(ops.len(), 1);
    assert_eq!(ops[0].id, id);
    let mut queued_ids: Vec<MessageId> = ops[0].messages.iter().map(|m| m.message_id).collect();
    queued_ids.sort();
    assert_eq!(
        queued_ids,
        [f.messages[0].message_id, f.messages[2].message_id]
    );
    let shown: Vec<MessageId> = f
        .store
        .list_messages(f.inbox, 10, 0)?
        .into_iter()
        .map(|m| m.id)
        .collect();
    assert_eq!(
        shown,
        [f.messages[1].message_id],
        "only the waking one stays"
    );
    Ok(())
}

/// #544: when every selected message is waking, the action is refused and
/// nothing changes.
#[test]
fn a_bulk_move_of_only_waking_messages_is_refused() -> R {
    let f = fixture(Store::open_in_memory()?)?;
    for uid in [1, 2, 3] {
        waking(&f, &format!("<{uid}@example.org>"))?;
    }
    assert!(matches!(
        f.store.queue_ops(&[archive_all(&f)], 1_800_000_000),
        Err(StoreError::Waking)
    ));
    assert_eq!(f.store.count_pending_ops(f.account)?, 0);
    assert_eq!(
        f.store.list_messages(f.inbox, 10, 0)?.len(),
        3,
        "nothing hidden"
    );
    Ok(())
}

/// #544: a flag change isn't a move, so a waking message takes it like any
/// other and nothing is skipped.
#[test]
fn a_bulk_flag_includes_waking_messages() -> R {
    let f = fixture(Store::open_in_memory()?)?;
    waking(&f, "<2@example.org>")?;
    let op = NewOp {
        kind: OpKind::MarkRead,
        dest: None,
        ..archive_all(&f)
    };
    let queued = f.store.queue_ops(&[op], 1_800_000_000)?;
    assert!(queued.skipped_waking.is_empty());
    assert!(queued.ids[0].is_some());
    Ok(())
}

/// #655: replay claims an action before sending it. One undone after
/// `pending_ops` read it is gone (nothing to send); one partly undone is sent
/// for what is left; and once claimed, Undo and an opposite action leave it
/// alone, while a failure is deferred with the same attempt count.
#[test]
fn a_claimed_action_is_too_late_to_undo_and_one_undone_first_is_not_sent() -> R {
    let f = fixture(Store::open_in_memory()?)?;
    let (a, b) = (f.messages[0], f.messages[1]);
    let op = f
        .store
        .queue_op(
            f.account,
            OpKind::Move,
            f.inbox,
            Some(f.archive),
            &[a, b],
            100,
        )?
        .ok_or("queued")?;
    let read = f.store.pending_ops(f.account)?;
    // Undo of `a` after replay read the queue, before it claimed the action.
    assert_eq!(f.store.cancel_queued(a.message_id)?, Some(f.inbox));
    assert_eq!(f.store.claim_op(op, 0)?, Some(vec![b]), "only b is sent");
    // A second replay that read the same queue can't claim it too (#875 review).
    assert_eq!(f.store.claim_op(op, 0)?, None, "claimed once");
    // Still queued, so that replay stops there (#2204 self-review).
    assert!(f.store.op_queued(op)?);
    assert_eq!(
        f.store.cancel_queued(b.message_id)?,
        None,
        "claimed: too late"
    );
    // A failure after the claim counts the attempt once.
    f.store
        .defer_op(op, read[0].attempts.saturating_add(1), 105, "network")?;
    assert_eq!(f.store.pending_ops(f.account)?[0].attempts, 1);

    // Wholly undone before the claim: nothing to send.
    let c = f.messages[2];
    let flag = f
        .store
        .queue_op(f.account, OpKind::Flag, f.inbox, None, &[c], 110)?
        .ok_or("queued")?;
    assert_eq!(f.store.cancel_queued(c.message_id)?, Some(f.inbox));
    assert_eq!(f.store.claim_op(flag, 0)?, None);
    assert!(
        !f.store.op_queued(flag)?,
        "undone: gone, the replay goes on"
    );

    // An opposite action queued after the claim is a new action, not a cancel.
    let flag = f
        .store
        .queue_op(f.account, OpKind::Flag, f.inbox, None, &[c], 120)?
        .ok_or("queued")?;
    assert!(f.store.claim_op(flag, 0)?.is_some());
    f.store
        .queue_op(f.account, OpKind::Unflag, f.inbox, None, &[c], 121)?;
    let kinds: Vec<OpKind> = f
        .store
        .pending_ops(f.account)?
        .iter()
        .map(|o| o.kind)
        .collect();
    assert_eq!(kinds, [OpKind::Move, OpKind::Flag, OpKind::Unflag]);
    Ok(())
}

/// A wake past step 0 for the message with this header, back to `original`
/// (`None`: its folder is gone).
fn waking_to(
    f: &Fixture,
    header: &str,
    original: Option<FolderId>,
) -> Result<SnoozeId, Box<dyn std::error::Error>> {
    let id = f
        .store
        .snooze_message(&NewSnooze {
            account_id: f.account,
            message_id_header: header.into(),
            original_folder_id: original,
            hide_message: None,
            snapshot_from: None,
            wake_at: 1_795_600_000,
        })?
        .ok_or("waking")?;
    f.store.finish_snooze(id, true)?;
    assert_eq!(f.store.take_due_snoozes(1_796_000_000)?.len(), 1);
    f.store.set_snooze_step(id, 1, Some(42))?;
    Ok(id)
}

/// #610: a wake going back to Archive locks the Archive copy, not a copy of
/// the same message in the Inbox (which had its role): that one a bulk archive
/// of the Inbox may move.
#[test]
fn a_wake_to_another_folder_leaves_the_inbox_copy_alone() -> R {
    let f = fixture(Store::open_in_memory()?)?;
    let mut inbox = folder(f.account, "INBOX");
    inbox.role = Some(mailcrane_store::FolderRole::Inbox);
    f.store.upsert_folder(&inbox)?;
    let in_archive = f.store.upsert_message_header(&header(f.archive, 2))?;
    waking_to(&f, "<2@example.org>", Some(f.archive))?;
    assert!(
        f.store.is_waking_copy(in_archive, f.account)?,
        "the wake's destination"
    );
    assert!(
        !f.store
            .is_waking_copy(f.messages[1].message_id, f.account)?,
        "the Inbox copy isn't the wake's"
    );
    let queued = f.store.queue_ops(&[archive_all(&f)], 1_800_000_000)?;
    assert!(
        queued.skipped_waking.is_empty(),
        "nothing in the Inbox is skipped"
    );
    Ok(())
}

/// #610: with its original folder gone and an INBOX without a role, the wake
/// goes to INBOX by name, so the copy there is the locked one.
#[test]
fn a_wake_whose_folder_is_gone_locks_the_inbox_found_by_name() -> R {
    let f = fixture(Store::open_in_memory()?)?;
    waking_to(&f, "<2@example.org>", None)?;
    assert!(f
        .store
        .is_waking_copy(f.messages[1].message_id, f.account)?);
    let queued = f.store.queue_ops(&[archive_all(&f)], 1_800_000_000)?;
    assert_eq!(queued.skipped_waking, [f.messages[1].message_id]);
    Ok(())
}

/// #944 review: undoing a colour that was set leaves a copy kept on the
/// phone from before; only a real removal clears it.
#[test]
fn undoing_a_colour_keeps_the_copy_kept_on_this_phone() -> R {
    use mailcrane_store::ColourLabel;
    let f = fixture(Store::open_in_memory()?)?;
    let m = f.messages[0];
    let local = |store: &Store| -> Result<String, StoreError> {
        Ok(store
            .get_message_header(m.message_id)?
            .ok_or("exists")
            .map_err(|_| StoreError::Corrupt { column: "test" })?
            .local_keywords_json)
    };
    f.store
        .set_local_colour(f.inbox, &[m], ColourLabel::Later, true)?;
    assert!(local(&f.store)?.contains("$label5"));
    f.store.queue_op(
        f.account,
        OpKind::AddKeyword(ColourLabel::Later),
        f.inbox,
        None,
        &[m],
        100,
    )?;
    assert!(f.store.cancel_queued(m.message_id)?.is_some(), "undone");
    assert!(local(&f.store)?.contains("$label5"), "the kept copy stays");
    Ok(())
}

/// #944 review: undoing the clearing of a colour kept on this phone puts the
/// kept copy back, or the next flag sync would lose it.
#[test]
fn undoing_a_clear_puts_back_the_copy_kept_on_this_phone() -> R {
    use mailcrane_store::ColourLabel;
    let f = fixture(Store::open_in_memory()?)?;
    let m = f.messages[0];
    let local = |store: &Store| -> Result<String, StoreError> {
        Ok(store
            .get_message_header(m.message_id)?
            .ok_or("exists")
            .map_err(|_| StoreError::Corrupt { column: "test" })?
            .local_keywords_json)
    };
    f.store
        .set_local_colour(f.inbox, &[m], ColourLabel::Later, true)?;
    f.store.note_local_colour(f.account)?;
    f.store.queue_op(
        f.account,
        OpKind::RemoveKeyword(ColourLabel::Later),
        f.inbox,
        None,
        &[m],
        100,
    )?;
    assert!(!local(&f.store)?.contains("$label5"), "cleared at once");
    assert!(f.store.cancel_queued(m.message_id)?.is_some(), "undone");
    assert!(
        local(&f.store)?.contains("$label5"),
        "the kept copy is back"
    );
    Ok(())
}
/// The copy kept on this device for `message`, as the list reads it.
fn kept(store: &Store, message: MessageId) -> Result<String, Box<dyn std::error::Error>> {
    Ok(store
        .get_message_header(message)?
        .ok_or("exists")?
        .local_keywords_json)
}

/// #999, #1112: a colour kept on this phone, cleared and then set again before replay, shows
/// again at once (both ops are queued and sent in order); Undo of the set hides it again, Undo of
/// the clear brings the kept copy back, and a refused clear does too. One never kept here doesn't
/// become kept.
#[test]
fn a_kept_colour_cleared_and_set_again_before_replay_shows_again() -> R {
    use mailcrane_store::ColourLabel::{Later, Work};
    let f = fixture(Store::open_in_memory()?)?;
    let m = f.messages[0];
    let op = |kind, at| f.store.queue_op(f.account, kind, f.inbox, None, &[m], at);
    f.store.set_local_colour(f.inbox, &[m], Work, true)?;

    assert!(op(OpKind::RemoveKeyword(Work), 100)?.is_some());
    assert!(!shows(&f.store, m.message_id, Work)?, "hidden at once");
    assert!(
        op(OpKind::AddKeyword(Work), 101)?.is_some(),
        "queued after the clear"
    );
    assert!(shows(&f.store, m.message_id, Work)?, "set again");
    assert!(
        f.store.cancel_queued(m.message_id)?.is_some(),
        "Undo of the set"
    );
    assert!(!shows(&f.store, m.message_id, Work)?, "back to cleared");
    assert!(
        f.store.cancel_queued(m.message_id)?.is_some(),
        "Undo of the clear"
    );
    assert!(
        kept(&f.store, m.message_id)?.contains("$label2"),
        "the kept copy is back"
    );

    let refused = op(OpKind::RemoveKeyword(Work), 103)?.ok_or("queued")?;
    f.store.fail_op(refused)?;
    assert!(
        kept(&f.store, m.message_id)?.contains("$label2"),
        "after a refusal"
    );

    for (kind, at) in [
        (OpKind::AddKeyword(Later), 104),
        (OpKind::RemoveKeyword(Later), 105),
        (OpKind::AddKeyword(Later), 106),
    ] {
        op(kind, at)?;
    }
    assert!(
        !kept(&f.store, m.message_id)?.contains("$label5"),
        "never kept here"
    );
    assert!(
        shows(&f.store, m.message_id, Later)?,
        "the last action, set, shows"
    );
    Ok(())
}

/// #999: the same for a message without a Message-ID, whose colour is kept
/// on its row only.
#[test]
fn a_kept_colour_without_a_message_id_survives_a_clear_and_a_set() -> R {
    use mailcrane_store::ColourLabel::Work;
    let f = fixture(Store::open_in_memory()?)?;
    let mut no_id = header(f.inbox, 9);
    no_id.message_id_header = None;
    let m = OpMessage {
        message_id: f.store.upsert_message_header(&no_id)?,
        uid: 9,
    };
    f.store.set_local_colour(f.inbox, &[m], Work, true)?;
    f.store.queue_op(
        f.account,
        OpKind::RemoveKeyword(Work),
        f.inbox,
        None,
        &[m],
        100,
    )?;
    assert!(!shows(&f.store, m.message_id, Work)?);
    f.store.queue_op(
        f.account,
        OpKind::AddKeyword(Work),
        f.inbox,
        None,
        &[m],
        101,
    )?;
    // #1112: queued after the clear, and shown at once.
    assert!(shows(&f.store, m.message_id, Work)?);
    Ok(())
}

/// #999 self-review: two clears queued, the first refused: the copy the
/// first one dropped comes back from its own record, not the second's.
#[test]
fn a_refused_clear_restores_from_its_own_record() -> R {
    use mailcrane_store::ColourLabel::Work;
    let f = fixture(Store::open_in_memory()?)?;
    let m = f.messages[0];
    let op = |at| {
        f.store.queue_op(
            f.account,
            OpKind::RemoveKeyword(Work),
            f.inbox,
            None,
            &[m],
            at,
        )
    };
    f.store.set_local_colour(f.inbox, &[m], Work, true)?;
    let first = op(100)?.ok_or("queued")?;
    op(101)?.ok_or("queued too")?;
    f.store.fail_op(first)?;
    assert!(kept(&f.store, m.message_id)?.contains("$label2"));
    Ok(())
}

/// #1027 review: two copies of one message (Inbox and Archive) share the
/// kept copy. Both cleared, then the second set again: the colour is kept,
/// and the first copy's queued clear goes too, so it can't drop it later.
/// #1156: kept for both, as each copy shows what the user chose for it.
#[test]
fn copies_of_a_message_share_the_kept_colour_through_a_clear_and_a_set() -> R {
    use mailcrane_store::ColourLabel::Work;
    let f = fixture(Store::open_in_memory()?)?;
    let inbox_copy = f.messages[0];
    let archive_copy = OpMessage {
        message_id: f.store.upsert_message_header(&header(f.archive, 1))?,
        uid: 1,
    };
    f.store
        .set_local_colour(f.inbox, &[inbox_copy], Work, true)?;
    f.store
        .set_local_colour(f.archive, &[archive_copy], Work, true)?;
    assert!(
        kept(&f.store, archive_copy.message_id)?.contains("$label2"),
        "shared"
    );
    f.store.queue_op(
        f.account,
        OpKind::RemoveKeyword(Work),
        f.inbox,
        None,
        &[inbox_copy],
        100,
    )?;
    f.store.queue_op(
        f.account,
        OpKind::RemoveKeyword(Work),
        f.archive,
        None,
        &[archive_copy],
        101,
    )?;
    assert!(
        !kept(&f.store, archive_copy.message_id)?.contains("$label2"),
        "hidden"
    );
    f.store.queue_op(
        f.account,
        OpKind::AddKeyword(Work),
        f.archive,
        None,
        &[archive_copy],
        102,
    )?;
    // #1112: the set is queued after both clears and shows on the copy it was set on; the kept
    // copy comes back for both when replay keeps it again.
    assert!(shows(&f.store, archive_copy.message_id, Work)?, "set again");
    assert_eq!(
        f.store.pending_ops(f.account)?.len(),
        3,
        "both clears and the set are sent"
    );
    Ok(())
}

/// #1027 review: a refused clear puts the kept colour back even when its
/// own row is gone, and the other copy, which kept showing it, still does
/// (#1156: the clear hid it on the Inbox copy only).
#[test]
fn a_refused_clear_restores_the_other_copies_when_its_row_is_gone() -> R {
    use mailcrane_store::ColourLabel::Work;
    let f = fixture(Store::open_in_memory()?)?;
    let inbox_copy = f.messages[0];
    let archive_copy = OpMessage {
        message_id: f.store.upsert_message_header(&header(f.archive, 1))?,
        uid: 1,
    };
    f.store
        .set_local_colour(f.inbox, &[inbox_copy], Work, true)?;
    f.store
        .set_local_colour(f.archive, &[archive_copy], Work, true)?;
    let clear = f
        .store
        .queue_op(
            f.account,
            OpKind::RemoveKeyword(Work),
            f.inbox,
            None,
            &[inbox_copy],
            100,
        )?
        .ok_or("queued")?;
    f.store.delete_message_row(inbox_copy.message_id)?;
    f.store.fail_op(clear)?;
    assert!(kept(&f.store, archive_copy.message_id)?.contains("$label2"));
    Ok(())
}

/// The server mirror (`keywords_json`) of `message`.
fn mirror(store: &Store, message: MessageId) -> Result<String, Box<dyn std::error::Error>> {
    Ok(store
        .get_message_header(message)?
        .ok_or("exists")?
        .details
        .keywords_json)
}

/// #1053: undoing, refusing or cancelling a colour clear restores exactly where the keyword was:
/// the copy kept on this device, the server mirror, or both. A colour that lived only on this
/// device never appears in the mirror.
#[test]
fn undoing_a_clear_restores_only_where_the_colour_was() -> R {
    use mailcrane_store::ColourLabel::Work;
    let f = fixture(Store::open_in_memory()?)?;
    let [device, server, both] = [f.messages[0], f.messages[1], f.messages[2]];
    let on_server = |uid: u32| -> Result<(), StoreError> {
        let mut h = header(f.inbox, uid);
        h.keywords_json = r#"["$label2"]"#.into();
        f.store.upsert_message_header(&h)?;
        Ok(())
    };
    on_server(server.uid)?;
    on_server(both.uid)?;
    f.store
        .set_local_colour(f.inbox, &[device, both], Work, true)?;
    let clear = |m: OpMessage, at| {
        f.store.queue_op(
            f.account,
            OpKind::RemoveKeyword(Work),
            f.inbox,
            None,
            &[m],
            at,
        )
    };
    let check = |m: OpMessage, server: bool, here: bool, when: &str| -> R {
        assert_eq!(
            mirror(&f.store, m.message_id)?.contains("$label2"),
            server,
            "mirror, {when}"
        );
        assert_eq!(
            kept(&f.store, m.message_id)?.contains("$label2"),
            here,
            "kept here, {when}"
        );
        Ok(())
    };

    // Undo.
    for (i, m) in [device, server, both].into_iter().enumerate() {
        clear(m, 100 + i as i64)?;
        check(m, false, false, "cleared")?;
        assert!(f.store.cancel_queued(m.message_id)?.is_some(), "undone");
    }
    check(device, false, true, "a device-only colour, after Undo")?;
    check(server, true, false, "a server colour, after Undo")?;
    check(both, true, true, "both, after Undo")?;

    // The server refusing the clear.
    for (i, m) in [device, server, both].into_iter().enumerate() {
        let op = clear(m, 200 + i as i64)?.ok_or("queued")?;
        f.store.fail_op(op)?;
    }
    check(device, false, true, "a device-only colour, after a refusal")?;
    check(server, true, false, "a server colour, after a refusal")?;
    check(both, true, true, "both, after a refusal")?;

    // A set after the clear (#1112): queued, not a cancel, and shown at once.
    clear(device, 300)?;
    assert!(f
        .store
        .queue_op(
            f.account,
            OpKind::AddKeyword(Work),
            f.inbox,
            None,
            &[device],
            301
        )?
        .is_some());
    assert!(
        shows(&f.store, device.message_id, Work)?,
        "a device-only colour, cleared and set again"
    );
    Ok(())
}

/// #1053: the origin is stored with the queued clear, so an Undo after a restart restores the same.
#[test]
fn a_clears_origin_survives_a_restart() -> R {
    use mailcrane_store::ColourLabel::Work;
    let (dir, f) = reuse_fixture()?;
    let m = f.messages[0];
    f.store.set_local_colour(f.inbox, &[m], Work, true)?;
    f.store.queue_op(
        f.account,
        OpKind::RemoveKeyword(Work),
        f.inbox,
        None,
        &[m],
        100,
    )?;
    drop(f);
    let store = Store::open(dir.path().join("m.db"))?;
    assert!(
        store.cancel_queued(m.message_id)?.is_some(),
        "undone after the restart"
    );
    assert!(
        !mirror(&store, m.message_id)?.contains("$label2"),
        "not in the mirror"
    );
    assert!(
        kept(&store, m.message_id)?.contains("$label2"),
        "kept here again"
    );
    Ok(())
}

/// #1112 at the store: the copies a sync may prove (P3 left to the store), each listing every row
/// it shows on (P4) and the connection that kept it (P2, for the caller); a malformed keyword list
/// on one row breaks neither the candidates nor a clear (review 7); dropping one clears every row.
#[test]
fn kept_colour_candidates_and_their_drop() -> R {
    use mailcrane_store::ColourLabel::{Personal, Work};
    let f = fixture(Store::open_in_memory()?)?;
    let [shared, headerless, busy] = [f.messages[0], f.messages[1], f.messages[2]];
    // A second copy of `shared` in the archive, with the same Message-ID.
    let mut copy = header(f.archive, 7);
    copy.message_id_header = header(f.inbox, shared.uid).message_id_header;
    let copy_id = f.store.upsert_message_header(&copy)?;
    let mut h = header(f.inbox, headerless.uid);
    h.message_id_header = None;
    f.store.upsert_message_header(&h)?;
    f.store
        .set_local_colour_in_session(f.inbox, &[shared], Work, true, 7)?;
    f.store
        .set_local_colour(f.inbox, &[headerless], Work, true)?; // before 0038: no session
    f.store
        .set_local_colour_in_session(f.inbox, &[busy], Personal, true, 9)?;
    // P3: a clear of Personal queued on `busy`, so it isn't a candidate.
    f.store.queue_op(
        f.account,
        OpKind::RemoveKeyword(Personal),
        f.inbox,
        None,
        &[busy],
        100,
    )?;
    f.store
        .set_local_colour_in_session(f.inbox, &[busy], Personal, true, 9)?;
    // Review 7: a malformed list on another row.
    let mut broken = header(f.inbox, 9);
    broken.keywords_json = "not json [".into();
    let broken_id = f.store.upsert_message_header(&broken)?;

    let candidates = f.store.kept_colour_candidates(f.inbox)?;
    let shared_c = candidates
        .iter()
        .find(|c| c.header.is_some())
        .ok_or("the shared copy")?;
    assert_eq!(shared_c.label, Work);
    assert_eq!(shared_c.kept_session, Some(7));
    let mut rows: Vec<_> = shared_c.rows.iter().map(|r| r.message_id).collect();
    rows.sort();
    let mut want = vec![shared.message_id, copy_id];
    want.sort();
    assert_eq!(rows, want, "both copies, in both folders (P4)");
    let alone = candidates
        .iter()
        .find(|c| c.header.is_none())
        .ok_or("the headerless copy")?;
    assert_eq!((alone.kept_session, alone.rows.len()), (None, 1));
    assert!(
        !candidates.iter().any(|c| c.label == Personal),
        "a copy with an op queued for its label isn't a candidate (P3)"
    );
    // A clear on the malformed row still queues.
    let broken_m = OpMessage {
        message_id: broken_id,
        uid: 9,
    };
    assert!(f
        .store
        .queue_op(
            f.account,
            OpKind::RemoveKeyword(Work),
            f.inbox,
            None,
            &[broken_m],
            101
        )?
        .is_some());

    assert!(
        f.store.drop_kept_colour(shared_c)?,
        "nothing changed since: dropped"
    );
    assert!(!kept(&f.store, shared.message_id)?.contains("$label2"));
    assert!(
        !kept(&f.store, copy_id)?.contains("$label2"),
        "every row of the shared copy"
    );
    assert!(f.store.drop_kept_colour(alone)?);
    assert!(!kept(&f.store, headerless.message_id)?.contains("$label2"));
    Ok(())
}

/// Whether `message` shows colour `label`: in the server mirror or kept on this device.
fn shows(
    store: &Store,
    message: MessageId,
    label: mailcrane_store::ColourLabel,
) -> Result<bool, Box<dyn std::error::Error>> {
    let row = store.get_message_header(message)?.ok_or("exists")?;
    let keyword = label.keyword().to_ascii_lowercase();
    Ok(row
        .details
        .keywords_json
        .to_ascii_lowercase()
        .contains(&keyword)
        || row
            .local_keywords_json
            .to_ascii_lowercase()
            .contains(&keyword))
}

/// #1129 item 2: the connection that kept a colour is recorded per colour, so keeping a second
/// colour on another connection leaves the first colour's as it was, on a shared copy and on a
/// row without a Message-ID alike.
#[test]
fn each_labels_keeping_session_is_its_own() -> R {
    use mailcrane_store::ColourLabel::{Personal, Work};
    let f = fixture(Store::open_in_memory()?)?;
    let [shared, headerless] = [f.messages[0], f.messages[1]];
    let mut h = header(f.inbox, headerless.uid);
    h.message_id_header = None;
    f.store.upsert_message_header(&h)?;
    for m in [shared, headerless] {
        f.store
            .set_local_colour_in_session(f.inbox, &[m], Work, true, 7)?;
        f.store
            .set_local_colour_in_session(f.inbox, &[m], Personal, true, 9)?;
    }
    let sessions = |label| -> Result<Vec<(bool, Option<i64>)>, mailcrane_store::StoreError> {
        let c = f.store.kept_colour_candidates(f.inbox)?;
        Ok(c.iter()
            .filter(|c| c.label == label)
            .map(|c| (c.header.is_some(), c.kept_session))
            .collect())
    };
    let mut work = sessions(Work)?;
    work.sort();
    assert_eq!(
        work,
        [(false, Some(7)), (true, Some(7))],
        "Work's own connection"
    );
    let mut personal = sessions(Personal)?;
    personal.sort();
    assert_eq!(personal, [(false, Some(9)), (true, Some(9))]);
    Ok(())
}

/// #1129 item 2: an Undo or a refusal that puts a kept copy back leaves its keeping connection as
/// it was: an Undo is never proof the copy was kept again.
#[test]
fn undo_keeps_each_labels_keeping_session() -> R {
    use mailcrane_store::ColourLabel::Work;
    let f = fixture(Store::open_in_memory()?)?;
    let m = f.messages[0];
    f.store
        .set_local_colour_in_session(f.inbox, &[m], Work, true, 7)?;
    f.store.queue_op(
        f.account,
        OpKind::RemoveKeyword(Work),
        f.inbox,
        None,
        &[m],
        100,
    )?;
    assert!(f.store.cancel_queued(m.message_id)?.is_some(), "Undo");
    let refused = f
        .store
        .queue_op(
            f.account,
            OpKind::RemoveKeyword(Work),
            f.inbox,
            None,
            &[m],
            101,
        )?
        .ok_or("queued")?;
    f.store.fail_op(refused)?;
    let c = f.store.kept_colour_candidates(f.inbox)?;
    assert_eq!(
        c.iter()
            .map(|c| (c.label, c.kept_session))
            .collect::<Vec<_>>(),
        [(Work, Some(7))],
        "back, with the connection that kept it"
    );
    Ok(())
}

/// #1129 item 4: the drop checks, in its own transaction, that nothing changed since the
/// candidate was read: the colour kept again on another connection, or an op queued for it,
/// and it skips; then a fresh read drops it.
#[test]
fn drop_rechecks_the_keeping_session() -> R {
    use mailcrane_store::ColourLabel::Work;
    let f = fixture(Store::open_in_memory()?)?;
    let m = f.messages[0];
    f.store
        .set_local_colour_in_session(f.inbox, &[m], Work, true, 7)?;
    let stale = f
        .store
        .kept_colour_candidates(f.inbox)?
        .pop()
        .ok_or("candidate")?;
    // A replay on another open connection keeps it again in the meantime.
    f.store
        .set_local_colour_in_session(f.inbox, &[m], Work, true, 8)?;
    assert!(
        !f.store.drop_kept_colour(&stale)?,
        "the session changed: skipped"
    );
    assert!(kept(&f.store, m.message_id)?.contains("$label2"));

    let fresh = f
        .store
        .kept_colour_candidates(f.inbox)?
        .pop()
        .ok_or("candidate")?;
    assert_eq!(fresh.kept_session, Some(8));
    // The user queues a set in the meantime (P3).
    f.store.queue_op(
        f.account,
        OpKind::AddKeyword(Work),
        f.inbox,
        None,
        &[m],
        100,
    )?;
    assert!(!f.store.drop_kept_colour(&fresh)?, "an op queued: skipped");
    assert!(kept(&f.store, m.message_id)?.contains("$label2"));
    Ok(())
}

/// #1154 review 3: a copy that shows up in another folder between the read and the drop wasn't
/// read, so the drop skips; a fresh read lists it.
#[test]
fn drop_rechecks_the_copys_rows() -> R {
    use mailcrane_store::ColourLabel::Work;
    let f = fixture(Store::open_in_memory()?)?;
    let m = f.messages[0];
    f.store
        .set_local_colour_in_session(f.inbox, &[m], Work, true, 7)?;
    let stale = f
        .store
        .kept_colour_candidates(f.inbox)?
        .pop()
        .ok_or("candidate")?;
    assert_eq!(stale.rows.len(), 1);
    // A sync of the archive stores a copy with the same Message-ID in the meantime.
    let mut copy = header(f.archive, 7);
    copy.message_id_header = header(f.inbox, m.uid).message_id_header;
    f.store.upsert_message_header(&copy)?;
    assert!(
        !f.store.drop_kept_colour(&stale)?,
        "a row nobody read: skipped"
    );
    assert!(kept(&f.store, m.message_id)?.contains("$label2"));
    let fresh = f
        .store
        .kept_colour_candidates(f.inbox)?
        .pop()
        .ok_or("candidate")?;
    assert_eq!(fresh.rows.len(), 2, "both copies, to be read");
    assert!(f.store.drop_kept_colour(&fresh)?);
    Ok(())
}

/// #1129 item 2, migration 0039: a copy's one recorded session (0038) goes to every colour it
/// holds; a copy with none stays without.
#[test]
fn migration_0039_gives_each_colour_its_copys_session() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    {
        let f = fixture(Store::open(&path)?)?;
        let [a, b] = [f.messages[0], f.messages[1]];
        f.store
            .set_local_colour(f.inbox, &[a], mailcrane_store::ColourLabel::Work, true)?;
        f.store
            .set_local_colour(f.inbox, &[a], mailcrane_store::ColourLabel::Later, true)?;
        f.store
            .set_local_colour(f.inbox, &[b], mailcrane_store::ColourLabel::Work, true)?;
    }
    {
        // Back to schema 38: one session per copy, 7 for `a`'s, none for `b`'s.
        // 0040's outbox columns go too, so its re-run doesn't add them twice, and 0041's
        // table and trigger (#1156), which 0041 makes again, 0042's column (#1261), and 0043's table and triggers (#263), and 0044's (#1350), and 0045's columns (#1386),
        // and 0046's table and trigger (#1364), and 0047's table and column (#528),
        // and 0048's table, triggers and columns (#527), and 0051's table (#1246), and 0053's column (#1476).
        let db = rusqlite::Connection::open(&path)?;
        db.execute_batch(
            "DROP TRIGGER drafts_upload_leftover;
             DROP TABLE jmap_search_rows;
             DROP TABLE templates;
             DROP TABLE imap_search_rows;
             DROP TRIGGER gone_copies_remember;
             DROP TABLE gone_copies;
             ALTER TABLE accounts DROP COLUMN own_domains;
             ALTER TABLE accounts DROP COLUMN outside_note_enabled;
             ALTER TABLE accounts DROP COLUMN reply_all_threshold;
             ALTER TABLE pending_op_messages DROP COLUMN copied_uid;
             DROP TRIGGER copy_claims_release;
             DROP TABLE copy_claims;
             DROP TABLE headers_owed;
             DROP TRIGGER correspondents_received_placeholder;
             ALTER TABLE messages DROP COLUMN unreadable;
             DROP TABLE meta;
             DROP TABLE blocked_senders;
             DROP TABLE jmap_paging;
             DROP TABLE draft_upload_leftovers;
             ALTER TABLE drafts DROP COLUMN upload_folder_id;
             ALTER TABLE drafts DROP COLUMN upload_uidvalidity;
             ALTER TABLE drafts DROP COLUMN upload_first_uidnext;
             ALTER TABLE drafts DROP COLUMN upload_uidnext;
             ALTER TABLE drafts DROP COLUMN upload_version;
             ALTER TABLE drafts DROP COLUMN upload_hashes;
             DROP TABLE one_time_fixup_failures;
             DROP TABLE one_time_fixups;
             ALTER TABLE drafts DROP COLUMN upload_field_hashes;
             ALTER TABLE drafts DROP COLUMN keep_photo_details;
             ALTER TABLE outbox DROP COLUMN keep_photo_details;
             ALTER TABLE outbox_deleted DROP COLUMN keep_photo_details;
             ALTER TABLE pending_ops DROP COLUMN target_uidnext;
             ALTER TABLE pending_ops DROP COLUMN target_uidvalidity;
             ALTER TABLE autocrypt_peers DROP COLUMN previous_fingerprint;
             ALTER TABLE autocrypt_peers DROP COLUMN key_changed_at;
             ALTER TABLE accounts DROP COLUMN pgp_require_screen_lock;
             DROP INDEX idx_messages_text_state;
             ALTER TABLE messages DROP COLUMN text_state;
             ALTER TABLE accounts DROP COLUMN read_receipts;
             ALTER TABLE drafts DROP COLUMN request_read_receipt;
             ALTER TABLE outbox DROP COLUMN request_read_receipt;
             ALTER TABLE outbox DROP COLUMN receipt;
             ALTER TABLE outbox_deleted DROP COLUMN request_read_receipt;
             ALTER TABLE outbox_deleted DROP COLUMN receipt;
             ALTER TABLE accounts DROP COLUMN schedule_recheck_at;
             ALTER TABLE accounts DROP COLUMN schedule_recheck_failures;
             ALTER TABLE drafts DROP COLUMN forward_excluded;
             DROP TABLE jmap_identities;
             DROP TABLE jmap_identity_state;
             ALTER TABLE drafts DROP COLUMN identity_id;
             ALTER TABLE drafts DROP COLUMN identity_email;
             ALTER TABLE outbox DROP COLUMN identity_id;
             ALTER TABLE outbox DROP COLUMN identity_email;
             ALTER TABLE outbox_deleted DROP COLUMN identity_id;
             ALTER TABLE outbox_deleted DROP COLUMN identity_email;
             ALTER TABLE drafts DROP COLUMN retired_by_op;
             DROP TABLE moved_into_unsynced; DROP TABLE moved_bodies;
             DROP TABLE snippet_repairs;
             DROP TRIGGER outbox_bcc_copies_outbox_deleted;
             DROP TRIGGER outbox_bcc_copies_held_deleted;
             DROP TABLE outbox_bcc_copies;
             ALTER TABLE outbox DROP COLUMN encrypted;
             ALTER TABLE drafts DROP COLUMN pgp_sign;
             ALTER TABLE drafts DROP COLUMN pgp_encrypt;
             ALTER TABLE outbox DROP COLUMN pgp_sign;
             ALTER TABLE outbox DROP COLUMN pgp_encrypt;
             DROP TABLE autocrypt_peers;
             ALTER TABLE accounts DROP COLUMN autocrypt_prefer_encrypt;
             DROP TRIGGER outbox_deleted_invite_reply_purged;
             DROP TABLE outbox_deleted;
             DROP TRIGGER messages_local_colours;
             DROP TRIGGER messages_hidden_orphaned;
             DROP TRIGGER outbox_invite_reply_state;
             DROP TRIGGER outbox_invite_reply_deleted;
             DROP TABLE invite_replies;
             DROP TABLE snooze_notices;
             ALTER TABLE snoozes DROP COLUMN subject;
             ALTER TABLE snoozes DROP COLUMN sender;
             DROP INDEX idx_notified_pending;
             ALTER TABLE notified DROP COLUMN acked;
             ALTER TABLE notified DROP COLUMN deliveries;
             ALTER TABLE folders DROP COLUMN first_sync_failures;
             ALTER TABLE folders DROP COLUMN synced_at;
             ALTER TABLE outbox DROP COLUMN draft_message_id;
             ALTER TABLE outbox DROP COLUMN draft_server_folder_id;
             ALTER TABLE outbox DROP COLUMN draft_server_uid;
             DROP TABLE local_colour_hidden;
             ALTER TABLE local_colours DROP COLUMN kept_sessions_json;
             ALTER TABLE messages DROP COLUMN local_kept_sessions_json;
             ALTER TABLE local_colours ADD COLUMN kept_session INTEGER;
             ALTER TABLE messages ADD COLUMN local_kept_session INTEGER;
             ALTER TABLE accounts DROP COLUMN jmap_bearer;
             ALTER TABLE drafts DROP COLUMN security_scheme;
             ALTER TABLE drafts DROP COLUMN security_chosen;
             ALTER TABLE outbox DROP COLUMN security_scheme;
             ALTER TABLE outbox DROP COLUMN security_chosen;
             ALTER TABLE outbox DROP COLUMN give_up_from;
             DROP INDEX idx_messages_text_bytes;
             ALTER TABLE messages DROP COLUMN text_dropped;
             ALTER TABLE messages DROP COLUMN text_bytes;
             DROP TABLE smime_cert_addresses; DROP TABLE smime_certs;
             PRAGMA user_version = 38;",
        )?;
        db.execute(
            "UPDATE local_colours SET kept_session = 7 WHERE keywords_json LIKE '%label5%'",
            [],
        )?;
    }
    let store = Store::open(&path)?;
    drop(store);
    let db = rusqlite::Connection::open(&path)?;
    let read = |like: &str| -> rusqlite::Result<(Option<i64>, Option<i64>, String)> {
        db.query_row(
            "SELECT json_extract(kept_sessions_json, '$.\"$label2\"'),              json_extract(kept_sessions_json, '$.\"$label5\"'), kept_sessions_json              FROM local_colours WHERE keywords_json LIKE ?1",
            [like],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
    };
    let (work, later, _) = read("%label5%")?;
    assert_eq!(
        (work, later),
        (Some(7), Some(7)),
        "each colour gets the copy's session"
    );
    let (_, _, none) = read("[\"$label2\"]")?;
    assert_eq!(none, "{}", "no session stays none");
    Ok(())
}

/// #1156: two copies of one message (Inbox and Archive), both showing the kept colour Work.
fn two_copies_showing_work() -> Result<(Fixture, OpMessage, OpMessage), Box<dyn std::error::Error>>
{
    use mailcrane_store::ColourLabel::Work;
    let f = fixture(Store::open_in_memory()?)?;
    let inbox_copy = f.messages[0];
    let archive_copy = OpMessage {
        message_id: f.store.upsert_message_header(&header(f.archive, 1))?,
        uid: 1,
    };
    f.store
        .set_local_colour(f.inbox, &[inbox_copy], Work, true)?;
    f.store
        .set_local_colour(f.archive, &[archive_copy], Work, true)?;
    assert!(shows(&f.store, inbox_copy.message_id, Work)?);
    assert!(shows(&f.store, archive_copy.message_id, Work)?);
    Ok((f, inbox_copy, archive_copy))
}

fn clear_work(
    f: &Fixture,
    folder: FolderId,
    m: OpMessage,
    at: i64,
) -> Result<OpId, Box<dyn std::error::Error>> {
    Ok(f.store
        .queue_op(
            f.account,
            OpKind::RemoveKeyword(mailcrane_store::ColourLabel::Work),
            folder,
            None,
            &[m],
            at,
        )?
        .ok_or("queued")?)
}

/// #1156: clearing the colour on one copy hides it on that row only; the other copy keeps
/// showing it until it is cleared there too.
#[test]
fn clearing_one_copy_hides_only_that_row() -> R {
    use mailcrane_store::ColourLabel::Work;
    let (f, inbox_copy, archive_copy) = two_copies_showing_work()?;
    clear_work(&f, f.inbox, inbox_copy, 100)?;
    assert!(
        !shows(&f.store, inbox_copy.message_id, Work)?,
        "cleared here"
    );
    assert!(
        shows(&f.store, archive_copy.message_id, Work)?,
        "kept there"
    );
    clear_work(&f, f.archive, archive_copy, 101)?;
    assert!(!shows(&f.store, inbox_copy.message_id, Work)?);
    assert!(
        !shows(&f.store, archive_copy.message_id, Work)?,
        "cleared there too"
    );
    Ok(())
}

/// #1156: both copies cleared, then set again on one: it shows on that row only.
#[test]
fn setting_again_shows_on_that_row_only() -> R {
    use mailcrane_store::ColourLabel::Work;
    let (f, inbox_copy, archive_copy) = two_copies_showing_work()?;
    clear_work(&f, f.inbox, inbox_copy, 100)?;
    clear_work(&f, f.archive, archive_copy, 101)?;
    f.store.queue_op(
        f.account,
        OpKind::AddKeyword(Work),
        f.inbox,
        None,
        &[inbox_copy],
        102,
    )?;
    assert!(shows(&f.store, inbox_copy.message_id, Work)?, "set here");
    assert!(
        !shows(&f.store, archive_copy.message_id, Work)?,
        "still cleared there"
    );
    Ok(())
}

/// #1156: both copies cleared, then the first clear undone: the colour comes back on that row
/// only, where it was before the clear.
#[test]
fn undo_restores_only_where_it_was() -> R {
    use mailcrane_store::ColourLabel::Work;
    let (f, inbox_copy, archive_copy) = two_copies_showing_work()?;
    clear_work(&f, f.inbox, inbox_copy, 100)?;
    clear_work(&f, f.archive, archive_copy, 101)?;
    f.store.cancel_queued(inbox_copy.message_id)?;
    assert!(shows(&f.store, inbox_copy.message_id, Work)?, "undone here");
    assert!(
        !shows(&f.store, archive_copy.message_id, Work)?,
        "still cleared there"
    );
    Ok(())
}

/// #1156: the same for a refused clear: the server said no to that row's clear only.
#[test]
fn a_refused_clear_restores_only_that_row() -> R {
    use mailcrane_store::ColourLabel::Work;
    let (f, inbox_copy, archive_copy) = two_copies_showing_work()?;
    let first = clear_work(&f, f.inbox, inbox_copy, 100)?;
    clear_work(&f, f.archive, archive_copy, 101)?;
    f.store.fail_op(first)?;
    assert!(
        shows(&f.store, inbox_copy.message_id, Work)?,
        "refused here"
    );
    assert!(
        !shows(&f.store, archive_copy.message_id, Work)?,
        "still cleared there"
    );
    Ok(())
}

/// #1156: the hide belongs to the folder, so a copy that replaces the row in that folder (a
/// folder reset re-fetching it) still hides the colour.
#[test]
fn override_survives_row_replacement() -> R {
    use mailcrane_store::ColourLabel::Work;
    let (f, inbox_copy, archive_copy) = two_copies_showing_work()?;
    clear_work(&f, f.inbox, inbox_copy, 100)?;
    f.store.delete_message_row(inbox_copy.message_id)?;
    let mut h = header(f.inbox, 7);
    h.message_id_header = Some("<1@example.org>".into());
    let again = f.store.upsert_message_header(&h)?;
    assert!(!shows(&f.store, again, Work)?, "still hidden in the Inbox");
    assert!(shows(&f.store, archive_copy.message_id, Work)?);
    Ok(())
}

/// #1156 review: a server expunge of the last copy in a folder may be another client's move,
/// so its hides stay: the copy, back in the folder, is still cleared there.
#[test]
fn override_stays_after_a_server_expunge() -> R {
    use mailcrane_store::ColourLabel::Work;
    let (f, inbox_copy, archive_copy) = two_copies_showing_work()?;
    let clear = clear_work(&f, f.inbox, inbox_copy, 100)?;
    f.store.complete_op(clear, false)?;
    f.store
        .apply_remote_changes(f.inbox, &[inbox_copy.uid], &[])?;
    let mut h = header(f.inbox, 8);
    h.message_id_header = Some("<1@example.org>".into());
    let back = f.store.upsert_message_header(&h)?;
    assert!(!shows(&f.store, back, Work)?, "still cleared there");
    assert!(shows(&f.store, archive_copy.message_id, Work)?);
    Ok(())
}

/// #1156: the list row, the open message and `label:` search agree on a hidden copy.
#[test]
fn every_reader_agrees_on_a_hidden_copy() -> R {
    use mailcrane_store::ColourLabel::Work;
    let (f, inbox_copy, archive_copy) = two_copies_showing_work()?;
    clear_work(&f, f.inbox, inbox_copy, 100)?;
    let listed = |folder: FolderId, id: MessageId| -> Result<String, Box<dyn std::error::Error>> {
        Ok(f.store
            .list_messages(folder, 50, 0)?
            .into_iter()
            .find(|h| h.id == id)
            .ok_or("listed")?
            .local_keywords_json)
    };
    assert!(!listed(f.inbox, inbox_copy.message_id)?.contains("$label2"));
    assert!(!kept(&f.store, inbox_copy.message_id)?.contains("$label2"));
    assert!(listed(f.archive, archive_copy.message_id)?.contains("$label2"));
    assert!(kept(&f.store, archive_copy.message_id)?.contains("$label2"));
    let found: Vec<MessageId> = f
        .store
        .search_messages(&SearchFilter {
            account: Some(f.account),
            account_name: None,
            folder: None,
            folder_name: None,
            folder_role: None,
            fts: None,
            unread: false,
            flagged: false,
            has_attachment: false,
            labels: vec![Work],
            after: None,
            before: None,
            limit: 50,
        })?
        .iter()
        .map(|h| h.id)
        .collect();
    assert_eq!(
        found,
        vec![archive_copy.message_id],
        "only the copy that shows it"
    );
    Ok(())
}

/// A row of message `<1@example.org>` arriving in `folder` with `uid`.
fn copy_arrives(f: &Fixture, folder: FolderId, uid: u32) -> Result<MessageId, StoreError> {
    let mut h = header(folder, uid);
    h.message_id_header = Some("<1@example.org>".into());
    f.store.upsert_message_header(&h)
}

/// #1156 review: a set on one copy still shows on the other copies, as before: the user hid it
/// nowhere.
#[test]
fn a_set_reaches_the_other_copies() -> R {
    use mailcrane_store::ColourLabel::Work;
    let f = fixture(Store::open_in_memory()?)?;
    let archive_copy = copy_arrives(&f, f.archive, 1)?;
    f.store
        .set_local_colour(f.inbox, &[f.messages[0]], Work, true)?;
    assert!(shows(&f.store, archive_copy, Work)?);
    Ok(())
}

/// #1156 review: a move carries the hide with the copy, so a colour cleared on it stays cleared
/// in the destination.
#[test]
fn a_moved_copy_keeps_its_hide() -> R {
    use mailcrane_store::ColourLabel::Work;
    let (f, inbox_copy, archive_copy) = two_copies_showing_work()?;
    let projects = f.store.upsert_folder(&folder(f.account, "Projects"))?;
    clear_work(&f, f.inbox, inbox_copy, 100)?;
    let moved = f
        .store
        .queue_op(
            f.account,
            OpKind::Move,
            f.inbox,
            Some(projects),
            &[inbox_copy],
            101,
        )?
        .ok_or("queued")?;
    f.store.complete_op(moved, true)?;
    let there = copy_arrives(&f, projects, 4)?;
    assert!(!shows(&f.store, there, Work)?, "cleared, and moved");
    assert!(shows(&f.store, archive_copy.message_id, Work)?);
    Ok(())
}

/// #1156 review: a server expunge of the copy that showed the colour may be another client's
/// move, so the colour stays for the copy that arrives in the destination.
#[test]
fn a_server_expunge_of_the_showing_copy_keeps_its_colour_for_the_move() -> R {
    use mailcrane_store::ColourLabel::Work;
    let (f, inbox_copy, archive_copy) = two_copies_showing_work()?;
    let projects = f.store.upsert_folder(&folder(f.account, "Projects"))?;
    clear_work(&f, f.inbox, inbox_copy, 100)?;
    f.store
        .apply_remote_changes(f.archive, &[archive_copy.uid], &[])?;
    let moved = copy_arrives(&f, projects, 5)?;
    assert!(shows(&f.store, moved, Work)?);
    assert!(!shows(&f.store, inbox_copy.message_id, Work)?);
    Ok(())
}

/// #1156 review: a copy the user cleared, moved by another client (a server expunge, then the
/// copy in the destination), stays cleared there; the other copy still shows it.
#[test]
fn a_cleared_copy_moved_elsewhere_stays_cleared() -> R {
    use mailcrane_store::ColourLabel::Work;
    let (f, inbox_copy, archive_copy) = two_copies_showing_work()?;
    let projects = f.store.upsert_folder(&folder(f.account, "Projects"))?;
    clear_work(&f, f.inbox, inbox_copy, 100)?;
    f.store
        .apply_remote_changes(f.inbox, &[inbox_copy.uid], &[])?;
    let moved = copy_arrives(&f, projects, 5)?;
    assert!(!shows(&f.store, moved, Work)?, "cleared, and moved");
    assert!(shows(&f.store, archive_copy.message_id, Work)?);
    Ok(())
}

/// #1156 review: the same for a JMAP mailbox change, which deletes the row.
#[test]
fn a_cleared_copy_moved_by_jmap_stays_cleared() -> R {
    use mailcrane_store::ColourLabel::Work;
    let (f, inbox_copy, archive_copy) = two_copies_showing_work()?;
    let projects = f.store.upsert_folder(&folder(f.account, "Projects"))?;
    clear_work(&f, f.inbox, inbox_copy, 100)?;
    f.store.delete_message_rows(&[inbox_copy.message_id])?;
    let moved = copy_arrives(&f, projects, 5)?;
    assert!(!shows(&f.store, moved, Work)?);
    assert!(shows(&f.store, archive_copy.message_id, Work)?);
    Ok(())
}

/// #1156 review: completing a move into a folder that already holds a cleared copy of the
/// message keeps that copy cleared.
#[test]
fn a_move_keeps_the_destinations_own_hide() -> R {
    use mailcrane_store::ColourLabel::Work;
    let (f, inbox_copy, archive_copy) = two_copies_showing_work()?;
    clear_work(&f, f.archive, archive_copy, 100)?;
    let moved = f
        .store
        .queue_op(
            f.account,
            OpKind::Move,
            f.inbox,
            Some(f.archive),
            &[inbox_copy],
            101,
        )?
        .ok_or("queued")?;
    f.store.complete_op(moved, true)?;
    assert!(!shows(&f.store, archive_copy.message_id, Work)?);
    Ok(())
}

/// #1156 review: a refused clear whose row is gone, after the other copy's clear dropped the
/// colour, doesn't put it back hidden everywhere, where no proof could ever drop it.
#[test]
fn a_refused_clear_without_its_row_leaves_nothing_hidden_everywhere() -> R {
    use mailcrane_store::ColourLabel::Work;
    let (f, inbox_copy, archive_copy) = two_copies_showing_work()?;
    let projects = f.store.upsert_folder(&folder(f.account, "Projects"))?;
    let clear = clear_work(&f, f.inbox, inbox_copy, 100)?;
    clear_work(&f, f.archive, archive_copy, 101)?;
    f.store.delete_message_row(inbox_copy.message_id)?;
    f.store.fail_op(clear)?;
    assert!(!shows(&f.store, archive_copy.message_id, Work)?);
    let later = copy_arrives(&f, projects, 6)?;
    assert!(!shows(&f.store, later, Work)?);
    Ok(())
}

/// #1156 review: the same when the other copy's own delete was queued before the clear.
#[test]
fn a_clear_after_a_queued_delete_of_the_other_copy_settles_on_expunge() -> R {
    use mailcrane_store::ColourLabel::Work;
    let (f, inbox_copy, archive_copy) = two_copies_showing_work()?;
    let projects = f.store.upsert_folder(&folder(f.account, "Projects"))?;
    let gone = f
        .store
        .queue_op(
            f.account,
            OpKind::Expunge,
            f.archive,
            None,
            &[archive_copy],
            100,
        )?
        .ok_or("queued")?;
    clear_work(&f, f.inbox, inbox_copy, 101)?;
    f.store.complete_op(gone, true)?;
    let elsewhere = copy_arrives(&f, projects, 6)?;
    assert!(!shows(&f.store, elsewhere, Work)?);
    Ok(())
}

/// #1156 review: an expunge forgets only the hides of the rows it removed; a message not
/// loaded since a folder reset keeps its hide.
#[test]
fn an_unrelated_expunge_keeps_the_hide_of_an_unloaded_copy() -> R {
    use mailcrane_store::ColourLabel::Work;
    let (f, inbox_copy, _archive_copy) = two_copies_showing_work()?;
    clear_work(&f, f.inbox, inbox_copy, 100)?;
    f.store.delete_message_row(inbox_copy.message_id)?;
    f.store.apply_remote_changes(f.inbox, &[2], &[])?;
    let back = copy_arrives(&f, f.inbox, 9)?;
    assert!(!shows(&f.store, back, Work)?, "still hidden");
    Ok(())
}

/// #1156 review: a copy whose folder hides the colour isn't one that must read it (P4), so the
/// copies that show it can still be proven.
#[test]
fn a_hidden_copy_isnt_a_candidate_member() -> R {
    let (f, inbox_copy, archive_copy) = two_copies_showing_work()?;
    clear_work(&f, f.inbox, inbox_copy, 100)?;
    let c = f.store.kept_colour_candidates(f.archive)?;
    let rows: Vec<MessageId> = c
        .iter()
        .flat_map(|c| c.rows.iter().map(|r| r.message_id))
        .collect();
    assert!(!rows.contains(&inbox_copy.message_id), "{c:?}");
    assert_eq!(rows, vec![archive_copy.message_id], "{c:?}");
    Ok(())
}

/// Seconds since the Unix epoch: migration 0042's trigger stamps an orphan hide with the clock.
fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// Every folder of the fixture's account finishes a sync at `at`.
fn sync_all(f: &Fixture, at: i64) -> R {
    for folder in f.store.list_folders(f.account)? {
        f.store.folder_synced_at(folder.id, at)?;
    }
    Ok(())
}

/// #1261: the user clears a kept colour on a Gmail message in INBOX, another client archives
/// it (the INBOX row goes, the All Mail row stays), every folder syncs, and a label added much
/// later brings a row in Work that shows the colour: no stale hide taken over.
#[test]
fn an_orphan_hide_goes_after_every_folder_synced() -> R {
    use mailcrane_store::ColourLabel::Work;
    let (f, inbox_copy, all_mail_copy) = two_copies_showing_work()?;
    let work = f.store.upsert_folder(&folder(f.account, "Work"))?;
    let clear = clear_work(&f, f.inbox, inbox_copy, 100)?;
    f.store.complete_op(clear, false)?;
    f.store
        .apply_remote_changes(f.inbox, &[inbox_copy.uid], &[])?;
    sync_all(&f, unix_now() + 1)?;
    let labelled = copy_arrives(&f, work, 7)?;
    assert!(shows(&f.store, labelled, Work)?, "no stale hide");
    assert!(shows(&f.store, all_mail_copy.message_id, Work)?);
    Ok(())
}

/// #1261: until every folder has synced, the orphan hide still goes with a move to a folder
/// that hasn't synced yet.
#[test]
fn an_orphan_hide_waits_for_the_folders_not_synced_yet() -> R {
    use mailcrane_store::ColourLabel::Work;
    let (f, inbox_copy, archive_copy) = two_copies_showing_work()?;
    let projects = f.store.upsert_folder(&folder(f.account, "Projects"))?;
    clear_work(&f, f.inbox, inbox_copy, 100)?;
    f.store
        .apply_remote_changes(f.inbox, &[inbox_copy.uid], &[])?;
    let later = unix_now() + 1;
    f.store.folder_synced_at(f.inbox, later)?;
    f.store.folder_synced_at(f.archive, later)?;
    let moved = copy_arrives(&f, projects, 5)?;
    assert!(!shows(&f.store, moved, Work)?, "cleared, and moved");
    assert!(shows(&f.store, archive_copy.message_id, Work)?);
    Ok(())
}

/// #1261: a folder that never syncs holds an orphan hide back only up to the time limit.
#[test]
fn an_orphan_hide_goes_at_the_max_age() -> R {
    use mailcrane_store::ColourLabel::Work;
    let (f, inbox_copy, _archive_copy) = two_copies_showing_work()?;
    let projects = f.store.upsert_folder(&folder(f.account, "Projects"))?;
    let clear = clear_work(&f, f.inbox, inbox_copy, 100)?;
    f.store.complete_op(clear, false)?;
    f.store
        .apply_remote_changes(f.inbox, &[inbox_copy.uid], &[])?;
    let start = unix_now();
    f.store
        .folder_synced_at(f.inbox, start + ORPHAN_HIDE_MAX_AGE - 60)?;
    assert!(
        !shows(&f.store, copy_arrives(&f, projects, 5)?, Work)?,
        "not yet"
    );
    let (f, inbox_copy, _archive_copy) = two_copies_showing_work()?;
    let projects = f.store.upsert_folder(&folder(f.account, "Projects"))?;
    let clear = clear_work(&f, f.inbox, inbox_copy, 100)?;
    f.store.complete_op(clear, false)?;
    f.store
        .apply_remote_changes(f.inbox, &[inbox_copy.uid], &[])?;
    f.store
        .folder_synced_at(f.inbox, unix_now() + ORPHAN_HIDE_MAX_AGE + 1)?;
    assert!(shows(&f.store, copy_arrives(&f, projects, 5)?, Work)?);
    Ok(())
}

/// The colour hides and kept labels of message `<1@example.org>`, read underneath.
fn hides_and_kept(dir: &tempfile::TempDir) -> Result<(i64, String), Box<dyn std::error::Error>> {
    let db = rusqlite::Connection::open(dir.path().join("m.db"))?;
    let hides = db.query_row(
        "SELECT count(*) FROM local_colour_hidden WHERE message_id_header = '<1@example.org>'",
        [],
        |r| r.get(0),
    )?;
    let kept = db
        .query_row(
            "SELECT keywords_json FROM local_colours \
             WHERE message_id_header = '<1@example.org>'",
            [],
            |r| r.get(0),
        )
        .unwrap_or_default();
    Ok((hides, kept))
}

/// #1261: a message deleted on the server, every copy, loses its hide once every folder has
/// synced. The colour kept on this device stays (self-review): a folder holds only its newest
/// messages, so a copy not loaded may still be on the server and shows it.
#[test]
fn a_message_deleted_on_the_server_loses_its_hide() -> R {
    use mailcrane_store::ColourLabel::Work;
    let (dir, f) = reuse_fixture()?;
    let inbox_copy = f.messages[0];
    let archive_copy = OpMessage {
        message_id: f.store.upsert_message_header(&header(f.archive, 1))?,
        uid: 1,
    };
    f.store
        .set_local_colour(f.inbox, &[inbox_copy], Work, true)?;
    f.store
        .set_local_colour(f.archive, &[archive_copy], Work, true)?;
    let clear = clear_work(&f, f.inbox, inbox_copy, 100)?;
    f.store.complete_op(clear, false)?;
    f.store
        .apply_remote_changes(f.inbox, &[inbox_copy.uid], &[])?;
    f.store
        .apply_remote_changes(f.archive, &[archive_copy.uid], &[])?;
    let (hides, kept) = hides_and_kept(&dir)?;
    assert_eq!(hides, 1, "kept while it may be a move");
    assert!(kept.contains("$label2"), "{kept}");
    sync_all(&f, unix_now() + 1)?;
    let (hides, kept) = hides_and_kept(&dir)?;
    assert_eq!(hides, 0);
    assert!(kept.contains("$label2"), "{kept}");
    Ok(())
}

/// #1261: a JMAP account's `Email/changes` syncs every mailbox at once, so a row it deleted
/// leaves no hide behind.
#[test]
fn a_jmap_sync_ages_an_orphan_hide() -> R {
    use mailcrane_store::ColourLabel::Work;
    let (f, inbox_copy, _archive_copy) = two_copies_showing_work()?;
    let work = f.store.upsert_folder(&folder(f.account, "Work"))?;
    let clear = clear_work(&f, f.inbox, inbox_copy, 100)?;
    f.store.complete_op(clear, false)?;
    f.store.delete_message_rows(&[inbox_copy.message_id])?;
    f.store.account_synced_at(f.account, unix_now() + 1, &[])?;
    assert!(shows(&f.store, copy_arrives(&f, work, 7)?, Work)?);
    Ok(())
}

/// #1911: a JMAP mailbox still waiting for its catch-up is left out of the stamp that
/// `Email/changes` gives the account: its `synced_at` is unchanged and its own orphan hides
/// don't go through the synced-after rule, only through the age limit. Every other loaded
/// folder is stamped and aged as before.
#[test]
fn a_folder_left_out_of_the_account_stamp_keeps_its_hides() -> R {
    use mailcrane_store::ColourLabel::Work;
    let (dir, f) = reuse_fixture()?;
    let inbox_copy = f.messages[0];
    let archive_copy = OpMessage {
        message_id: f.store.upsert_message_header(&header(f.archive, 1))?,
        uid: 1,
    };
    // A third copy that keeps the colour, so clearing the other two hides it on them.
    let projects = f.store.upsert_folder(&folder(f.account, "Projects"))?;
    let projects_copy = OpMessage {
        message_id: f.store.upsert_message_header(&header(projects, 1))?,
        uid: 1,
    };
    for (folder, copy) in [
        (f.inbox, inbox_copy),
        (f.archive, archive_copy),
        (projects, projects_copy),
    ] {
        f.store.set_local_colour(folder, &[copy], Work, true)?;
    }
    for (folder, copy) in [(f.inbox, inbox_copy), (f.archive, archive_copy)] {
        let clear = clear_work(&f, folder, copy, 100)?;
        f.store.complete_op(clear, false)?;
        f.store.apply_remote_changes(folder, &[copy.uid], &[])?;
    }
    let db = rusqlite::Connection::open(dir.path().join("m.db"))?;
    let hides = |folder: FolderId| -> Result<i64, rusqlite::Error> {
        db.query_row(
            "SELECT count(*) FROM local_colour_hidden \
             WHERE folder_id = ?1 AND orphaned_at IS NOT NULL",
            [folder.0],
            |r| r.get(0),
        )
    };
    let stamp = |folder: FolderId| -> Result<Option<i64>, rusqlite::Error> {
        db.query_row(
            "SELECT synced_at FROM folders WHERE id = ?1",
            [folder.0],
            |r| r.get(0),
        )
    };
    assert_eq!(
        (hides(f.inbox)?, hides(f.archive)?),
        (1, 1),
        "both orphaned"
    );
    // Archive last synced after the orphaning: without the exclusion, the synced-after rule
    // would drop its hide at the next account stamp.
    let archive_stamp = unix_now() + 5;
    db.execute(
        "UPDATE folders SET synced_at = ?1 WHERE id = ?2",
        [archive_stamp, f.archive.0],
    )?;
    let now = unix_now() + 10;
    f.store.account_synced_at(f.account, now, &[f.archive])?;
    assert_eq!(hides(f.inbox)?, 0, "every folder synced since");
    assert_eq!(hides(f.archive)?, 1, "left out");
    assert_eq!(stamp(f.inbox)?, Some(now));
    assert_eq!(stamp(f.archive)?, Some(archive_stamp));
    // The age limit still applies to a folder left out (self-review).
    f.store
        .account_synced_at(f.account, now + ORPHAN_HIDE_MAX_AGE + 1, &[f.archive])?;
    assert_eq!(hides(f.archive)?, 0, "past the age limit");
    Ok(())
}

/// #1911 self-review: one folder's stamp ages the account's orphan hides too, and a folder
/// still waiting for its catch-up is left out of that as well: its hides wait for the age
/// limit, while the others' age as before.
#[test]
fn a_folder_left_out_of_a_folder_stamp_keeps_its_hides() -> R {
    use mailcrane_store::ColourLabel::Work;
    let (dir, f) = reuse_fixture()?;
    let inbox_copy = f.messages[0];
    let archive_copy = OpMessage {
        message_id: f.store.upsert_message_header(&header(f.archive, 1))?,
        uid: 1,
    };
    // A third copy that keeps the colour, so clearing the other two hides it on them.
    let projects = f.store.upsert_folder(&folder(f.account, "Projects"))?;
    let projects_copy = OpMessage {
        message_id: f.store.upsert_message_header(&header(projects, 1))?,
        uid: 1,
    };
    for (folder, copy) in [
        (f.inbox, inbox_copy),
        (f.archive, archive_copy),
        (projects, projects_copy),
    ] {
        f.store.set_local_colour(folder, &[copy], Work, true)?;
    }
    for (folder, copy) in [(f.inbox, inbox_copy), (f.archive, archive_copy)] {
        let clear = clear_work(&f, folder, copy, 100)?;
        f.store.complete_op(clear, false)?;
        f.store.apply_remote_changes(folder, &[copy.uid], &[])?;
    }
    let db = rusqlite::Connection::open(dir.path().join("m.db"))?;
    let hides = |folder: FolderId| -> Result<i64, rusqlite::Error> {
        db.query_row(
            "SELECT count(*) FROM local_colour_hidden \
             WHERE folder_id = ?1 AND orphaned_at IS NOT NULL",
            [folder.0],
            |r| r.get(0),
        )
    };
    assert_eq!(
        (hides(f.inbox)?, hides(f.archive)?),
        (1, 1),
        "both orphaned"
    );
    // Every folder last synced after the orphaning: without the exclusion, the next stamp's
    // synced-after rule would drop both hides.
    db.execute(
        "UPDATE folders SET synced_at = ?1 WHERE account_id = ?2",
        [unix_now() + 5, f.account.0],
    )?;
    let now = unix_now() + 10;
    f.store
        .folder_synced_at_except(f.inbox, now, &[f.archive])?;
    assert_eq!(hides(f.inbox)?, 0, "every folder synced since");
    assert_eq!(hides(f.archive)?, 1, "left out");
    // Once it's no longer left out, the same rule drops it.
    f.store.folder_synced_at(f.inbox, now + 1)?;
    assert_eq!(hides(f.archive)?, 0, "no longer left out");
    Ok(())
}

/// When the hides of #2523's tests were orphaned, in Unix seconds: the tests set every time by
/// hand, so the expected rows follow from the times written here.
const ORPHANED: i64 = 1_000_000;

/// #2523: the inbox and the archive each hold an orphan colour hide (a third copy, in Projects,
/// keeps the colour), orphaned at `orphaned`, and every folder is stamped synced at `stamped`.
/// Returns Projects, and a connection to the database underneath for the times.
fn two_orphan_hides(
    orphaned: i64,
    stamped: i64,
) -> Result<(tempfile::TempDir, Fixture, FolderId, rusqlite::Connection), Box<dyn std::error::Error>>
{
    use mailcrane_store::ColourLabel::Work;
    let (dir, f) = reuse_fixture()?;
    let inbox_copy = f.messages[0];
    let archive_copy = OpMessage {
        message_id: f.store.upsert_message_header(&header(f.archive, 1))?,
        uid: 1,
    };
    let projects = f.store.upsert_folder(&folder(f.account, "Projects"))?;
    let projects_copy = OpMessage {
        message_id: f.store.upsert_message_header(&header(projects, 1))?,
        uid: 1,
    };
    for (folder, copy) in [
        (f.inbox, inbox_copy),
        (f.archive, archive_copy),
        (projects, projects_copy),
    ] {
        f.store.set_local_colour(folder, &[copy], Work, true)?;
    }
    for (folder, copy) in [(f.inbox, inbox_copy), (f.archive, archive_copy)] {
        let clear = clear_work(&f, folder, copy, 100)?;
        f.store.complete_op(clear, false)?;
        f.store.apply_remote_changes(folder, &[copy.uid], &[])?;
    }
    let db = rusqlite::Connection::open(dir.path().join("m.db"))?;
    let orphans = db.execute(
        "UPDATE local_colour_hidden SET orphaned_at = ?1 WHERE orphaned_at IS NOT NULL",
        [orphaned],
    )?;
    assert_eq!(
        orphans, 2,
        "the inbox's and the archive's hides are orphaned"
    );
    db.execute(
        "UPDATE folders SET synced_at = ?1 WHERE account_id = ?2",
        [stamped, f.account.0],
    )?;
    Ok((dir, f, projects, db))
}

/// The orphan colour hides `folder` holds.
fn orphan_hides(db: &rusqlite::Connection, folder: FolderId) -> Result<i64, rusqlite::Error> {
    db.query_row(
        "SELECT count(*) FROM local_colour_hidden \
         WHERE folder_id = ?1 AND orphaned_at IS NOT NULL",
        [folder.0],
        |r| r.get(0),
    )
}

/// #2523: two folders waiting for their JMAP catch-up, both last stamped after their hides
/// were orphaned. Only the inbox's catch-up finishes: its stamp drops the inbox's hide and
/// leaves the archive's, which waits for its own catch-up. Once that finishes, it goes too.
#[test]
fn a_catch_up_stamp_ages_its_own_folders_hides_not_a_waiting_folders() -> R {
    let (_dir, f, _projects, db) = two_orphan_hides(ORPHANED, ORPHANED + 100)?;
    f.store
        .folder_synced_at_except(f.inbox, ORPHANED + 200, &[f.archive])?;
    assert_eq!(orphan_hides(&db, f.inbox)?, 0, "the inbox caught up");
    assert_eq!(orphan_hides(&db, f.archive)?, 1, "still waiting");
    f.store
        .folder_synced_at_except(f.archive, ORPHANED + 300, &[])?;
    assert_eq!(orphan_hides(&db, f.archive)?, 0, "the archive caught up");
    Ok(())
}

/// #2523: `Email/changes` (the account stamp, leaving out the archive that waits for its
/// catch-up) ages the inbox's hide and not the archive's, and leaves the archive's stamp as it
/// was. The age limit still drops the archive's.
#[test]
fn the_changes_stamp_ages_the_others_hides_not_a_waiting_folders() -> R {
    let (_dir, f, _projects, db) = two_orphan_hides(ORPHANED, ORPHANED + 100)?;
    f.store
        .account_synced_at(f.account, ORPHANED + 200, &[f.archive])?;
    assert_eq!(orphan_hides(&db, f.inbox)?, 0, "stamped after the hide");
    assert_eq!(orphan_hides(&db, f.archive)?, 1, "still waiting");
    let archive_stamp: Option<i64> = db.query_row(
        "SELECT synced_at FROM folders WHERE id = ?1",
        [f.archive.0],
        |r| r.get(0),
    )?;
    assert_eq!(archive_stamp, Some(ORPHANED + 100), "not stamped");
    f.store
        .account_synced_at(f.account, ORPHANED + ORPHAN_HIDE_MAX_AGE, &[f.archive])?;
    assert_eq!(orphan_hides(&db, f.archive)?, 0, "the age limit");
    Ok(())
}

/// #2523: a hide orphaned after the sync that stamps its folder started is kept: that sync may
/// have read the folder before the copy left it.
#[test]
fn a_hide_younger_than_the_stamp_is_kept() -> R {
    let (_dir, f, _projects, db) = two_orphan_hides(ORPHANED, ORPHANED - 100)?;
    f.store.folder_synced_at(f.inbox, ORPHANED - 50)?;
    f.store.account_synced_at(f.account, ORPHANED - 10, &[])?;
    assert_eq!(orphan_hides(&db, f.inbox)?, 1);
    assert_eq!(orphan_hides(&db, f.archive)?, 1);
    Ok(())
}

/// #2523: a folder no catch-up waits for, last stamped before its hide was orphaned, keeps the
/// hide when another folder's newer stamp comes in: the copy may have moved to it, and it
/// hasn't synced since. So does the archive's hide, for the same reason (#1261: the message
/// turned up nowhere a move could have taken it only once every loaded folder synced since).
#[test]
fn another_folders_newer_stamp_leaves_a_hide_older_than_its_own_stamp() -> R {
    let (_dir, f, projects, db) = two_orphan_hides(ORPHANED, ORPHANED + 100)?;
    db.execute(
        "UPDATE folders SET synced_at = ?1 WHERE id = ?2",
        [ORPHANED - 100, f.inbox.0],
    )?;
    f.store.folder_synced_at(projects, ORPHANED + 200)?;
    assert_eq!(orphan_hides(&db, f.inbox)?, 1, "its own stamp is older");
    assert_eq!(
        orphan_hides(&db, f.archive)?,
        1,
        "the inbox hasn't synced since"
    );
    f.store.folder_synced_at(f.inbox, ORPHANED + 300)?;
    assert_eq!(orphan_hides(&db, f.inbox)?, 0);
    assert_eq!(orphan_hides(&db, f.archive)?, 0);
    Ok(())
}

/// #2523: why one folder's stamp still waits for the others (the account-wide rule of #1261 is
/// kept). The archive waits for its catch-up and was last stamped before the hides were
/// orphaned: the inbox's message may have moved there before the Email state, and only the
/// archive's catch-up would bring that copy, which takes the hide over. So the inbox's catch-up
/// stamp keeps both hides, and the archive's drops both.
#[test]
fn a_catch_up_stamp_waits_for_a_waiting_folder_stamped_before_the_hides() -> R {
    let (_dir, f, _projects, db) = two_orphan_hides(ORPHANED, ORPHANED + 100)?;
    db.execute(
        "UPDATE folders SET synced_at = ?1 WHERE id = ?2",
        [ORPHANED - 100, f.archive.0],
    )?;
    f.store
        .folder_synced_at_except(f.inbox, ORPHANED + 200, &[f.archive])?;
    assert_eq!(
        orphan_hides(&db, f.inbox)?,
        1,
        "the archive may bring its copy"
    );
    assert_eq!(orphan_hides(&db, f.archive)?, 1, "still waiting");
    f.store
        .folder_synced_at_except(f.archive, ORPHANED + 300, &[])?;
    assert_eq!(orphan_hides(&db, f.inbox)?, 0);
    assert_eq!(orphan_hides(&db, f.archive)?, 0);
    Ok(())
}

/// #1261 self-review: a JMAP mailbox not loaded yet is no proof the message isn't there, since
/// a copy moved into it only arrives at its first sync; the hide waits and goes with it.
#[test]
fn a_jmap_mailbox_not_loaded_yet_keeps_an_orphan_hide() -> R {
    use mailcrane_store::ColourLabel::Work;
    let (f, inbox_copy, _archive_copy) = two_copies_showing_work()?;
    let mut unloaded = folder(f.account, "Projects");
    unloaded.uidvalidity = None;
    unloaded.uidnext = None;
    let projects = f.store.upsert_folder(&unloaded)?;
    clear_work(&f, f.inbox, inbox_copy, 100)?;
    f.store.delete_message_rows(&[inbox_copy.message_id])?;
    f.store.account_synced_at(f.account, unix_now() + 1, &[])?;
    let moved = copy_arrives(&f, projects, 7)?;
    assert!(!shows(&f.store, moved, Work)?, "the move keeps the clear");
    Ok(())
}

/// #1261 self-review: a JMAP refresh (`cannotCalculateChanges`) only unloads a folder's
/// messages, as a reset does: a copy arriving elsewhere doesn't take its hide, and the copy
/// loaded there again is still cleared.
#[test]
fn a_jmap_refresh_keeps_the_hides_of_unloaded_messages() -> R {
    use mailcrane_store::ColourLabel::Work;
    let (f, inbox_copy, _archive_copy) = two_copies_showing_work()?;
    let projects = f.store.upsert_folder(&folder(f.account, "Projects"))?;
    clear_work(&f, f.inbox, inbox_copy, 100)?;
    f.store.forget_folder(f.inbox)?;
    f.store.account_synced_at(f.account, unix_now() + 1, &[])?;
    let elsewhere = copy_arrives(&f, projects, 5)?;
    assert!(shows(&f.store, elsewhere, Work)?, "never cleared there");
    let back = copy_arrives(&f, f.inbox, 9)?;
    assert!(!shows(&f.store, back, Work)?, "still cleared there");
    Ok(())
}

/// #1261: a folder reset (UIDVALIDITY) may only unload its messages, so their hides outlast
/// every folder's sync, up to the age limit.
#[test]
fn a_folder_reset_keeps_the_hides_of_unloaded_messages() -> R {
    use mailcrane_store::ColourLabel::Work;
    let (f, inbox_copy, _archive_copy) = two_copies_showing_work()?;
    clear_work(&f, f.inbox, inbox_copy, 100)?;
    f.store.reset_folder_reporting(f.inbox, 2, 10)?;
    sync_all(&f, unix_now() + ORPHAN_HIDE_MAX_AGE - 60)?;
    let back = copy_arrives(&f, f.inbox, 9)?;
    assert!(!shows(&f.store, back, Work)?, "still hidden");
    Ok(())
}

/// #1261 review: a hide a folder reset left goes after the age limit, like any orphan hide
/// (a message older than the refill's newest never comes back to clear it).
#[test]
fn a_reset_folders_hide_goes_at_the_max_age() -> R {
    use mailcrane_store::ColourLabel::Work;
    let (f, inbox_copy, _archive_copy) = two_copies_showing_work()?;
    clear_work(&f, f.inbox, inbox_copy, 100)?;
    f.store.reset_folder_reporting(f.inbox, 2, 10)?;
    f.store
        .folder_synced_at(f.inbox, unix_now() + ORPHAN_HIDE_MAX_AGE + 1)?;
    let back = copy_arrives(&f, f.inbox, 9)?;
    assert!(shows(&f.store, back, Work)?, "aged out");
    let (f, inbox_copy, _archive_copy) = two_copies_showing_work()?;
    clear_work(&f, f.inbox, inbox_copy, 100)?;
    f.store.forget_folder(f.inbox)?;
    f.store
        .account_synced_at(f.account, unix_now() + ORPHAN_HIDE_MAX_AGE + 1, &[])?;
    let back = copy_arrives(&f, f.inbox, 9)?;
    assert!(
        shows(&f.store, back, Work)?,
        "aged out after a JMAP refresh"
    );
    Ok(())
}

/// #1261 review: a reset keeps the stamp of a hide its folder was already left with by a
/// server delete, so that hide still goes once every folder synced.
#[test]
fn a_reset_keeps_the_age_of_a_hide_orphaned_before() -> R {
    use mailcrane_store::ColourLabel::Work;
    for jmap in [false, true] {
        let (f, inbox_copy, _archive_copy) = two_copies_showing_work()?;
        let clear = clear_work(&f, f.inbox, inbox_copy, 100)?;
        f.store.complete_op(clear, false)?;
        f.store
            .apply_remote_changes(f.inbox, &[inbox_copy.uid], &[])?;
        if jmap {
            f.store.forget_folder(f.inbox)?;
        } else {
            f.store.reset_folder_reporting(f.inbox, 2, 10)?;
        }
        sync_all(&f, unix_now() + 1)?;
        let back = copy_arrives(&f, f.inbox, 9)?;
        assert!(shows(&f.store, back, Work)?, "jmap {jmap}: aged out");
    }
    Ok(())
}

/// #1261 review: a folder never loaded (no first sync) holds no copy this device knows of,
/// so it doesn't hold an orphan hide back.
#[test]
fn a_folder_never_loaded_doesnt_hold_an_orphan_hide() -> R {
    use mailcrane_store::ColourLabel::Work;
    let (f, inbox_copy, _archive_copy) = two_copies_showing_work()?;
    let mut never = folder(f.account, "Old");
    never.uidvalidity = None;
    never.uidnext = None;
    f.store.upsert_folder(&never)?;
    let clear = clear_work(&f, f.inbox, inbox_copy, 100)?;
    f.store.complete_op(clear, false)?;
    f.store
        .apply_remote_changes(f.inbox, &[inbox_copy.uid], &[])?;
    let later = unix_now() + 1;
    f.store.folder_synced_at(f.inbox, later)?;
    f.store.folder_synced_at(f.archive, later)?;
    let back = copy_arrives(&f, f.inbox, 9)?;
    assert!(shows(&f.store, back, Work)?, "aged out");
    Ok(())
}

/// #1261 spec: an orphan hide stays while a queued action names its message, whose refusal
/// may still need it.
#[test]
fn a_queued_action_keeps_an_orphan_hide() -> R {
    use mailcrane_store::ColourLabel::Work;
    let (f, inbox_copy, archive_copy) = two_copies_showing_work()?;
    let clear = clear_work(&f, f.inbox, inbox_copy, 100)?;
    f.store.complete_op(clear, false)?;
    f.store
        .apply_remote_changes(f.inbox, &[inbox_copy.uid], &[])?;
    let later = f
        .store
        .queue_op(
            f.account,
            OpKind::AddKeyword(mailcrane_store::ColourLabel::Later),
            f.archive,
            None,
            &[archive_copy],
            101,
        )?
        .ok_or("queued")?;
    sync_all(&f, unix_now() + 1)?;
    assert!(
        !shows(&f.store, copy_arrives(&f, f.inbox, 9)?, Work)?,
        "kept while queued"
    );
    f.store.complete_op(later, false)?;
    let (f, inbox_copy, _archive_copy) = two_copies_showing_work()?;
    let clear = clear_work(&f, f.inbox, inbox_copy, 100)?;
    f.store.complete_op(clear, false)?;
    f.store
        .apply_remote_changes(f.inbox, &[inbox_copy.uid], &[])?;
    sync_all(&f, unix_now() + 1)?;
    assert!(shows(&f.store, copy_arrives(&f, f.inbox, 9)?, Work)?);
    Ok(())
}

/// #1261 review: a refused set whose row is gone from its folder puts the hide back as an
/// orphan, which ages like the others.
#[test]
fn a_refused_set_on_a_row_gone_puts_back_an_orphan_hide() -> R {
    use mailcrane_store::ColourLabel::Work;
    let (dir, f) = reuse_fixture()?;
    let inbox_copy = f.messages[0];
    let archive_copy = OpMessage {
        message_id: f.store.upsert_message_header(&header(f.archive, 1))?,
        uid: 1,
    };
    f.store
        .set_local_colour(f.inbox, &[inbox_copy], Work, true)?;
    f.store
        .set_local_colour(f.archive, &[archive_copy], Work, true)?;
    let clear = clear_work(&f, f.inbox, inbox_copy, 100)?;
    f.store.complete_op(clear, false)?;
    let set = f
        .store
        .queue_op(
            f.account,
            OpKind::AddKeyword(Work),
            f.inbox,
            None,
            &[inbox_copy],
            101,
        )?
        .ok_or("queued")?;
    let db = rusqlite::Connection::open(dir.path().join("m.db"))?;
    // The row goes underneath (no foreign keys on this connection), its op record stays.
    db.execute(
        "DELETE FROM messages WHERE id = ?1",
        [inbox_copy.message_id.0],
    )?;
    f.store.fail_op(set)?;
    let stamped: Option<i64> = db.query_row(
        "SELECT orphaned_at FROM local_colour_hidden WHERE folder_id = ?1",
        [f.inbox.0],
        |r| r.get(0),
    )?;
    assert!(stamped.is_some(), "an orphan, so it ages");
    Ok(())
}

/// #1261 (#1156 review): a copy arriving elsewhere doesn't take the hide of a folder that was
/// only reset; the copy, loaded there again, is still cleared there.
#[test]
fn a_reset_folders_hide_stays_with_it() -> R {
    use mailcrane_store::ColourLabel::Work;
    let (f, inbox_copy, _archive_copy) = two_copies_showing_work()?;
    let projects = f.store.upsert_folder(&folder(f.account, "Projects"))?;
    clear_work(&f, f.inbox, inbox_copy, 100)?;
    f.store.reset_folder_reporting(f.inbox, 2, 10)?;
    let elsewhere = copy_arrives(&f, projects, 5)?;
    assert!(shows(&f.store, elsewhere, Work)?, "never cleared there");
    let back = copy_arrives(&f, f.inbox, 9)?;
    assert!(!shows(&f.store, back, Work)?, "still cleared there");
    Ok(())
}

/// #1261 (#1156 review): a refused set doesn't hide again a colour the kept copy has lost
/// since, so a later set on another copy shows on this one too.
#[test]
fn a_refused_set_hides_nothing_the_kept_copy_lost() -> R {
    use mailcrane_store::ColourLabel::Work;
    let (f, inbox_copy, archive_copy) = two_copies_showing_work()?;
    let clear = clear_work(&f, f.inbox, inbox_copy, 100)?;
    f.store.complete_op(clear, false)?;
    let set = f
        .store
        .queue_op(
            f.account,
            OpKind::AddKeyword(Work),
            f.inbox,
            None,
            &[inbox_copy],
            101,
        )?
        .ok_or("queued")?;
    clear_work(&f, f.inbox, inbox_copy, 102)?;
    clear_work(&f, f.archive, archive_copy, 103)?;
    f.store.fail_op(set)?;
    f.store
        .set_local_colour(f.archive, &[archive_copy], Work, true)?;
    assert!(shows(&f.store, archive_copy.message_id, Work)?);
    assert!(
        shows(&f.store, inbox_copy.message_id, Work)?,
        "no stale hide"
    );
    Ok(())
}

/// #1265 self-review: a copy arriving elsewhere takes over only the stamped hides of the
/// folder it picks, not a reset hide of the same message kept there beside them.
#[test]
fn a_takeover_leaves_a_reset_hide_beside_an_orphan() -> R {
    use mailcrane_store::ColourLabel::Work;
    let (dir, f) = reuse_fixture()?;
    let inbox_copy = f.messages[0];
    let archive_copy = OpMessage {
        message_id: f.store.upsert_message_header(&header(f.archive, 1))?,
        uid: 1,
    };
    f.store
        .set_local_colour(f.inbox, &[inbox_copy], Work, true)?;
    f.store
        .set_local_colour(f.archive, &[archive_copy], Work, true)?;
    let projects = f.store.upsert_folder(&folder(f.account, "Projects"))?;
    let clear = clear_work(&f, f.inbox, inbox_copy, 100)?;
    f.store.complete_op(clear, false)?;
    f.store.reset_folder_reporting(f.inbox, 2, 10)?;
    // Another hide of the message in the reset folder, orphaned by a delete (as a move's
    // carry or a refused set leaves one).
    let db = rusqlite::Connection::open(dir.path().join("m.db"))?;
    db.execute(
        "INSERT INTO local_colour_hidden \
         (account_id, folder_id, message_id_header, label, orphaned_at, reset_orphan) \
         SELECT account_id, folder_id, message_id_header, 'other', orphaned_at, 0 \
         FROM local_colour_hidden WHERE folder_id = ?1",
        [f.inbox.0],
    )?;
    let elsewhere = copy_arrives(&f, projects, 5)?;
    assert!(shows(&f.store, elsewhere, Work)?, "never cleared there");
    Ok(())
}

/// #1265 self-review: a hide stamped while the clock ran ahead still ages once it is right.
#[test]
fn a_hide_stamped_in_the_future_still_ages() -> R {
    use mailcrane_store::ColourLabel::Work;
    let (dir, f) = reuse_fixture()?;
    let inbox_copy = f.messages[0];
    let archive_copy = OpMessage {
        message_id: f.store.upsert_message_header(&header(f.archive, 1))?,
        uid: 1,
    };
    f.store
        .set_local_colour(f.inbox, &[inbox_copy], Work, true)?;
    f.store
        .set_local_colour(f.archive, &[archive_copy], Work, true)?;
    let projects = f.store.upsert_folder(&folder(f.account, "Projects"))?;
    let clear = clear_work(&f, f.inbox, inbox_copy, 100)?;
    f.store.complete_op(clear, false)?;
    f.store
        .apply_remote_changes(f.inbox, &[inbox_copy.uid], &[])?;
    let db = rusqlite::Connection::open(dir.path().join("m.db"))?;
    db.execute(
        "UPDATE local_colour_hidden SET orphaned_at = orphaned_at + 365 * 86400",
        [],
    )?;
    f.store.folder_synced_at(f.inbox, unix_now())?;
    f.store
        .folder_synced_at(f.inbox, unix_now() + ORPHAN_HIDE_MAX_AGE + 1)?;
    assert!(shows(&f.store, copy_arrives(&f, projects, 5)?, Work)?);
    Ok(())
}

/// A message in `f.inbox` whose server keyword list is `keywords_json`.
fn with_keywords(
    f: &Fixture,
    uid: u32,
    keywords_json: &str,
) -> Result<OpMessage, Box<dyn std::error::Error>> {
    let mut h = header(f.inbox, uid);
    h.keywords_json = keywords_json.into();
    let message_id = f.store.upsert_message_header(&h)?;
    Ok(OpMessage { message_id, uid })
}

/// Sets (`on`) or clears `label` on `m` as a queued action does, and returns the stored list.
fn colour_op(
    f: &Fixture,
    m: OpMessage,
    label: ColourLabel,
    on: bool,
) -> Result<String, Box<dyn std::error::Error>> {
    let kind = if on {
        OpKind::AddKeyword(label)
    } else {
        OpKind::RemoveKeyword(label)
    };
    f.store
        .queue_op(f.account, kind, f.inbox, None, &[m], 100)?;
    Ok(f.store
        .get_message_header(m.message_id)?
        .ok_or("exists")?
        .details
        .keywords_json)
}

fn has(list: &str, label: ColourLabel) -> bool {
    colour_mask(list.as_bytes()) & colour_bit(label) != 0
}

/// #1124 item 2: setting a colour leaves the scanner every reader uses seeing it, whatever the
/// stored list looks like; clearing drops every copy; other keywords behave as before.
#[test]
fn a_colour_set_is_seen_by_the_scanner_whatever_the_list_holds() -> R {
    let f = fixture(Store::open_in_memory()?)?;
    let l3 = ColourLabel::ALL[2];
    // Already there: unchanged.
    let m = with_keywords(&f, 10, r#"["$label3"]"#)?;
    assert_eq!(colour_op(&f, m, l3, true)?, r#"["$label3"]"#);
    // Upper case counts as the same keyword, so nothing is added.
    let m = with_keywords(&f, 11, r#"["$LABEL3"]"#)?;
    assert_eq!(colour_op(&f, m, l3, true)?, r#"["$LABEL3"]"#);
    // 300 other keywords: the colour goes to the front, inside what the scanner reads.
    let junk: Vec<String> = (0..300).map(|i| format!("\"k{i}\"")).collect();
    let m = with_keywords(&f, 12, &format!("[{}]", junk.join(",")))?;
    let list = colour_op(&f, m, l3, true)?;
    assert!(has(&list, l3), "{list:.60}");
    assert!(list.starts_with(r#"["$label3","k0""#), "{list:.60}");
    // Past the scanner's cap, `$label3` is in the list but unseen: the set still makes it seen.
    let mut past: Vec<String> = (0..300).map(|i| format!("\"k{i}\"")).collect();
    past.push("\"$label3\"".into());
    let m = with_keywords(&f, 13, &format!("[{}]", past.join(",")))?;
    assert!(!has(&format!("[{}]", past.join(",")), l3));
    assert!(has(&colour_op(&f, m, l3, true)?, l3));
    // An escaped spelling is not a label to the scanner: the set adds a plain one.
    let m = with_keywords(&f, 14, r#"["\u0024label3"]"#)?;
    let list = colour_op(&f, m, l3, true)?;
    assert!(has(&list, l3), "{list}");
    // A clear drops every copy, in any case and spelling.
    let m = with_keywords(&f, 15, r#"["$label3","x","$LABEL3","$label3"]"#)?;
    assert_eq!(colour_op(&f, m, l3, false)?, r#"["x"]"#);
    // Other element types survive the rebuild as they were.
    let m = with_keywords(&f, 18, r#"["a",{"x":1},null,2]"#)?;
    assert_eq!(
        colour_op(&f, m, l3, true)?,
        r#"["$label3","a",{"x":1},null,2]"#
    );
    // Unreadable JSON is no keywords.
    let m = with_keywords(&f, 16, "not json")?;
    assert_eq!(colour_op(&f, m, l3, true)?, r#"["$label3"]"#);
    // A keyword that is no colour keeps today's behaviour: appended, matched without case.
    let m = with_keywords(&f, 17, r#"["a"]"#)?;
    f.store
        .queue_op(f.account, OpKind::MarkMdnSent, f.inbox, None, &[m], 100)?;
    let list = f
        .store
        .get_message_header(m.message_id)?
        .ok_or("x")?
        .details
        .keywords_json;
    assert_eq!(list, r#"["a","$MDNSent"]"#);
    Ok(())
}

/// #1124 item 2: random lists (plain and escaped labels, junk, 0 to 400 elements, malformed):
/// after a set or a clear of a random label, `colour_mask` agrees with the action.
#[test]
fn random_lists_agree_with_the_last_colour_action() -> R {
    let f = fixture(Store::open_in_memory()?)?;
    let mut state: u64 = 0x2545_F491_4F6C_DD1D;
    let mut next = move |n: u64| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state % n
    };
    for round in 0..120u32 {
        let len = if next(4) == 0 { next(400) } else { next(12) } as usize;
        let mut items: Vec<String> = Vec::new();
        for i in 0..len {
            items.push(match next(7) {
                0 => format!("\"$label{}\"", next(5) + 1),
                1 => format!("\"$LABEL{}\"", next(5) + 1),
                2 => format!("\"\\u0024label{}\"", next(5) + 1),
                3 => "null".into(),
                4 => format!("{{\"a\":{i}}}"),
                _ => format!("\"k{i}\""),
            });
        }
        let json = if next(10) == 0 {
            format!("[{}", items.join(","))
        } else {
            format!("[{}]", items.join(","))
        };
        let label = ColourLabel::ALL[next(5) as usize];
        let on = next(2) == 0;
        let m = with_keywords(&f, 100 + round, &json)?;
        let list = colour_op(&f, m, label, on)?;
        assert_eq!(has(&list, label), on, "round {round}, on={on}: {json:.80}");
    }
    Ok(())
}

/// #1124: one row with an unreadable keyword list doesn't fail the folder's keyword query.
#[test]
fn one_malformed_keyword_list_leaves_the_prefix_query_working() -> R {
    let f = fixture(Store::open_in_memory()?)?;
    let good = with_keywords(&f, 20, r#"["$mc-a","x"]"#)?;
    with_keywords(&f, 21, "not json")?;
    with_keywords(&f, 22, r#"{"$mc-b":1}"#)?;
    let found = f.store.messages_with_keyword_prefix(f.inbox, "$mc-")?;
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].id, good.message_id);
    assert_eq!(found[0].keywords, ["$mc-a"]);
    Ok(())
}

/// #1124 (self-review of the colour-set rebuild): a keyword list that is valid JSON but not an array (an
/// object, a scalar, `null`) reads as empty, so setting a colour leaves a valid array holding it.
#[test]
fn a_colour_set_on_a_list_that_is_not_an_array_starts_a_new_one() -> R {
    let f = fixture(Store::open_in_memory()?)?;
    let l3 = ColourLabel::ALL[2];
    for (uid, stored) in [
        (20, r#"{"$mc-b":1}"#),
        (21, "null"),
        (22, "5"),
        (23, r#""x""#),
    ] {
        let m = with_keywords(&f, uid, stored)?;
        assert_eq!(colour_op(&f, m, l3, true)?, r#"["$label3"]"#, "{stored}");
    }
    Ok(())
}
