//! JMAP emails (M3-04 part 2) against the testkit's fake server.

// Lets clippy's test allowances (clippy.toml) cover the helpers too.
#![cfg(test)]

use mailcrane_jmap::{
    discover, download_blob, email_changes, get_emails, query_mailbox, query_mailbox_changes, Auth,
    ClientConfig, JmapError, Session,
};
use mailcrane_testkit::{FakeEmail, FakeJmap};
use std::time::Duration;

/// Each request's limit (connect to last byte). Only a hang guard: a busy
/// machine can stall a request against the fake for seconds, and the same
/// 5 s limit is the likely cause of the actions tests' failures (#362).
const HANG_GUARD: Duration = Duration::from_secs(60);

fn email(id: &str, mailbox: &str, at: &str, seen: bool) -> FakeEmail {
    FakeEmail {
        id: id.into(),
        mailbox_id: mailbox.into(),
        received_at: at.into(),
        subject: format!("Subject {id}"),
        from: "ana@example.org".into(),
        seen,
        raw: format!("From: ana@example.org\r\nSubject: Subject {id}\r\n\r\nBody {id}\r\n"),
    }
}

async fn setup() -> (FakeJmap, ClientConfig, Auth, Session) {
    let server = FakeJmap::builder()
        .email(email("m1", "mb-inbox", "2026-11-20T08:00:00Z", true))
        .email(email("m2", "mb-inbox", "2026-11-25T08:00:00Z", false))
        .email(email("m3", "mb-inbox", "2026-11-22T08:00:00Z", false))
        .email(email("s1", "mb-sent", "2026-11-24T08:00:00Z", true))
        .start()
        .await
        .expect("server");
    let cfg = ClientConfig {
        timeout: HANG_GUARD,
        extra_roots: vec![server.root_cert_der().to_vec()],
    };
    let auth = Auth::Bearer("token".into());
    let session = discover(&server.base_url(), &auth, &cfg)
        .await
        .expect("session");
    (server, cfg, auth, session)
}

#[tokio::test]
async fn a_mailbox_pages_newest_first_and_emails_come_back() {
    let (_server, cfg, auth, session) = setup().await;
    let first = query_mailbox(&session, &auth, &cfg, "mb-inbox", 0, 2)
        .await
        .expect("query");
    assert_eq!(first.ids, ["m2", "m3"]);
    assert_eq!(first.total, Some(3));
    let second = query_mailbox(&session, &auth, &cfg, "mb-inbox", 2, 2)
        .await
        .expect("query");
    assert_eq!(second.ids, ["m1"]);
    assert_eq!(second.position, 2);

    let (state, emails) = get_emails(&session, &auth, &cfg, &first.ids)
        .await
        .expect("get");
    assert_eq!(state, "e1");
    assert_eq!(emails.len(), 2);
    assert_eq!(emails[0].subject, "Subject m2");
    assert_eq!(emails[0].mailbox_ids, ["mb-inbox"]);
    assert!(!emails[0].is_seen());
    assert_eq!(emails[0].from[0].email, "ana@example.org");
    assert_eq!(emails[0].message_id.as_deref(), Some("m2@example.org"));
    assert_eq!(emails[0].received_at, 1_795_593_600);
}

/// RFC 8620 §5.6 (#1902): an email moved into the mailbox is reported added
/// at any position, below the page too; a server that can't tell says so.
#[tokio::test]
async fn query_changes_report_an_email_added_below_the_page() {
    let (server, cfg, auth, session) = setup().await;
    let page = query_mailbox(&session, &auth, &cfg, "mb-inbox", 0, 1)
        .await
        .expect("query");
    assert_eq!(page.ids, ["m2"]);
    assert!(page.can_calculate_changes);
    server.move_email("s1", "mb-sent", "mb-inbox");
    let changes = query_mailbox_changes(&session, &auth, &cfg, "mb-inbox", &page.query_state, 50)
        .await
        .expect("query changes");
    assert_eq!(changes.added, ["s1"]);
    assert_ne!(changes.new_query_state, page.query_state);

    server.refuse_query_changes();
    let page = query_mailbox(&session, &auth, &cfg, "mb-inbox", 0, 1)
        .await
        .expect("query");
    assert!(!page.can_calculate_changes);
    let refused =
        query_mailbox_changes(&session, &auth, &cfg, "mb-inbox", &page.query_state, 50).await;
    assert!(
        matches!(&refused, Err(JmapError::Method(kind)) if kind == "cannotCalculateChanges"),
        "{refused:?}"
    );
}

#[tokio::test]
async fn changes_and_the_resync_fallback() {
    let (_server, cfg, auth, session) = setup().await;
    let none = email_changes(&session, &auth, &cfg, "e1", 100)
        .await
        .expect("changes");
    assert!(none.created.is_empty() && none.updated.is_empty());
    assert_eq!(none.new_state, "e1");
    let all = email_changes(&session, &auth, &cfg, "e0", 100)
        .await
        .expect("changes");
    assert_eq!(all.created.len(), 4);
    let err = email_changes(&session, &auth, &cfg, "ancient", 100)
        .await
        .expect_err("too old");
    assert_eq!(err, JmapError::Method("cannotCalculateChanges".into()));
}

#[tokio::test]
async fn the_raw_message_downloads() {
    let (_server, cfg, auth, session) = setup().await;
    let (_, emails) = get_emails(&session, &auth, &cfg, &["m1".to_owned()])
        .await
        .expect("get");
    let raw = download_blob(&session, &auth, &cfg, &emails[0].blob_id)
        .await
        .expect("download");
    assert!(String::from_utf8_lossy(&raw).contains("Body m1"));
    let missing = download_blob(&session, &auth, &cfg, "blob-nope")
        .await
        .expect_err("missing");
    assert_eq!(missing, JmapError::Http(404));
}

#[tokio::test]
async fn a_refused_blob_is_that_blob_not_the_account() {
    // #814: a 403 on one download is BlobForbidden; the session and API still work.
    let (server, cfg, auth, session) = setup().await;
    let (_, emails) = get_emails(&session, &auth, &cfg, &["m1".to_owned()])
        .await
        .expect("get");
    server.refuse_download(&emails[0].blob_id);
    let refused = download_blob(&session, &auth, &cfg, &emails[0].blob_id)
        .await
        .expect_err("refused");
    assert_eq!(refused, JmapError::BlobForbidden);
    get_emails(&session, &auth, &cfg, &["m1".to_owned()])
        .await
        .expect("the account still works");
}
