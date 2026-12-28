//! A server that stores another encoding of what it was sent (#2515): a copy
//! whose UID was never told is taken as ours when it decodes to what an
//! upload sent, never when it says something else.

use super::*;

/// A server on `imap`'s mailbox without UIDPLUS that stores the body decoded
/// (`8bit`) and gets no answer to the search for the copy it just stored.
async fn rewriting_and_silent(imap: &FakeImap) -> FakeImap {
    FakeImap::builder()
        .mailbox(imap.mailbox().clone())
        .user(USER, PASSWORD)
        .special_use("Drafts", "\\Drafts")
        .quirk(Quirk::NoUidplus)
        .quirk(Quirk::RewriteBodyOnAppend)
        .fault(Fault::SearchWithoutAnswerAfterAppend {
            text: "Message-ID".into(),
            times: usize::MAX,
        })
        .start()
        .await
        .expect("starts")
}

fn typed(body: &str) -> DraftFields {
    DraftFields {
        subject: "Plans".into(),
        ..fields(body)
    }
}

/// The first version uploaded through [`rewriting_and_silent`]: stored,
/// rewritten, its UID unknown; then an edit waits for the next upload.
async fn stored_rewritten_then_edited(
    imap: &FakeImap,
    store: &Store,
    account: AccountId,
) -> DraftId {
    let id = save_draft(store, account, None, &typed("Café one"), NOW).expect("saved");
    let lost = rewriting_and_silent(imap).await;
    let report = upload(&lost, store, account, NOW).await;
    assert_eq!((report.uploaded, report.remaining), (1, 0));
    assert_eq!(
        store.get_draft(id).expect("read").expect("kept").server_uid,
        None
    );
    let live = live_drafts(imap).await;
    assert_eq!(live.len(), 1, "{live:?}");
    assert!(
        live[0].1.contains("8bit"),
        "the server rewrote it: {live:?}"
    );
    save_draft(store, account, Some(id), &typed("Café two"), NOW + 1).expect("saved");
    id
}

/// Another client's copy under the draft's Message-ID, saying `body`.
async fn append_copy(imap: &FakeImap, store: &Store, id: DraftId, body: &str) {
    let draft = store.get_draft(id).expect("read").expect("kept");
    let theirs = format!(
        "From: alice@example.org\r\nTo: Bob <bob@example.net>\r\nSubject: Plans\r\nMessage-ID: <{}>\r\n\r\n{body}\r\n",
        draft.message_id_header
    );
    imap.mailbox()
        .append("Drafts", theirs.into_bytes(), vec!["\\Draft".into()])
        .await
        .expect("appended");
}

#[tokio::test]
async fn our_rewritten_copy_is_replaced_without_a_conflict() {
    let imap = fake(&[], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let id = stored_rewritten_then_edited(&imap, &store, account).await;

    let retry = fake_sharing(&imap, &[Quirk::NoUidplus]).await;
    let report = upload(&retry, &store, account, LATER).await;
    assert_eq!((report.uploaded, report.conflicts), (1, 0));
    let live = live_drafts(&imap).await;
    assert_eq!(live.len(), 1, "{live:?}");
    assert!(live[0].1.contains("Caf=C3=A9 two"), "{live:?}");
    assert_eq!(store.list_drafts(account).expect("list").len(), 1);
    let draft = store.get_draft(id).expect("read").expect("kept");
    assert_eq!(draft.server_uid, Some(live[0].0));
}

#[tokio::test]
async fn another_clients_copy_with_other_content_stays_a_conflict() {
    let imap = fake(&[], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let id = stored_rewritten_then_edited(&imap, &store, account).await;
    append_copy(&imap, &store, id, "Theirs").await;
    append_copy(&imap, &store, id, "Theirs again").await;

    let retry = fake_sharing(&imap, &[Quirk::NoUidplus]).await;
    let report = upload(&retry, &store, account, LATER).await;
    assert_eq!((report.uploaded, report.conflicts), (1, 2));
    let live = live_drafts(&imap).await;
    assert_eq!(live.len(), 3, "ours replaced, theirs kept: {live:?}");
    assert!(live.iter().filter(|(_, t)| t.contains("Theirs")).count() == 2);
    assert!(!live.iter().any(|(_, t)| t.contains("8bit")), "ours went");
}

#[tokio::test]
async fn a_copy_saying_what_we_sent_is_ours_whoever_wrote_it() {
    let imap = fake(&[], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let id = stored_rewritten_then_edited(&imap, &store, account).await;
    // Same recipients, subject and body as the first upload, other bytes.
    append_copy(&imap, &store, id, "Café one\r\n\r\n").await;

    let retry = fake_sharing(&imap, &[Quirk::NoUidplus]).await;
    let report = upload(&retry, &store, account, LATER).await;
    assert_eq!((report.uploaded, report.conflicts), (1, 0));
    assert_eq!(live_drafts(&imap).await.len(), 1);
}

#[tokio::test]
async fn a_void_floor_keeps_the_rewritten_copy() {
    let imap = fake(&[], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    stored_rewritten_then_edited(&imap, &store, account).await;
    imap.mailbox().set_uidvalidity(7);

    let retry = fake_sharing(&imap, &[Quirk::NoUidplus]).await;
    let report = upload(&retry, &store, account, LATER).await;
    assert_eq!((report.uploaded, report.conflicts), (1, 1));
    assert_eq!(live_drafts(&imap).await.len(), 2, "nothing deleted");
}

/// The old copy of a draft a queued delete holds, its UID unknown, may look
/// like a rewritten copy of ours: it is left to the op, never deleted by the
/// upload (#2799 review). It came in as a conflict before #2515.
#[tokio::test]
async fn a_copy_a_queued_delete_holds_is_not_deleted_as_a_rewritten_one() {
    let imap = fake(&[], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let id = stored_rewritten_then_edited(&imap, &store, account).await;
    let drafts_id = drafts_folder(&store, account)
        .expect("read")
        .expect("has drafts");
    let mut session = connect(&imap).await;
    {
        let listener = Events::default();
        let mut syncer = FolderSyncer::new(
            &store,
            &mut session,
            &listener,
            account,
            SyncConfig::default(),
        );
        syncer.sync_folder(drafts_id).await.expect("sync");
    }
    session.logout().await;
    let message = store.list_messages(drafts_id, 10, 0).expect("list")[0].id;
    act(&store, message, crate::actions::Action::Delete);
    assert_eq!(
        store.held_drafts(account).expect("held"),
        vec![id],
        "the delete holds the draft's copy"
    );

    // The delete was queued while an upload of the draft ran, which had
    // listed it as free: `upload_one` meets it held.
    let retry = fake_sharing(&imap, &[Quirk::NoUidplus]).await;
    let draft = store.get_draft(id).expect("read").expect("kept");
    let bytes = message_bytes(&store, &draft, LATER).expect("built");
    let mut session = connect(&retry).await;
    upload_one(
        &store,
        &mut session,
        &draft,
        &bytes,
        drafts_id,
        "Drafts",
        LATER,
    )
    .await
    .expect("uploaded");
    session.logout().await;
    let live = live_drafts(&imap).await;
    assert!(
        live.iter().any(|(_, text)| text.contains("8bit")),
        "the copy the delete holds is still there: {live:?}"
    );
}

/// A lost APPEND OK after an earlier copy with a known UID (#2205): the copy
/// the server rewrote is ours too, not a conflict (#2799 review).
#[tokio::test]
async fn a_rewritten_copy_after_a_known_one_is_ours() {
    let imap = fake(&[Quirk::RewriteBodyOnAppend], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let id = save_draft(&store, account, None, &typed("Café one"), NOW).expect("saved");
    assert_eq!(upload(&imap, &store, account, NOW).await.uploaded, 1);
    assert!(store
        .get_draft(id)
        .expect("read")
        .expect("kept")
        .server_uid
        .is_some());
    save_draft(&store, account, Some(id), &typed("Café two"), NOW + 1).expect("saved");
    // The next APPEND is stored and rewritten, but its answer never comes.
    let lost = FakeImap::builder()
        .mailbox(imap.mailbox().clone())
        .user(USER, PASSWORD)
        .special_use("Drafts", "\\Drafts")
        .quirk(Quirk::RewriteBodyOnAppend)
        .fault(Fault::DropAfterCommandOnce("APPEND".into()))
        .start()
        .await
        .expect("starts");
    let report = upload(&lost, &store, account, NOW + 2).await;
    assert_eq!((report.uploaded, report.remaining), (0, 1));
    assert_eq!(live_drafts(&imap).await.len(), 2, "both stored");

    let retry = fake_sharing(&imap, &[Quirk::RewriteBodyOnAppend]).await;
    let report = upload(&retry, &store, account, LATER).await;
    assert_eq!((report.uploaded, report.conflicts), (1, 0));
    assert_eq!(store.list_drafts(account).expect("list").len(), 1);
    let live = live_drafts(&imap).await;
    assert_eq!(live.len(), 1, "{live:?}");
    assert!(live[0].1.contains("Café two"), "{live:?}");
}

/// A delete queued while the APPEND runs holds the draft's old copy by the
/// time the upload settles it: that copy is left to the op, as when the op
/// was queued before the upload (#2799 review).
#[tokio::test]
async fn a_delete_queued_during_the_append_keeps_the_old_copy_for_the_op() {
    let (imap, store, account, message, id) = opened_from_drafts(true).await;
    let mut fields = store.get_draft(id).expect("read").expect("kept").fields;
    fields.body = "Edited here".into();
    save_draft(&store, account, Some(id), &fields, NOW + 1).expect("saved");
    let hold = mailcrane_testkit::Hold::new();
    let slow = flaky(
        &imap,
        &[Fault::HoldOnce {
            text: "APPEND".into(),
            hold: hold.clone(),
        }],
    )
    .await;
    let uploading = upload(&slow, &store, account, NOW + 3);
    let deleting = async {
        tokio::time::timeout(std::time::Duration::from_secs(30), hold.reached())
            .await
            .expect("the server reached the APPEND");
        act(&store, message, crate::actions::Action::Delete);
        hold.release();
    };
    let (_, ()) = tokio::join!(uploading, deleting);

    let live = copies_in(&imap, "Drafts").await;
    assert!(
        live.iter().any(|t| t.contains("From another device")),
        "the old copy is still there for the delete: {live:?}"
    );
    replay_and_upload(&imap, &store, account, NOW + 10).await;
    assert!(copies_in(&imap, "Trash").await.len() == 1, "the op ran");
}

/// A server that stores the body decoded and loses the APPEND OK: the copy is
/// there, rewritten, and the draft's floor holds its digest (#2515).
async fn rewritten_and_lost(imap: &FakeImap, store: &Store, account: AccountId, body: &str) {
    let lost = FakeImap::builder()
        .mailbox(imap.mailbox().clone())
        .user(USER, PASSWORD)
        .special_use("Drafts", "\\Drafts")
        .quirk(Quirk::RewriteBodyOnAppend)
        .fault(Fault::DropAfterCommandOnce("APPEND".into()))
        .start()
        .await
        .expect("starts");
    let report = upload(&lost, store, account, NOW).await;
    assert_eq!((report.uploaded, report.remaining), (0, 1), "{body}");
    let live = live_drafts(imap).await;
    assert_eq!(live.len(), 1, "{live:?}");
    assert!(live[0].1.contains("8bit"), "rewritten: {live:?}");
}

/// #2823: an undone send's restored draft keeps the digest of the copy the
/// server rewrote, so its upload replaces that copy and keeps no conflict.
#[tokio::test]
async fn an_undone_send_keeps_the_digest_of_its_rewritten_copy() {
    let imap = fake(&[], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let fields = typed("Café one");
    let id = save_draft(&store, account, None, &fields, NOW).expect("saved");
    rewritten_and_lost(&imap, &store, account, "one").await;
    let compose = compose_of_fields(account, fields);
    let queued = crate::outbox::enqueue_from_draft(&store, &compose, Some(id), NOW + 10, NOW + 2)
        .expect("queued");
    delete_draft(&store, id, NOW + 2).expect("deleted");
    let left = store.draft_upload_leftovers(account).expect("read");
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].field_hashes.len(), 1, "the digest is kept");
    crate::outbox::undo_send(&store, queued, NOW + 3)
        .expect("undo")
        .expect("in time");

    let retry = fake_sharing(&imap, &[Quirk::RewriteBodyOnAppend]).await;
    let report = replay_and_upload(&retry, &store, account, LATER).await;
    assert_eq!((report.uploaded, report.conflicts), (1, 0));
    let live = live_drafts(&imap).await;
    assert_eq!(live.len(), 1, "the rewritten copy was replaced: {live:?}");
    assert_eq!(store.list_drafts(account).expect("list").len(), 1);
}

/// #2823: a draft deleted after a lost OK whose copy the server rewrote has
/// that copy deleted with its leftover; another client's copy with the same
/// Message-ID and other content stays.
#[tokio::test]
async fn a_deleted_drafts_rewritten_copy_goes_with_its_leftover() {
    let imap = fake(&[], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let id = save_draft(&store, account, None, &typed("Café one"), NOW).expect("saved");
    rewritten_and_lost(&imap, &store, account, "one").await;
    append_copy(&imap, &store, id, "Theirs").await;
    delete_draft(&store, id, NOW + 1).expect("deleted");

    let retry = fake_sharing(&imap, &[Quirk::RewriteBodyOnAppend]).await;
    replay_and_upload(&retry, &store, account, LATER).await;
    let live = live_drafts(&imap).await;
    assert_eq!(live.len(), 1, "{live:?}");
    assert!(live[0].1.contains("Theirs"), "only ours went: {live:?}");
    assert!(store
        .draft_upload_leftovers(account)
        .expect("read")
        .is_empty());
}

/// #2881 review: a leftover of a draft whose copy a queued delete holds
/// takes no rewritten copy as its own, as `upload_one` doesn't (#2799
/// review): the copy is the delete's, so it stays for the op.
#[tokio::test]
async fn a_held_drafts_leftover_keeps_the_rewritten_copy_for_the_op() {
    let imap = fake(&[], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let id = save_draft(&store, account, None, &typed("Café one"), NOW).expect("saved");
    let lost = rewriting_and_silent(&imap).await;
    let report = upload(&lost, &store, account, NOW).await;
    assert_eq!((report.uploaded, report.remaining), (1, 0));
    let drafts_id = drafts_folder(&store, account)
        .expect("read")
        .expect("has drafts");
    let mut session = connect(&imap).await;
    {
        let listener = Events::default();
        let mut syncer = FolderSyncer::new(
            &store,
            &mut session,
            &listener,
            account,
            SyncConfig::default(),
        );
        syncer.sync_folder(drafts_id).await.expect("sync");
    }
    session.logout().await;
    let message = store.list_messages(drafts_id, 10, 0).expect("list")[0].id;
    act(&store, message, crate::actions::Action::Delete);
    assert_eq!(store.held_drafts(account).expect("held"), vec![id]);
    // The held path left the draft's floor, digests and all, as a leftover.
    store.leave_draft_upload_leftovers(id).expect("left");
    let left = store.draft_upload_leftovers(account).expect("read");
    assert_eq!(left.len(), 1);
    assert!(!left[0].field_hashes.is_empty(), "the digest is kept");

    let retry = fake_sharing(&imap, &[Quirk::NoUidplus]).await;
    upload(&retry, &store, account, LATER).await;
    let live = live_drafts(&imap).await;
    assert!(
        live.iter().any(|(_, text)| text.contains("8bit")),
        "the copy the delete holds is still there: {live:?}"
    );
}
