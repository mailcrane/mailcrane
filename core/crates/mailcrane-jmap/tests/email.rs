//! JMAP emails (M3-04 part 2) against the testkit's fake server.

// Lets clippy's test allowances (clippy.toml) cover the helpers too.
#![cfg(test)]

use mailcrane_jmap::{
    discover, download_blob, email_changes, get_emails, get_text_bodies, get_text_bodies_on,
    query_mailbox, query_mailbox_from, Auth, ClientConfig, JmapConn, JmapError, Session, Start,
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

/// #2458: text calls over one [`JmapConn`] share one connection; the same
/// calls without one open a connection each. The answers are the same.
#[tokio::test]
async fn text_calls_over_a_kept_connection_share_one_connection() {
    let (server, cfg, auth, session) = setup().await;
    let ids = |id: &str| vec![id.to_owned()];
    let before = server.connections_accepted();
    for id in ["m1", "m2", "m3"] {
        let texts = get_text_bodies(&session, &auth, &cfg, &ids(id))
            .await
            .expect("texts");
        assert_eq!(texts.len(), 1);
    }
    assert_eq!(server.connections_accepted() - before, 3);

    let conn = JmapConn::new();
    let before = server.connections_accepted();
    for id in ["m1", "m2", "m3"] {
        let texts = get_text_bodies_on(&conn, &session, &auth, &cfg, &ids(id))
            .await
            .expect("texts");
        assert_eq!(texts.len(), 1);
        assert_eq!(texts[0].id, id);
    }
    assert_eq!(server.connections_accepted() - before, 1);
    // A call that fails (a method error is an answer, the connection stays;
    // too many ids is refused before any request) leaves it usable.
    let too_many: Vec<String> = (0..2000).map(|i| format!("x{i}")).collect();
    assert_eq!(
        get_text_bodies_on(&conn, &session, &auth, &cfg, &too_many)
            .await
            .map(|_| ()),
        Err(JmapError::TooLarge)
    );
    get_text_bodies_on(&conn, &session, &auth, &cfg, &ids("m1"))
        .await
        .expect("texts");
    assert_eq!(server.connections_accepted() - before, 1);
}

/// #2458 review: a kept connection idle for longer than the limit is not
/// reused (the network may have dropped it without a word, and the next call
/// would wait out the whole timeout on it); one used within it is.
#[tokio::test]
async fn a_kept_connection_idle_too_long_is_replaced() {
    let (server, cfg, auth, session) = setup().await;
    let ids = vec!["m1".to_owned()];
    let conn = JmapConn::with_idle_limit(Duration::from_millis(400));
    let before = server.connections_accepted();
    get_text_bodies_on(&conn, &session, &auth, &cfg, &ids)
        .await
        .expect("texts");
    get_text_bodies_on(&conn, &session, &auth, &cfg, &ids)
        .await
        .expect("texts");
    assert_eq!(server.connections_accepted() - before, 1);
    tokio::time::sleep(Duration::from_millis(900)).await;
    get_text_bodies_on(&conn, &session, &auth, &cfg, &ids)
        .await
        .expect("texts");
    assert_eq!(server.connections_accepted() - before, 2);
}

/// #2454: the capped call sends its own `maxBodyValueBytes`, never above
/// the usual one.
#[tokio::test]
async fn a_capped_text_call_sends_its_own_value_size() {
    use mailcrane_jmap::{get_text_bodies_capped_on, TEXT_VALUE_MAX_BYTES, TEXT_VALUE_RETRY_BYTES};
    let (server, cfg, auth, session) = setup().await;
    let conn = JmapConn::new();
    let ids = vec!["m1".to_owned()];
    for (asked, sent) in [
        (TEXT_VALUE_RETRY_BYTES, TEXT_VALUE_RETRY_BYTES),
        (usize::MAX, TEXT_VALUE_MAX_BYTES),
    ] {
        get_text_bodies_capped_on(&conn, &session, &auth, &cfg, &ids, asked)
            .await
            .expect("texts");
        let body = server.api_bodies().pop().expect("a request");
        let v: serde_json::Value = serde_json::from_str(&body).expect("json");
        assert_eq!(
            v["methodCalls"][0][1]["maxBodyValueBytes"].as_u64(),
            Some(sent as u64)
        );
    }
}

/// #2548: a page can start right after an email (RFC 8620 §5.5 `anchor`,
/// `anchorOffset` 1), and one not in the mailbox is `anchorNotFound`.
#[tokio::test]
async fn a_mailbox_pages_on_from_an_anchor() {
    let (_server, cfg, auth, session) = setup().await;
    let after_m2 = query_mailbox_from(&session, &auth, &cfg, "mb-inbox", Start::After("m2"), 1)
        .await
        .expect("query");
    assert_eq!(after_m2.ids, ["m3"]);
    assert_eq!(after_m2.position, 1);
    let after_m1 = query_mailbox_from(&session, &auth, &cfg, "mb-inbox", Start::After("m1"), 5)
        .await
        .expect("query");
    assert!(after_m1.ids.is_empty());
    assert_eq!(
        query_mailbox_from(&session, &auth, &cfg, "mb-inbox", Start::After("s1"), 5)
            .await
            .map(|p| p.ids),
        Err(JmapError::Method("anchorNotFound".into()))
    );
    // m3's own second is included: 2026-11-22T08:00:00Z.
    let from_m3 = query_mailbox_from(
        &session,
        &auth,
        &cfg,
        "mb-inbox",
        Start::AtOrBefore(1795334400),
        5,
    )
    .await
    .expect("query");
    assert_eq!(from_m3.ids, ["m3", "m1"]);
    assert_eq!(
        (from_m3.position, from_m3.total, from_m3.limit),
        (0, Some(2), 5)
    );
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
