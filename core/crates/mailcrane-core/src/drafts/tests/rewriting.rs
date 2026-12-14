//! A server that changes the bytes it stores on APPEND (#2227): the copy a
//! lost APPEND OK left is still known as this install's, and another
//! device's copy under the same Message-ID still isn't.

use super::*;

const REWRITE: Quirk = Quirk::RewriteOnAppend;

/// A server on `imap`'s mailbox that rewrites what APPEND stores, with
/// `faults` and `quirks` besides.
async fn rewriting(imap: &FakeImap, faults: &[Fault], quirks: &[Quirk]) -> FakeImap {
    let mut builder = FakeImap::builder()
        .mailbox(imap.mailbox().clone())
        .user(USER, PASSWORD)
        .special_use("Drafts", "\\Drafts")
        .quirk(REWRITE);
    for f in faults {
        builder = builder.fault(f.clone());
    }
    for q in quirks {
        builder = builder.quirk(*q);
    }
    builder.start().await.expect("starts")
}

/// [`upload_losing_the_append_ok`] on a rewriting server.
async fn lose_the_append_ok(
    imap: &FakeImap,
    store: &Store,
    account: AccountId,
    quirks: &[Quirk],
    now: i64,
) {
    let lost = rewriting(
        imap,
        &[Fault::DropAfterCommandOnce("APPEND".into())],
        quirks,
    )
    .await;
    let report = upload(&lost, store, account, now).await;
    assert_eq!(
        (report.uploaded, report.remaining),
        (0, 1),
        "the OK was lost"
    );
}

/// A subject the quirk folds again, and a body.
fn typed(body: &str) -> DraftFields {
    DraftFields {
        to: vec!["Bob <bob@example.net>".into()],
        subject: "Plans for Friday".into(),
        ..fields(body)
    }
}

/// Test A: an edited draft whose upload lost its OK leaves one copy, the
/// last version's, and no conflict draft.
#[tokio::test]
async fn a_lost_append_ok_of_an_edit_on_a_rewriting_server_leaves_one_copy() {
    for quirks in [vec![], vec![Quirk::NoUidplus]] {
        let imap = fake(&[&quirks[..], &[REWRITE]].concat(), true).await;
        let store = Store::open_in_memory().expect("store");
        let account = setup(&imap, &store).await;
        let id = save_draft(&store, account, None, &typed("Version one"), NOW).expect("saved");
        assert_eq!(upload(&imap, &store, account, NOW).await.uploaded, 1);
        save_draft(&store, account, Some(id), &typed("Version two"), NOW + 5).expect("saved");
        lose_the_append_ok(&imap, &store, account, &quirks, NOW + 5).await;
        assert_eq!(live_drafts(&imap).await.len(), 2, "old and lost");

        let report = upload(&imap, &store, account, LATER).await;
        assert_eq!((report.uploaded, report.conflicts), (1, 0), "{quirks:?}");
        let live = live_drafts(&imap).await;
        assert_eq!(live.len(), 1, "{quirks:?}: {live:?}");
        assert!(live[0].1.contains("Version two"));
        assert!(live[0].1.contains("X-Server-Seen"), "the server rewrote it");
        let drafts = store.list_drafts(account).expect("list");
        assert_eq!(drafts.len(), 1, "{quirks:?}: no conflict draft");
        assert_eq!(drafts[0].server_uid, Some(live[0].0), "{quirks:?}");
        assert!(!drafts[0].dirty);
    }
}

/// Test B: a draft never uploaded, deleted after a lost OK: the copy goes
/// at the next upload, and so does the leftover row.
#[tokio::test]
async fn a_draft_deleted_after_a_lost_append_ok_on_a_rewriting_server_leaves_no_copy() {
    let imap = fake(&[REWRITE], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let id = save_draft(&store, account, None, &typed("Mine"), NOW).expect("saved");
    lose_the_append_ok(&imap, &store, account, &[], NOW).await;
    assert_eq!(live_drafts(&imap).await.len(), 1, "the server stored it");
    delete_draft(&store, id, NOW + 1).expect("deleted");

    replay_and_upload(&imap, &store, account, LATER).await;
    let live = live_drafts(&imap).await;
    assert!(live.is_empty(), "{live:?}");
    assert!(store
        .draft_upload_leftovers(account)
        .expect("read")
        .is_empty());
}

/// Test B2: sent after a lost OK (the draft goes with the send): no copy is
/// left, uploaded before or not.
#[tokio::test]
async fn a_draft_sent_after_a_lost_append_ok_on_a_rewriting_server_leaves_no_copy() {
    for uploaded_first in [false, true] {
        let imap = fake(&[REWRITE], true).await;
        let store = Store::open_in_memory().expect("store");
        let account = setup(&imap, &store).await;
        let id = save_draft(&store, account, None, &typed("Sent"), NOW).expect("saved");
        let last = if uploaded_first {
            assert_eq!(upload(&imap, &store, account, NOW).await.uploaded, 1);
            let edited = typed("Sent, edited");
            save_draft(&store, account, Some(id), &edited, NOW + 1).expect("saved");
            edited
        } else {
            typed("Sent")
        };
        lose_the_append_ok(&imap, &store, account, &[], NOW + 1).await;
        let compose = compose_of_fields(account, last);
        crate::outbox::enqueue_from_draft(&store, &compose, Some(id), NOW + 10, NOW + 2)
            .expect("queued");
        delete_draft(&store, id, NOW + 2).expect("deleted");

        replay_and_upload(&imap, &store, account, LATER).await;
        let live = live_drafts(&imap).await;
        assert!(live.is_empty(), "{uploaded_first}: {live:?}");
        assert!(store
            .draft_upload_leftovers(account)
            .expect("read")
            .is_empty());
    }
}

/// Test B2, undone: the restored draft takes the leftover over and its
/// upload replaces it: one copy, no conflict draft.
#[tokio::test]
async fn an_undone_send_after_a_lost_append_ok_on_a_rewriting_server_leaves_one_copy() {
    for uploaded_first in [false, true] {
        let imap = fake(&[REWRITE], true).await;
        let store = Store::open_in_memory().expect("store");
        let account = setup(&imap, &store).await;
        let id = save_draft(&store, account, None, &typed("Undone"), NOW).expect("saved");
        let last = if uploaded_first {
            assert_eq!(upload(&imap, &store, account, NOW).await.uploaded, 1);
            let edited = typed("Undone, edited");
            save_draft(&store, account, Some(id), &edited, NOW + 1).expect("saved");
            edited
        } else {
            typed("Undone")
        };
        lose_the_append_ok(&imap, &store, account, &[], NOW + 1).await;
        let compose = compose_of_fields(account, last);
        let queued =
            crate::outbox::enqueue_from_draft(&store, &compose, Some(id), NOW + 10, NOW + 2)
                .expect("queued");
        delete_draft(&store, id, NOW + 2).expect("deleted");
        crate::outbox::undo_send(&store, queued, NOW + 3)
            .expect("undo")
            .expect("in time");

        let report = replay_and_upload(&imap, &store, account, LATER).await;
        assert_eq!(
            (report.uploaded, report.conflicts),
            (1, 0),
            "{uploaded_first}"
        );
        let live = live_drafts(&imap).await;
        assert_eq!(live.len(), 1, "{uploaded_first}: {live:?}");
        let drafts = store.list_drafts(account).expect("list");
        assert_eq!(drafts.len(), 1, "{uploaded_first}");
        assert_eq!(drafts[0].server_uid, Some(live[0].0), "{uploaded_first}");
    }
}

/// Another device's copy: the server's copy of ours, with `from` changed to
/// `to` (so every other byte, the server's own headers included, is the
/// same).
async fn append_changed(imap: &FakeImap, from: &str, to: &str) {
    let ours = live_drafts(imap)
        .await
        .into_iter()
        .rev()
        .find(|(_, text)| text.contains(from))
        .map(|(_, text)| text)
        .expect("our copy");
    imap.mailbox()
        .append(
            "Drafts",
            ours.replacen(from, to, 1).into_bytes(),
            vec!["\\Draft".into()],
        )
        .await
        .expect("appended");
}

/// Test C: on the rewriting server, a copy above the floor with the same
/// Message-ID but another subject or body is another device's: kept, and a
/// conflict draft; never adopted or deleted.
#[tokio::test]
async fn another_devices_copy_on_a_rewriting_server_stays_a_conflict() {
    for (from, to) in [("Version two", "Their body"), ("Friday", "Saturday")] {
        let imap = fake(&[REWRITE], true).await;
        let store = Store::open_in_memory().expect("store");
        let account = setup(&imap, &store).await;
        let id = save_draft(&store, account, None, &typed("Version one"), NOW).expect("saved");
        assert_eq!(upload(&imap, &store, account, NOW).await.uploaded, 1);
        save_draft(&store, account, Some(id), &typed("Version two"), NOW + 5).expect("saved");
        lose_the_append_ok(&imap, &store, account, &[], NOW + 5).await;
        append_changed(&imap, from, to).await;

        let report = upload(&imap, &store, account, LATER).await;
        assert_eq!((report.uploaded, report.conflicts), (1, 1), "{to}");
        let live = live_drafts(&imap).await;
        assert_eq!(live.len(), 2, "{to}: {live:?}");
        assert!(live.iter().any(|(_, t)| t.contains(to)), "{to}: kept");
        let draft = store.get_draft(id).expect("read").expect("kept");
        let mine: Vec<_> = live.iter().filter(|(_, t)| !t.contains(to)).collect();
        assert_eq!(mine.len(), 1, "{to}: one copy of ours");
        assert_eq!(draft.server_uid, Some(mine[0].0), "{to}");
        let drafts = store.list_drafts(account).expect("list");
        assert_eq!(drafts.iter().filter(|d| d.is_conflict).count(), 1, "{to}");
    }
}

/// Test C for a deleted draft: its leftover goes, the other device's copy
/// with another body stays.
#[tokio::test]
async fn another_devices_copy_on_a_rewriting_server_outlives_a_leftover() {
    let imap = fake(&[REWRITE], true).await;
    let store = Store::open_in_memory().expect("store");
    let account = setup(&imap, &store).await;
    let id = save_draft(&store, account, None, &typed("Mine"), NOW).expect("saved");
    lose_the_append_ok(&imap, &store, account, &[], NOW).await;
    append_changed(&imap, "Mine", "Theirs").await;
    delete_draft(&store, id, NOW + 1).expect("deleted");

    replay_and_upload(&imap, &store, account, LATER).await;
    let live = live_drafts(&imap).await;
    assert_eq!(live.len(), 1, "{live:?}");
    assert!(live[0].1.contains("Theirs"), "only our leftover goes");
}

fn fixture(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../../tests/fixtures/mime/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(path).expect("fixture")
}

const BASE: &str = "Date: Mon, 14 Dec 2026 09:00:00 +0000\r\n\
    From: Alice <alice@example.org>\r\n\
    To: Bob <bob@example.net>\r\n\
    Cc: Carol <carol@example.com>\r\n\
    Subject: Plans for Friday\r\n\
    Message-ID: <base2227@example.org>\r\n\
    MIME-Version: 1.0\r\n\
    Content-Type: multipart/alternative; boundary=\"=_mca_1\"\r\n\
    \r\n\
    --=_mca_1\r\nContent-Type: text/plain\r\n\r\nSee you.\r\n--=_mca_1--\r\n";

fn hash(raw: &str) -> Option<[u8; 32]> {
    upload_hash(raw.as_bytes())
}

/// Test D and the tricky inputs: what servers change when they store a copy
/// leaves the hash as it was.
#[test]
fn the_upload_hash_ignores_what_servers_change() {
    let ours = hash(BASE);
    assert!(ours.is_some());
    let same = [
        // Bare LF line ends, in the headers and the body.
        BASE.replace("\r\n", "\n"),
        // Headers added by the server (D).
        format!("Received: from a.example.net by b.example.net; Mon, 14 Dec 2026\r\n X\r\nX-Server-Seen: yes\r\n{BASE}"),
        // Date rewritten.
        BASE.replace("Mon, 14 Dec 2026 09:00:00 +0000", "Thu, 01 Jan 2026 00:00:00 +0000"),
        // Folded anew, with a tab.
        BASE.replace("Subject: Plans for Friday", "Subject: Plans\r\n\tfor\r\n Friday"),
        BASE.replace("Cc: Carol", "Cc:\r\n  Carol"),
        // Header names in another case, and spaces collapsed.
        BASE.replace("To: Bob", "tO:   Bob").replace("Subject:", "SUBJECT:"),
        // Another order.
        BASE.replace(
            "To: Bob <bob@example.net>\r\nCc: Carol <carol@example.com>\r\n",
            "Cc: Carol <carol@example.com>\r\nTo: Bob <bob@example.net>\r\n",
        ),
        // Empty lines added after the body.
        format!("{BASE}\r\n\r\n"),
        // Only the boundary parameter in the header differs.
        BASE.replace(
            "multipart/alternative; boundary=\"=_mca_1\"",
            "multipart/alternative;\r\n boundary=\"other\"",
        ),
    ];
    for copy in same {
        assert_eq!(hash(&copy), ours, "{copy}");
    }
}

/// A draft with no body whose copy a server stored with its trailing line
/// ends trimmed, down to the last header (#2227 self-review), hashes as
/// the copy sent; one with a body doesn't.
#[test]
fn an_empty_draft_trimmed_by_the_server_hashes_as_sent() {
    let headers = "From: Alice <alice@example.org>\r\n\
        Subject: Plans for Friday\r\n\
        Content-Type: text/plain; charset=utf-8\r\n\
        Content-Transfer-Encoding: quoted-printable";
    let sent = hash(&format!("{headers}\r\n\r\n"));
    assert!(sent.is_some());
    assert_eq!(hash(&format!("{headers}\r\n")), sent);
    assert_eq!(hash(headers), sent);
    assert_eq!(hash(&format!("{headers}\n")), sent);
    assert_ne!(hash(&format!("{headers}\r\n\r\nHi\r\n")), sent);
}

/// What the user wrote changes the hash, so another device's copy is never
/// taken as ours (test C).
#[test]
fn the_upload_hash_follows_what_the_user_wrote() {
    let ours = hash(BASE);
    let other = [
        BASE.replace("Plans for Friday", "Plans for Saturday"),
        BASE.replace("See you.", "See you!"),
        BASE.replace("See you.\r\n", "See you.\r\n\r\nP.S.\r\n"),
        BASE.replace("bob@example.net", "dan@example.net"),
        BASE.replace("Cc: Carol <carol@example.com>\r\n", ""),
        BASE.replace("Alice <alice@", "Al <alice@"),
        BASE.replace("text/plain", "text/html"),
        BASE.replace("MIME-Version", "X-Priority: 1 (Highest)\r\nMIME-Version"),
        BASE.replace("<base2227@", "<other@"),
        // A Bcc: the builder never writes one, so it's another client's.
        format!("Bcc: dan@example.com\r\n{BASE}"),
        // Nor a Priority (RFC 2156) or a root Content-Disposition: the
        // draft's priority and attachments read them (#2227 review).
        format!("Priority: urgent\r\n{BASE}"),
        BASE.replace(
            "MIME-Version",
            "Content-Disposition: attachment; filename=\"a.txt\"\r\nMIME-Version",
        ),
    ];
    for copy in other {
        assert!(hash(&copy).is_some(), "{copy}");
        assert_ne!(hash(&copy), ours, "{copy}");
    }
}

/// A stored copy this install never wrote: no hash, or another one, and no
/// panic.
#[test]
fn a_malformed_copy_has_no_matching_hash() {
    assert_eq!(hash(""), None);
    assert_eq!(hash("From: alice@example.org\r\nno empty line"), None);
    assert_eq!(
        hash("From: alice@example.org\r\nno colon here\r\n\r\nbody\r\n"),
        None
    );
    let headerless = hash("\r\nSee you.\r\n");
    assert!(headerless.is_some());
    assert_ne!(headerless, hash(BASE));
    // Folded lines before any header, and a body only of line ends.
    assert!(hash(" folded\r\n\tagain\r\n\r\n\r\n\n\r").is_some());
    assert!(hash("\n").is_some());
    assert!(upload_hash(&[0xff, b':', 0xfe, b'\n', b'\n', 0x80]).is_some());
}

/// A floor recorded before #2227 holds the SHA-256 of the copy's bytes:
/// that copy is still taken as ours, a rewritten one only by its new hash.
#[test]
fn a_hash_recorded_by_an_older_build_still_matches() {
    let raw = BASE.as_bytes();
    let whole = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, raw);
    let old = <[u8; 32]>::try_from(whole.as_ref()).expect("32 bytes");
    assert!(is_ours(raw, &[old]));
    assert!(!is_ours(
        BASE.replace("See you.", "See you!").as_bytes(),
        &[old]
    ));
    assert!(is_ours(raw, &[hash(BASE).expect("hash")]));
    assert!(!is_ours(raw, &[]));
}

/// The fixtures: the copy as sent and as a rewriting server stores it, its
/// encoded-word subject folded anew.
#[test]
fn a_rewritten_fixture_hashes_as_the_copy_sent() {
    let sent = upload_hash(&fixture("draft-as-appended.eml"));
    assert!(sent.is_some());
    assert_eq!(upload_hash(&fixture("draft-as-stored-rewritten.eml")), sent);
}

/// Every header the builder writes is either hashed or named as left out,
/// so a new one can't slip past the hash unnoticed.
#[test]
fn every_header_the_builder_writes_is_listed() {
    use mailcrane_mime::richtext::{Block, RichDoc, Span};
    let address = |name: &str, email: &str| Address {
        name: Some(name.into()),
        email: email.into(),
    };
    let message = OutgoingMessage {
        priority: mailcrane_mime::Priority::High,
        from: address("Alice", "alice@example.org"),
        reply_to: vec![address("Desk", "desk@example.org")],
        to: vec![address("Bob", "bob@example.net")],
        cc: vec![address("Carol", "carol@example.com")],
        bcc: vec![address("Dan", "dan@example.com")],
        subject: "Plans".into(),
        body_text: "See you.".into(),
        encoding: TransferEncoding::QuotedPrintable,
        in_reply_to: Some("parent@example.net".into()),
        references: vec!["root@example.net".into(), "parent@example.net".into()],
        message_id: Some("draft@example.org".into()),
        is_draft: true,
        rich: Some(RichDoc {
            blocks: vec![Block::Paragraph(vec![Span {
                text: "See you.".into(),
                bold: true,
                ..Span::default()
            }])],
        }),
        request_read_receipt: true,
        ..Default::default()
    };
    let raw = build_message(&message).expect("built");
    let text = String::from_utf8(raw).expect("ascii");
    let (head, _) = text.split_once("\r\n\r\n").expect("headers");
    let names: Vec<String> = head
        .split("\r\n")
        .filter(|l| !l.starts_with([' ', '\t']))
        .map(|l| l.split(':').next().unwrap_or_default().to_ascii_lowercase())
        .collect();
    for wanted in [
        "reply-to",
        "x-priority",
        "disposition-notification-to",
        "references",
        "content-type",
    ] {
        assert!(names.iter().any(|n| n == wanted), "{wanted}: {names:?}");
    }
    for name in &names {
        assert!(
            HASHED_HEADERS.contains(&name.as_str()) || UNHASHED_HEADERS.contains(&name.as_str()),
            "{name} is neither hashed nor left out on purpose"
        );
    }
}
