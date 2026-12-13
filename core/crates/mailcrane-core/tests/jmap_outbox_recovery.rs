//! #1961: a JMAP send the app stopped in the middle of is settled by
//! recovery against the fake JMAP server: marked sent when its Message-ID
//! is in the Sent mailbox, queued again when it certainly isn't, held while
//! the server gives no answer.

#![allow(clippy::expect_used)] // test helpers may panic

use mailcrane_core::events::NoListener;
use mailcrane_core::outbox::GIVE_UP_AFTER_SECS;
use mailcrane_core::sync::{JmapSyncer, SyncConfig, SyncError};
use mailcrane_jmap::{Auth, ClientConfig};
use mailcrane_store::{
    AccountId, DraftFields, NewAccount, NewOutboxMessage, OutboxId, OutboxMessage, OutboxState,
    Security, SentCopy, Store,
};
use mailcrane_testkit::{FakeEmail, FakeJmap};
use std::time::Duration;

const HANG_GUARD: Duration = Duration::from_secs(60);
/// The test's clock: every row is due at it, and recovery runs at it.
const NOW: i64 = 1_800_000_000;

struct Setup {
    server: FakeJmap,
    store: Store,
    account: AccountId,
    config: ClientConfig,
}

/// An email in `mailbox` whose `Message-ID` is `<message_id>`.
fn email(id: &str, mailbox: &str, message_id: &str) -> FakeEmail {
    FakeEmail {
        id: id.into(),
        mailbox_id: mailbox.into(),
        received_at: "2026-11-25T08:00:00Z".into(),
        subject: "Hello".into(),
        from: "alice@example.org".into(),
        seen: true,
        raw: format!(
            "From: alice@example.org\r\nTo: bob@example.net\r\nSubject: Hello\r\n\
             Message-ID: <{message_id}>\r\n\r\nHi\r\n"
        ),
    }
}

/// The fake's default mailboxes (Inbox, Drafts, Sent, Trash) holding
/// `emails`.
async fn setup(emails: Vec<FakeEmail>) -> Setup {
    setup_with(&[], emails).await
}

/// [`setup`] with only `mailboxes` (id, name, role), when any are given.
async fn setup_with(mailboxes: &[(&str, &str, Option<&str>)], emails: Vec<FakeEmail>) -> Setup {
    let mut builder = FakeJmap::builder();
    for (id, name, role) in mailboxes {
        builder = builder.mailbox(id, name, *role, None);
    }
    for e in emails {
        builder = builder.email(e);
    }
    let server = builder.start().await.expect("server");
    let store = Store::open_in_memory().expect("store");
    let account = store
        .insert_jmap_account(
            &NewAccount {
                display_name: "Alice".into(),
                email: "alice@example.org".into(),
                imap_host: String::new(),
                imap_port: 0,
                imap_security: Security::Tls,
                smtp_host: String::new(),
                smtp_port: 0,
                smtp_security: Security::Tls,
                username: "alice@example.org".into(),
            },
            &server.base_url(),
        )
        .expect("account");
    let config = ClientConfig {
        timeout: HANG_GUARD,
        extra_roots: vec![server.root_cert_der().to_vec()],
    };
    Setup {
        server,
        store,
        account,
        config,
    }
}

async fn syncer(s: &Setup) -> JmapSyncer<'_> {
    JmapSyncer::connect(
        &s.store,
        &NoListener,
        s.account,
        &s.server.base_url(),
        Auth::Bearer("token".into()),
        s.config.clone(),
        SyncConfig::default(),
    )
    .await
    .expect("connect")
}

/// A message with Message-ID `message_id` (as compose stores it, in angle
/// brackets), due at [`NOW`] and left `sending` as a stopped app leaves it.
fn left_sending(s: &Setup, message_id: &str) -> OutboxId {
    let to = vec!["bob@example.net".to_owned()];
    let id = s
        .store
        .insert_outbox(
            &NewOutboxMessage {
                account_id: s.account,
                raw: b"Subject: Hello\r\n\r\nHi\r\n".to_vec(),
                envelope_from: "alice@example.org".into(),
                envelope_to: to.clone(),
                message_id_header: message_id.into(),
                fields: DraftFields {
                    subject: "Hello".into(),
                    to,
                    body: "Hi".into(),
                    ..Default::default()
                },
                not_before: NOW,
                scheduled: false,
                draft_message_id: None,
                draft_server_copy: None,
            },
            NOW,
        )
        .expect("queued");
    s.store
        .set_outbox_state(id, OutboxState::Sending)
        .expect("sending");
    id
}

fn row(s: &Setup, id: OutboxId) -> OutboxMessage {
    s.store.get_outbox(id).expect("read").expect("row")
}

/// Asserts `id` was queued again: due at `at`, no tries counted.
fn assert_queued(s: &Setup, id: OutboxId, at: i64) {
    let m = row(s, id);
    assert_eq!(
        (m.state, m.attempts, m.next_attempt_at),
        (OutboxState::Queued, 0, at)
    );
}

/// The `Email/query` requests the fake got.
fn queries(s: &Setup) -> usize {
    s.server
        .api_bodies()
        .iter()
        .filter(|b| b.contains("\"Email/query\""))
        .count()
}

fn nothing_in_flight(_: OutboxId) -> bool {
    false
}

#[tokio::test]
async fn found_in_the_sent_mailbox_it_is_marked_sent_with_its_copy_saved() {
    let s = setup(vec![email("e1", "mb-sent", "r1@example.org")]).await;
    let id = left_sending(&s, "<r1@example.org>");
    // No folder is stored yet: recovery reads the mailboxes first.
    assert!(s.store.list_folders(s.account).expect("folders").is_empty());
    let found = syncer(&s)
        .await
        .recover_interrupted_outbox(NOW, &nothing_in_flight)
        .await
        .expect("recovered");
    assert_eq!(found, 1);
    let m = row(&s, id);
    assert_eq!(
        (m.state, m.sent_copy, m.sent_at),
        (OutboxState::Sent, SentCopy::Saved, Some(NOW))
    );
    assert_eq!(s.store.list_outbox(s.account).expect("list"), []);
}

#[tokio::test]
async fn no_email_with_its_message_id_queues_it_again() {
    let s = setup(vec![email("e1", "mb-sent", "other@example.org")]).await;
    let id = left_sending(&s, "<r1@example.org>");
    let found = syncer(&s)
        .await
        .recover_interrupted_outbox(NOW, &nothing_in_flight)
        .await
        .expect("recovered");
    assert_eq!(found, 0);
    assert_queued(&s, id, NOW);
}

/// The imported copy of a failed submission, or the user's synced draft
/// (#1042), has the same Message-ID: it's queued again, and the draft is
/// left exactly as it was.
#[tokio::test]
async fn a_copy_only_in_drafts_queues_it_again_and_leaves_the_draft_alone() {
    let s = setup(vec![email("d1", "mb-drafts", "r1@example.org")]).await;
    let id = left_sending(&s, "<r1@example.org>");
    syncer(&s)
        .await
        .recover_interrupted_outbox(NOW, &nothing_in_flight)
        .await
        .expect("recovered");
    assert_queued(&s, id, NOW);
    assert_eq!(
        s.server.email_mailboxes("d1").expect("still there"),
        ["mb-drafts"]
    );
    assert!(
        !s.server
            .api_bodies()
            .iter()
            .any(|b| b.contains("Email/set")),
        "nothing was changed on the server"
    );
}

/// #1924's rule on JMAP: a query the server didn't answer may have hidden
/// a "found", so the message is held while young, then sent again.
#[tokio::test]
async fn an_unanswered_query_holds_it_until_its_day_is_over() {
    let s = setup(vec![email("e1", "mb-sent", "r1@example.org")]).await;
    let id = left_sending(&s, "<r1@example.org>");
    let mut j = syncer(&s).await;
    // Mailboxes read while the server still answers.
    j.refresh_mailboxes().await.expect("mailboxes");
    s.server.fail_email_query_with(500);
    let held = j.recover_interrupted_outbox(NOW, &nothing_in_flight).await;
    assert!(matches!(held, Err(SyncError::SearchUnanswered)), "{held:?}");
    assert_eq!(row(&s, id).state, OutboxState::Sending);

    let late = NOW + GIVE_UP_AFTER_SECS;
    assert_eq!(
        j.recover_interrupted_outbox(late, &nothing_in_flight)
            .await
            .expect("given up"),
        0
    );
    assert_queued(&s, id, late);
}

/// RFC 8621 §4.4.1: a server that can't filter by header refuses the
/// query; it can't be checked, so it's sent again rather than lost.
#[tokio::test]
async fn a_refused_query_queues_it_again() {
    let s = setup(vec![email("e1", "mb-sent", "r1@example.org")]).await;
    let id = left_sending(&s, "<r1@example.org>");
    let mut j = syncer(&s).await;
    j.refresh_mailboxes().await.expect("mailboxes");
    s.server
        .fail_method_with("Email/query", "unsupportedFilter");
    assert_eq!(
        j.recover_interrupted_outbox(NOW, &nothing_in_flight)
            .await
            .expect("recovered"),
        0
    );
    assert_queued(&s, id, NOW);
}

/// #1932 on JMAP: a message this process is sending is left alone, and
/// nothing is asked about it.
#[tokio::test]
async fn a_message_being_sent_is_left_alone() {
    let s = setup(vec![]).await;
    let id = left_sending(&s, "<r1@example.org>");
    let found = syncer(&s)
        .await
        .recover_interrupted_outbox(NOW, &|m| m == id)
        .await
        .expect("nothing to do");
    assert_eq!(found, 0);
    assert_eq!(row(&s, id).state, OutboxState::Sending);
    assert_eq!(queries(&s), 0);
}

/// A server that drops the submitted email (`onSuccessDestroyEmail`) or
/// has no Sent mailbox keeps no copy to find: the message is sent again,
/// the documented trade-off (a duplicate rather than a lost message). A
/// copy in another mailbox doesn't count as sent.
#[tokio::test]
async fn without_a_sent_mailbox_it_is_queued_again() {
    let s = setup_with(
        &[("mb-inbox", "Inbox", Some("inbox"))],
        vec![email("e1", "mb-inbox", "r1@example.org")],
    )
    .await;
    let id = left_sending(&s, "<r1@example.org>");
    syncer(&s)
        .await
        .recover_interrupted_outbox(NOW, &nothing_in_flight)
        .await
        .expect("recovered");
    assert_queued(&s, id, NOW);
}

/// The Message-ID goes as a JSON value, so a quote in it can't change the
/// request, and it is still found.
#[tokio::test]
async fn a_message_id_with_a_quote_is_found() {
    let s = setup(vec![email("e1", "mb-sent", "r\"1@example.org")]).await;
    let id = left_sending(&s, "<r\"1@example.org>");
    let found = syncer(&s)
        .await
        .recover_interrupted_outbox(NOW, &nothing_in_flight)
        .await
        .expect("recovered");
    assert_eq!(found, 1);
    assert_eq!(row(&s, id).state, OutboxState::Sent);
}

/// Nothing to search for: queued again, and never asked with an empty
/// value, which could match every email.
#[tokio::test]
async fn an_empty_message_id_is_queued_again_without_a_query() {
    let s = setup(vec![email("e1", "mb-sent", "r1@example.org")]).await;
    let id = left_sending(&s, "<>");
    syncer(&s)
        .await
        .recover_interrupted_outbox(NOW, &nothing_in_flight)
        .await
        .expect("recovered");
    assert_queued(&s, id, NOW);
    assert_eq!(queries(&s), 0);
}

/// A server busy for now (RFC 8620 §3.6.2) says nothing about Sent: the
/// message is held, never sent twice.
#[tokio::test]
async fn a_busy_server_holds_it_rather_than_sending_it_again() {
    for kind in [
        "rateLimit",
        "serverUnavailable",
        "serverFail",
        "serverPartialFail",
    ] {
        let s = setup(vec![email("e1", "mb-sent", "r1@example.org")]).await;
        let id = left_sending(&s, "<r1@example.org>");
        let mut j = syncer(&s).await;
        j.refresh_mailboxes().await.expect("mailboxes");
        s.server.fail_method_with("Email/query", kind);
        let held = j.recover_interrupted_outbox(NOW, &nothing_in_flight).await;
        assert!(
            matches!(held, Err(SyncError::SearchUnanswered)),
            "{kind}: {held:?}"
        );
        assert_eq!(row(&s, id).state, OutboxState::Sending, "{kind}");
    }
}

/// #2198 review: a failed `Email/get` of the emails the query named is no
/// answer, whatever the method error: one of them may be the sent copy.
#[tokio::test]
async fn a_failed_read_of_the_matches_holds_it() {
    for kind in ["forbidden", "requestTooLarge", "serverFail"] {
        let s = setup(vec![email("e1", "mb-sent", "r1@example.org")]).await;
        let id = left_sending(&s, "<r1@example.org>");
        let mut j = syncer(&s).await;
        j.refresh_mailboxes().await.expect("mailboxes");
        s.server.fail_method_with("Email/get", kind);
        let held = j.recover_interrupted_outbox(NOW, &nothing_in_flight).await;
        assert!(
            matches!(held, Err(SyncError::SearchUnanswered)),
            "{kind}: {held:?}"
        );
        assert_eq!(row(&s, id).state, OutboxState::Sending, "{kind}");
    }
}

/// #2198 review: the server decides what matches the `header` condition
/// (RFC 8621 §4.4.1); an email it returns whose own Message-ID isn't this
/// one doesn't count as sent.
#[tokio::test]
async fn a_match_with_another_message_id_is_not_sent() {
    // The fake matches a substring, so this header matches the query for
    // `<r1@example.org>`, while the email's Message-ID is another one.
    let s = setup(vec![email(
        "e1",
        "mb-sent",
        "other@example.org> <r1@example.org",
    )])
    .await;
    let id = left_sending(&s, "<r1@example.org>");
    let found = syncer(&s)
        .await
        .recover_interrupted_outbox(NOW, &nothing_in_flight)
        .await
        .expect("recovered");
    assert_eq!(found, 0);
    assert_queued(&s, id, NOW);
}

/// Drafts and Sent as one mailbox: the imported copy, still `$draft`,
/// was never submitted, so it isn't "sent": queued again, not lost.
#[tokio::test]
async fn a_draft_copy_in_sent_is_not_sent() {
    let s = setup(vec![email("d1", "mb-sent", "r1@example.org")]).await;
    s.server.set_keyword("d1", "$draft");
    let id = left_sending(&s, "<r1@example.org>");
    let found = syncer(&s)
        .await
        .recover_interrupted_outbox(NOW, &nothing_in_flight)
        .await
        .expect("recovered");
    assert_eq!(found, 0);
    assert_queued(&s, id, NOW);
}

/// #1932 on JMAP: once the server can't be reached, the rest aren't asked
/// about (each would wait out its own timeout); all are held.
#[tokio::test]
async fn an_unreachable_server_is_asked_once() {
    let s = setup(vec![]).await;
    let first = left_sending(&s, "<r1@example.org>");
    let second = left_sending(&s, "<r2@example.org>");
    let mut j = syncer(&s).await;
    j.refresh_mailboxes().await.expect("mailboxes");
    s.server.fail_email_query_with(500);
    let held = j.recover_interrupted_outbox(NOW, &nothing_in_flight).await;
    assert!(matches!(held, Err(SyncError::SearchUnanswered)), "{held:?}");
    for id in [first, second] {
        assert_eq!(row(&s, id).state, OutboxState::Sending);
    }
    let asked = s
        .server
        .failed_api_bodies()
        .iter()
        .filter(|b| b.contains("\"Email/query\""))
        .count();
    assert_eq!(asked, 1);
}
