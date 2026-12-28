//! A move, delete or expunge of the draft's old copy queued while its APPEND
//! runs (#1476, #2229): the upload's held branch. The copy just added and
//! the leftovers of earlier tries go, the old copy is left to the op, and
//! the floor is cleared only when the new copy was known and went.

use super::*;
use crate::actions::Action;
use mailcrane_testkit::Hold;

/// Long enough for any back-off after a failed try.
const STEP: i64 = 100_000;

fn act_at(store: &Store, message: MessageId, action: Action, now: i64) {
    crate::actions::apply_undoable_action(
        store,
        &[message],
        action,
        now,
        now + 6,
        &Events::default(),
    )
    .expect("applied");
}

fn edit(store: &Store, account: AccountId, id: DraftId, body: &str, now: i64) {
    let mut fields = store.get_draft(id).expect("read").expect("kept").fields;
    fields.body = body.into();
    save_draft(store, account, Some(id), &fields, now).expect("saved");
}

/// Uploads through `slow`, whose APPEND waits on `hold`: while it waits,
/// `action` is queued on the draft's copy and, with `edited`, the draft is
/// edited again; then the APPEND goes on.
#[allow(clippy::too_many_arguments)]
async fn upload_queuing_during_the_append(
    slow: &FakeImap,
    hold: &Hold,
    store: &Store,
    account: AccountId,
    message: MessageId,
    id: DraftId,
    action: Action,
    edited: Option<&str>,
    now: i64,
) {
    let uploading = upload(slow, store, account, now);
    let queuing = async {
        tokio::time::timeout(Duration::from_secs(30), hold.reached())
            .await
            .expect("the server reached the APPEND");
        act_at(store, message, action, now + 1);
        if let Some(body) = edited {
            edit(store, account, id, body, now + 2);
        }
        hold.release();
    };
    let (_, ()) = tokio::join!(uploading, queuing);
}

fn holding_the_append(hold: &Hold) -> Fault {
    Fault::HoldOnce {
        text: "APPEND".into(),
        hold: hold.clone(),
    }
}

fn the_action(store: &Store, account: AccountId, case: &str) -> Action {
    match case {
        "move" => {
            let inbox = store
                .list_folders(account)
                .expect("folders")
                .into_iter()
                .find(|f| f.details.remote_name == "INBOX")
                .expect("inbox");
            Action::Move { to: inbox.id }
        }
        // Trash or, with no Trash, an expunge: both are a delete.
        _ => Action::Delete,
    }
}

/// Test 1: with a move to Trash, an expunge, or a move to another folder
/// queued while the APPEND runs, Drafts ends with the old copy only: the new
/// copy and the leftovers of two earlier lost tries are flagged `\Deleted`
/// and expunged. The op is still queued, and the draft stays held and dirty,
/// an edit made while held included (#1638).
#[tokio::test]
async fn an_op_queued_during_the_append_leaves_only_the_old_copy() {
    for (case, lost, edited) in [
        ("trash", 0, false),
        ("expunge", 2, false),
        ("move", 0, true),
        ("trash", 2, true),
    ] {
        let label = format!("{case}, {lost} lost, edited {edited}");
        let (imap, store, account, message, id) = opened_from_drafts(case != "expunge").await;
        let old_uid = store
            .get_draft(id)
            .expect("read")
            .expect("kept")
            .server_uid
            .expect("opened from its copy");
        let mut now = NOW;
        for n in 0..lost {
            now += STEP;
            edit(&store, account, id, &format!("Lost try {n}"), now);
            upload_losing_the_append_ok(&imap, &store, account, now).await;
        }
        assert_eq!(
            live_drafts(&imap).await.len(),
            1 + lost,
            "{label}: the earlier tries left copies"
        );
        now += STEP;
        edit(&store, account, id, "Edited here", now);
        let hold = Hold::new();
        let slow = flaky(&imap, &[holding_the_append(&hold)]).await;
        let action = the_action(&store, account, case);
        let body = if edited {
            "Edited while held"
        } else {
            "Edited here"
        };
        upload_queuing_during_the_append(
            &slow,
            &hold,
            &store,
            account,
            message,
            id,
            action,
            edited.then_some(body),
            now,
        )
        .await;

        let in_drafts = imap.mailbox().messages("Drafts").await;
        let uids: Vec<u32> = in_drafts.iter().map(|m| m.uid).collect();
        assert_eq!(uids, vec![old_uid], "{label}: only the old copy is left");
        assert!(
            String::from_utf8_lossy(&in_drafts[0].raw).contains("From another device"),
            "{label}"
        );
        assert!(
            !in_drafts[0].flags.iter().any(|f| f == "\\Deleted"),
            "{label}: the old copy is left to the op"
        );
        assert_eq!(
            store.count_pending_ops(account).expect("count"),
            1,
            "{label}: the op is still queued"
        );
        assert!(
            store.held_drafts(account).expect("held").contains(&id),
            "{label}: the draft is held"
        );
        let draft = store.get_draft(id).expect("read").expect("kept");
        assert!(draft.dirty, "{label}: the draft is still to upload");
        assert_eq!(draft.fields.body, body, "{label}");
        assert_eq!(draft.server_uid, Some(old_uid), "{label}");
    }
}

/// Test 2: with UIDPLUS the new copy's UID is known and it went, so no try
/// is left unfinished and the floor is cleared (#2205 review). Undoing the
/// op then uploads once, replacing the old copy, with no conflict draft.
#[tokio::test]
async fn with_uidplus_the_floor_is_cleared_and_an_undo_uploads_once() {
    let (imap, store, account, message, id) = opened_from_drafts(true).await;
    edit(&store, account, id, "Edited here", NOW + 1);
    let hold = Hold::new();
    let slow = flaky(&imap, &[holding_the_append(&hold)]).await;
    upload_queuing_during_the_append(
        &slow,
        &hold,
        &store,
        account,
        message,
        id,
        Action::Delete,
        None,
        NOW + 3,
    )
    .await;
    assert_eq!(imap.mailbox().messages("Drafts").await.len(), 1);
    assert!(store.held_drafts(account).expect("held").contains(&id));
    assert_eq!(
        store.draft_upload_floor(id).expect("read"),
        None,
        "the new copy is known and gone: nothing is left unfinished"
    );

    assert!(crate::actions::undo(&store, message, &Events::default()).expect("undo"));
    let report = upload(&imap, &store, account, NOW + 10).await;
    assert_eq!((report.uploaded, report.conflicts), (1, 0));
    let live = copies_in(&imap, "Drafts").await;
    assert_eq!(live.len(), 1, "{live:?}");
    assert!(live[0].contains("Edited here"), "{live:?}");
    assert!(copies_in(&imap, "Trash").await.is_empty());
    let drafts = store.list_drafts(account).expect("list");
    assert_eq!(drafts.len(), 1, "no conflict draft");
    assert!(!drafts[0].is_conflict);
    assert!(!drafts[0].dirty);
    let again = upload(&imap, &store, account, NOW + 20).await;
    assert_eq!(again.uploaded, 0, "uploaded once");
}

/// Test 3: without UIDPLUS, and with no answer to the search for the copy
/// just added, the new copy's UID is unknown: it stays, and so does the
/// floor, its only record (#2484). Once the op is undone, the next upload
/// finds that copy as a leftover and adopts it: no APPEND, no conflict.
#[tokio::test]
async fn with_the_new_uid_unknown_the_floor_stays_for_the_next_upload() {
    let (imap, store, account, message, id) = opened_from_drafts(true).await;
    edit(&store, account, id, "Edited here", NOW + 1);
    let hold = Hold::new();
    let slow = FakeImap::builder()
        .mailbox(imap.mailbox().clone())
        .user(USER, PASSWORD)
        .special_use("Drafts", "\\Drafts")
        .quirk(Quirk::NoUidplus)
        .fault(holding_the_append(&hold))
        .fault(Fault::SearchWithoutAnswerAfterAppend {
            text: "Message-ID".into(),
            times: usize::MAX,
        })
        .start()
        .await
        .expect("starts");
    upload_queuing_during_the_append(
        &slow,
        &hold,
        &store,
        account,
        message,
        id,
        Action::Delete,
        None,
        NOW + 3,
    )
    .await;
    let live = copies_in(&imap, "Drafts").await;
    assert_eq!(live.len(), 2, "the new copy can't be told: {live:?}");
    assert!(store.held_drafts(account).expect("held").contains(&id));
    assert_eq!(store.count_pending_ops(account).expect("count"), 1);
    assert!(
        store.draft_upload_floor(id).expect("read").is_some(),
        "the floor is the new copy's only record"
    );

    assert!(crate::actions::undo(&store, message, &Events::default()).expect("undo"));
    let retry = fake_sharing(&imap, &[Quirk::NoUidplus]).await;
    let report = upload(&retry, &store, account, NOW + 10).await;
    assert_eq!((report.uploaded, report.conflicts), (1, 0));
    assert!(
        !retry
            .received_commands()
            .await
            .iter()
            .any(|c| c.to_ascii_uppercase().contains("APPEND")),
        "the leftover was adopted, not appended again"
    );
    let live = copies_in(&imap, "Drafts").await;
    assert_eq!(live.len(), 1, "{live:?}");
    assert!(live[0].contains("Edited here"), "{live:?}");
    let drafts = store.list_drafts(account).expect("list");
    assert_eq!(drafts.len(), 1, "no conflict draft");
    assert!(!drafts[0].dirty);
}

/// The same with an earlier try's copy the server answers `BODY[] NIL` for
/// (#2476 review): that copy can't be checked, so it is neither deleted nor
/// taken as another client's; it goes to the leftovers with the floor, and
/// once readable and the op undone, it goes and the draft uploads once,
/// with no conflict draft.
#[tokio::test]
async fn a_leftover_answered_without_its_body_goes_to_the_leftovers_while_held() {
    let (imap, store, account, message, id) = opened_from_drafts(true).await;
    edit(&store, account, id, "Lost try", NOW + 1);
    upload_losing_the_append_ok(&imap, &store, account, NOW + 1).await;
    let unread = live_drafts(&imap)
        .await
        .into_iter()
        .map(|(uid, _)| uid)
        .max()
        .expect("the lost try's copy");
    imap.mailbox().set_nil_body("Drafts", unread, true).await;
    edit(&store, account, id, "Edited here", LATER);
    let hold = Hold::new();
    let slow = flaky(&imap, &[holding_the_append(&hold)]).await;
    upload_queuing_during_the_append(
        &slow,
        &hold,
        &store,
        account,
        message,
        id,
        Action::Delete,
        None,
        LATER,
    )
    .await;
    let live = copies_in(&imap, "Drafts").await;
    assert_eq!(live.len(), 2, "the old copy and the unread one: {live:?}");
    assert!(live.iter().any(|t| t.contains("From another device")));
    assert_eq!(store.draft_upload_floor(id).expect("read"), None);
    assert_eq!(
        store.draft_upload_leftovers(account).expect("read").len(),
        1,
        "kept for the next pass"
    );
    assert!(store.held_drafts(account).expect("held").contains(&id));

    imap.mailbox().set_nil_body("Drafts", unread, false).await;
    assert!(crate::actions::undo(&store, message, &Events::default()).expect("undo"));
    let report = upload(&imap, &store, account, LATER + STEP).await;
    assert_eq!((report.uploaded, report.conflicts), (1, 0));
    let live = copies_in(&imap, "Drafts").await;
    assert_eq!(live.len(), 1, "{live:?}");
    assert!(live[0].contains("Edited here"), "{live:?}");
    assert_eq!(store.list_drafts(account).expect("list").len(), 1);
    assert!(store
        .draft_upload_leftovers(account)
        .expect("read")
        .is_empty());
}
