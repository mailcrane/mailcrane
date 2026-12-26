//! Removing a folder undoes the moves queued into it (#1430) and, for a
//! move that had already copied its message (and so may have flagged its
//! source `\Deleted`), queues the server action that clears it (#1435).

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
    /// The folder that is removed.
    x: FolderId,
    /// Another folder, which stays.
    y: FolderId,
    /// Inbox messages, UIDs 7, 8 and 9.
    m: Vec<OpMessage>,
}

fn fixture() -> Result<Fixture, StoreError> {
    let store = Store::open_in_memory()?;
    let account = store.insert_account(&account())?;
    let inbox = store.upsert_folder(&folder(account, "INBOX"))?;
    let x = store.upsert_folder(&folder(account, "X"))?;
    let y = store.upsert_folder(&folder(account, "Y"))?;
    let mut m = Vec::new();
    for uid in [7, 8, 9] {
        let message_id = store.upsert_message_header(&header(inbox, uid))?;
        m.push(OpMessage { message_id, uid });
    }
    Ok(Fixture {
        store,
        account,
        inbox,
        x,
        y,
        m,
    })
}

impl Fixture {
    fn move_to(
        &self,
        dest: FolderId,
        messages: &[OpMessage],
    ) -> Result<OpId, Box<dyn std::error::Error>> {
        Ok(self
            .store
            .queue_op(
                self.account,
                OpKind::Move,
                self.inbox,
                Some(dest),
                messages,
                100,
            )?
            .ok_or("queued")?)
    }

    /// The UIDs Inbox lists.
    fn shown(&self) -> Result<Vec<u32>, StoreError> {
        let mut uids: Vec<u32> = self
            .store
            .list_messages(self.inbox, 100, 0)?
            .iter()
            .map(|h| h.details.uid)
            .collect();
        uids.sort_unstable();
        Ok(uids)
    }
}

#[test]
fn deleting_the_destination_shows_the_message_again_and_reports_the_move() -> R {
    let f = fixture()?;
    f.move_to(f.x, &[f.m[0]])?;
    assert_eq!(f.shown()?, [8, 9]);

    let dropped = f.store.delete_folder_reporting(f.x)?.ok_or("folder")?;
    assert_eq!(
        dropped,
        [DroppedOp {
            kind: OpKind::Move,
            folder_id: f.inbox,
            message_ids: vec![f.m[0].message_id],
            step: 0,
            dest_kept: false,
        }]
    );
    assert!(!dropped[0].half_done());
    assert_eq!(f.shown()?, [7, 8, 9]);
    assert_eq!(f.store.count_pending_ops(f.account)?, 0);
    assert!(f.store.get_folder(f.x)?.is_none());
    Ok(())
}

#[test]
fn delete_folder_undoes_the_move_too() -> R {
    let f = fixture()?;
    f.move_to(f.x, &[f.m[0]])?;
    assert!(f.store.delete_folder(f.x)?);
    assert_eq!(f.shown()?, [7, 8, 9]);
    assert_eq!(f.store.count_pending_ops(f.account)?, 0);
    Ok(())
}

#[test]
fn a_folder_gone_from_the_list_undoes_the_moves_into_it() -> R {
    let f = fixture()?;
    f.move_to(f.x, &[f.m[0]])?;
    let rows = [folder(f.account, "INBOX"), folder(f.account, "Y")];
    let (ids, dropped) = f.store.apply_folder_list(&[], &rows, &[f.x], &[])?;
    assert_eq!(ids, [f.inbox, f.y]);
    assert_eq!(
        dropped,
        [DroppedOp {
            kind: OpKind::Move,
            folder_id: f.inbox,
            message_ids: vec![f.m[0].message_id],
            step: 0,
            dest_kept: false,
        }]
    );
    assert_eq!(f.shown()?, [7, 8, 9]);
    assert_eq!(f.store.count_pending_ops(f.account)?, 0);
    Ok(())
}

#[test]
fn several_removed_folders_in_one_list_drop_each_move_once() -> R {
    let f = fixture()?;
    // Inbox -> X, Inbox -> Y, and a message of X moved into Y.
    let in_x = f.store.upsert_message_header(&header(f.x, 3))?;
    f.move_to(f.x, &[f.m[0]])?;
    f.move_to(f.y, &[f.m[1]])?;
    f.store.queue_op(
        f.account,
        OpKind::Move,
        f.x,
        Some(f.y),
        &[OpMessage {
            message_id: in_x,
            uid: 3,
        }],
        100,
    )?;
    let rows = [folder(f.account, "INBOX")];
    let (_, dropped) = f.store.apply_folder_list(&[], &rows, &[f.x, f.y], &[])?;
    // X's own message went with X: its move into Y is not reported.
    let ids: Vec<_> = dropped.iter().map(|d| d.message_ids.clone()).collect();
    assert_eq!(ids, [vec![f.m[0].message_id], vec![f.m[1].message_id]]);
    assert_eq!(f.shown()?, [7, 8, 9]);
    assert_eq!(f.store.count_pending_ops(f.account)?, 0);
    Ok(())
}

#[test]
fn a_move_out_of_a_folder_removed_after_its_destination_is_not_reported() -> R {
    let f = fixture()?;
    // A message of X moved into Y; Y is removed first, then X.
    let in_x = f.store.upsert_message_header(&header(f.x, 3))?;
    f.store.queue_op(
        f.account,
        OpKind::Move,
        f.x,
        Some(f.y),
        &[OpMessage {
            message_id: in_x,
            uid: 3,
        }],
        100,
    )?;
    let rows = [folder(f.account, "INBOX")];
    let (_, dropped) = f.store.apply_folder_list(&[], &rows, &[f.y, f.x], &[])?;
    assert_eq!(dropped, []);
    assert_eq!(f.store.count_pending_ops(f.account)?, 0);
    Ok(())
}

#[test]
fn only_the_rows_still_there_are_shown_and_listed() -> R {
    let f = fixture()?;
    f.move_to(f.x, &[f.m[0], f.m[1]])?;
    // A sync meanwhile saw UID 8 expunged on the server.
    f.store.apply_remote_changes(f.inbox, &[8], &[])?;
    let dropped = f.store.delete_folder_reporting(f.x)?.ok_or("folder")?;
    assert_eq!(dropped.len(), 1);
    assert_eq!(dropped[0].message_ids, [f.m[0].message_id]);
    assert_eq!(f.shown()?, [7, 9]);
    Ok(())
}

#[test]
fn a_move_that_copied_queues_an_undelete_whatever_step_it_saved() -> R {
    // Step 1 too (#1567 review): the `\Deleted` STORE may have reached the
    // server with its OK lost, which leaves the op at step 1.
    for step in [1, 2] {
        let f = fixture()?;
        let op = f.move_to(f.x, &[f.m[0]])?;
        f.store.set_op_step(op, step)?;
        let dropped = f.store.delete_folder_reporting(f.x)?.ok_or("folder")?;
        assert_eq!(dropped.len(), 1, "step {step}");
        assert_eq!(dropped[0].step, step, "step {step}");
        let ops = f.store.pending_ops(f.account)?;
        assert_eq!(ops.len(), 1, "step {step}");
        assert_eq!(ops[0].kind, OpKind::Undelete, "step {step}");
        assert_eq!(ops[0].folder_id, f.inbox, "step {step}");
        assert_eq!(ops[0].dest_folder_id, None, "step {step}");
        assert_eq!(ops[0].step, 0, "step {step}");
        assert_eq!(ops[0].messages, [f.m[0]], "step {step}");
        assert_eq!(f.shown()?, [7, 8, 9], "step {step}");
    }
    Ok(())
}

#[test]
fn the_undelete_holds_only_the_rows_still_there() -> R {
    let f = fixture()?;
    let op = f.move_to(f.x, &[f.m[0], f.m[1]])?;
    f.store.set_op_step(op, 2)?;
    f.store.apply_remote_changes(f.inbox, &[8], &[])?;
    f.store.delete_folder_reporting(f.x)?.ok_or("folder")?;
    let ops = f.store.pending_ops(f.account)?;
    assert_eq!(ops.len(), 1);
    assert_eq!(ops[0].messages, [f.m[0]]);
    Ok(())
}

#[test]
fn a_flagged_move_with_no_row_left_queues_no_undelete() -> R {
    let f = fixture()?;
    let op = f.move_to(f.x, &[f.m[0]])?;
    f.store.set_op_step(op, 2)?;
    f.store.apply_remote_changes(f.inbox, &[7], &[])?;
    let dropped = f.store.delete_folder_reporting(f.x)?.ok_or("folder")?;
    assert_eq!(dropped.len(), 1);
    assert!(dropped[0].message_ids.is_empty());
    assert_eq!(f.store.count_pending_ops(f.account)?, 0);
    Ok(())
}

#[test]
fn undo_never_cancels_the_undelete() -> R {
    let f = fixture()?;
    let op = f.move_to(f.x, &[f.m[0]])?;
    f.store.set_op_step(op, 2)?;
    f.store.delete_folder_reporting(f.x)?.ok_or("folder")?;
    assert_eq!(f.store.cancel_queued(f.m[0].message_id)?, None);
    let ops = f.store.pending_ops(f.account)?;
    assert_eq!(ops.len(), 1);
    assert_eq!(ops[0].kind, OpKind::Undelete);
    Ok(())
}

#[test]
fn the_undelete_goes_with_its_folder_when_that_is_removed_too() -> R {
    let f = fixture()?;
    let op = f.move_to(f.x, &[f.m[0]])?;
    f.store.set_op_step(op, 2)?;
    let (_, dropped) = f.store.apply_folder_list(&[], &[], &[f.x, f.inbox], &[])?;
    // Its own folder went too: nothing left to show, so nothing reported.
    assert_eq!(dropped, []);
    assert_eq!(f.store.count_pending_ops(f.account)?, 0);
    Ok(())
}

#[test]
fn other_actions_on_the_folders_own_messages_go_with_it_unreported() -> R {
    let f = fixture()?;
    let in_x = f.store.upsert_message_header(&header(f.x, 3))?;
    f.store.queue_op(
        f.account,
        OpKind::MarkRead,
        f.x,
        None,
        &[OpMessage {
            message_id: in_x,
            uid: 3,
        }],
        100,
    )?;
    let dropped = f.store.delete_folder_reporting(f.x)?.ok_or("folder")?;
    assert!(dropped.is_empty());
    assert_eq!(f.store.count_pending_ops(f.account)?, 0);
    Ok(())
}

#[test]
fn a_move_into_another_folder_is_untouched() -> R {
    let f = fixture()?;
    f.move_to(f.y, &[f.m[0]])?;
    let dropped = f.store.delete_folder_reporting(f.x)?.ok_or("folder")?;
    assert!(dropped.is_empty());
    let ops = f.store.pending_ops(f.account)?;
    assert_eq!(ops.len(), 1);
    assert_eq!(ops[0].dest_folder_id, Some(f.y));
    assert_eq!(f.shown()?, [8, 9]);
    Ok(())
}

#[test]
fn a_folder_that_is_not_there_changes_nothing() -> R {
    let f = fixture()?;
    f.move_to(f.x, &[f.m[0]])?;
    assert!(f.store.delete_folder(f.x)?);
    f.move_to(f.y, &[f.m[1]])?;
    assert_eq!(f.store.delete_folder_reporting(f.x)?, None);
    assert_eq!(f.store.count_pending_ops(f.account)?, 1);
    assert_eq!(f.shown()?, [7, 9]);
    Ok(())
}

/// `apply_folder_list` marking `id` not selectable, as `save_folder_list`
/// does for a stored name holding a NUL (#2480).
fn mark(f: &Fixture, id: FolderId) -> Result<Vec<DroppedOp>, StoreError> {
    let rows = [folder(f.account, "INBOX"), folder(f.account, "Y")];
    let (_, dropped) = f.store.apply_folder_list(&[], &rows, &[], &[id])?;
    Ok(dropped)
}

#[test]
fn a_folder_marked_not_selectable_undoes_the_moves_into_it() -> R {
    // #2513: the moves fail at every replay otherwise, with their messages
    // hidden in the source folder.
    let f = fixture()?;
    f.move_to(f.x, &[f.m[0]])?;
    f.move_to(f.x, &[f.m[1]])?;
    f.move_to(f.y, &[f.m[2]])?;
    assert_eq!(f.shown()?, Vec::<u32>::new());
    let dropped = mark(&f, f.x)?;
    // Oldest first, as for a removed folder; the move into Y stays.
    assert_eq!(
        dropped,
        [
            DroppedOp {
                kind: OpKind::Move,
                folder_id: f.inbox,
                message_ids: vec![f.m[0].message_id],
                step: 0,
                dest_kept: true,
            },
            DroppedOp {
                kind: OpKind::Move,
                folder_id: f.inbox,
                message_ids: vec![f.m[1].message_id],
                step: 0,
                dest_kept: true,
            },
        ]
    );
    assert_eq!(f.shown()?, [7, 8]);
    assert_eq!(f.store.count_pending_ops(f.account)?, 1);
    // Kept, not removed.
    assert!(!f.store.get_folder(f.x)?.ok_or("kept")?.details.selectable);
    // A second list with it already unselectable drops and reports nothing.
    assert_eq!(mark(&f, f.x)?, []);
    assert_eq!(f.store.count_pending_ops(f.account)?, 1);
    Ok(())
}

#[test]
fn marking_a_folder_leaves_a_move_that_had_copied_to_finish() -> R {
    // #2513 review: the folder is kept, so the copy made at step 1 is in it
    // still; undoing the move would leave the message in both places.
    for step in [1, 2] {
        let f = fixture()?;
        let op = f.move_to(f.x, &[f.m[0]])?;
        f.store.set_op_step(op, step)?;
        f.move_to(f.x, &[f.m[1]])?;
        let dropped = mark(&f, f.x)?;
        // Only the move that hadn't copied is undone.
        assert_eq!(dropped.len(), 1, "step {step}");
        assert_eq!(dropped[0].step, 0, "step {step}");
        assert_eq!(dropped[0].message_ids, [f.m[1].message_id], "step {step}");
        let ops = f.store.pending_ops(f.account)?;
        assert_eq!(ops.len(), 1, "step {step}");
        assert_eq!(ops[0].kind, OpKind::Move, "step {step}");
        assert_eq!(ops[0].step, step, "step {step}");
        assert_eq!(ops[0].messages, [f.m[0]], "step {step}");
        assert_eq!(f.shown()?, [8, 9], "step {step}");
    }
    Ok(())
}

#[test]
fn a_move_out_of_a_folder_marked_not_selectable_stays() -> R {
    let f = fixture()?;
    // A message of X, moved into Y; X is only unselectable, not gone.
    let in_x = f.store.upsert_message_header(&header(f.x, 3))?;
    f.store.queue_op(
        f.account,
        OpKind::Move,
        f.x,
        Some(f.y),
        &[OpMessage {
            message_id: in_x,
            uid: 3,
        }],
        100,
    )?;
    assert_eq!(mark(&f, f.x)?, []);
    assert_eq!(f.store.count_pending_ops(f.account)?, 1);
    Ok(())
}

#[test]
fn a_folder_the_server_flags_noselect_undoes_the_moves_into_it() -> R {
    // #2513, same root cause: a row saved with `selectable: false`.
    let f = fixture()?;
    f.move_to(f.x, &[f.m[0]])?;
    let noselect = NewFolder {
        selectable: false,
        ..folder(f.account, "X")
    };
    let rows = [folder(f.account, "INBOX"), noselect.clone()];
    let (_, dropped) = f.store.apply_folder_list(&[], &rows, &[], &[])?;
    assert_eq!(dropped.len(), 1);
    assert_eq!(f.shown()?, [7, 8, 9]);
    assert_eq!(f.store.count_pending_ops(f.account)?, 0);
    // Listed `\Noselect` again: nothing more to drop.
    let (_, dropped) = f.store.apply_folder_list(&[], &rows, &[], &[])?;
    assert_eq!(dropped, []);
    // A folder first seen as `\Noselect` has no moves to drop.
    let new = NewFolder {
        selectable: false,
        ..folder(f.account, "Fresh")
    };
    let (_, dropped) = f.store.apply_folder_list(&[], &[new], &[], &[])?;
    assert_eq!(dropped, []);
    Ok(())
}
