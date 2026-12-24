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
