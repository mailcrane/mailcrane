//! Identities (RFC 8621 §6) and their changes (RFC 8620 §5.2), #1661,
//! against the testkit's fake.

// Lets clippy's test allowances (clippy.toml) cover the helpers too.
#![cfg(test)]

use mailcrane_jmap::{
    discover, get_identity_list, identity_changes, parse_identity_list, refresh_identities,
    send_message, Auth, ClientConfig, IdentityUpdate, JmapError, Outgoing, Session,
    MAX_SIGNATURE_CHARS,
};
use mailcrane_testkit::FakeJmap;
use serde_json::json;
use std::time::Duration;

const HANG_GUARD: Duration = Duration::from_secs(60);

async fn setup() -> (FakeJmap, ClientConfig, Auth, Session) {
    let server = FakeJmap::builder().start().await.expect("server");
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

fn admin() -> serde_json::Value {
    json!({"id": "id-admin", "name": "Admin", "email": "admin@example.org",
        "replyTo": [{"name": "Desk", "email": "desk@example.org"}],
        "bcc": [{"name": null, "email": "archive@example.org"}],
        "textSignature": "Admin team", "htmlSignature": "<b>Admin</b>", "mayDelete": true})
}

#[test]
fn every_field_is_read_filtered_and_capped() {
    let long = "x".repeat(100 * 1024);
    let args = json!({"state": "i7", "list": [
        {"id": "id-1", "name": "A\u{202E}li\u{0007}ce", "email": "alice@example.org",
         "replyTo": [{"name": "Desk", "email": "desk@example.org"},
                     {"name": "Bad", "email": "not an address"},
                     {"name": "Inject", "email": "a@b\r\nRCPT TO:<x@y>"}],
         "bcc": [{"email": "archive@example.org"}, {"email": "@nowhere"}],
         "textSignature": format!("Line 1\nLine\u{0000} 2\u{2066}{long}"),
         "htmlSignature": "<p>Hi</p>", "mayDelete": true},
        {"id": "id-wild", "name": "Any", "email": "*@example.com"},
        {"id": "id-bad", "name": "Bad", "email": "bad address"},
        {"name": "No id", "email": "x@example.org"}
    ]});
    let parsed = parse_identity_list(&args).expect("list");
    assert_eq!(parsed.state, "i7");
    assert_eq!(parsed.list.len(), 2, "{:?}", parsed.list);
    let a = &parsed.list[0];
    assert_eq!(a.name, "Alice");
    assert_eq!(a.reply_to.len(), 1);
    assert_eq!(a.reply_to[0].email, "desk@example.org");
    assert_eq!(a.reply_to[0].name.as_deref(), Some("Desk"));
    assert_eq!(a.bcc.len(), 1);
    assert_eq!(a.bcc[0].email, "archive@example.org");
    assert!(a.text_signature.starts_with("Line 1\nLine 2x"));
    assert_eq!(a.text_signature.chars().count(), MAX_SIGNATURE_CHARS);
    assert_eq!(a.html_signature, "<p>Hi</p>");
    assert!(a.may_delete);
    let w = &parsed.list[1];
    assert_eq!(w.email, "*@example.com");
    assert!(w.reply_to.is_empty() && w.bcc.is_empty() && !w.may_delete);
}

#[tokio::test]
async fn the_list_comes_with_its_state() {
    let (server, cfg, auth, session) = setup().await;
    server.put_identity(admin());
    let list = get_identity_list(&session, &auth, &cfg)
        .await
        .expect("list");
    assert_eq!(list.state, server.identity_state());
    let emails: Vec<&str> = list.list.iter().map(|i| i.email.as_str()).collect();
    assert_eq!(emails, ["alice@example.org", "admin@example.org"]);
    assert_eq!(list.list[1].bcc[0].email, "archive@example.org");
}

#[tokio::test]
async fn changes_apply_created_updated_and_destroyed() {
    let (server, cfg, auth, session) = setup().await;
    server.put_identity(admin());
    let since = server.identity_state();
    server.put_identity(json!({"id": "id-sales", "name": "Sales", "email": "sales@example.org"}));
    server.put_identity(json!({"id": "id-admin", "name": "Admins", "email": "admin@example.org"}));
    server.remove_identity("id-1");
    let update = identity_changes(&session, &auth, &cfg, &since)
        .await
        .expect("changes");
    let IdentityUpdate::Changes {
        changed,
        destroyed,
        state,
    } = update
    else {
        panic!("changes, not a full list: {update:?}");
    };
    assert_eq!(state, server.identity_state());
    let mut names: Vec<&str> = changed.iter().map(|i| i.name.as_str()).collect();
    names.sort_unstable();
    assert_eq!(names, ["Admins", "Sales"]);
    assert_eq!(destroyed, ["id-1"]);
}

#[tokio::test]
async fn cannot_calculate_changes_falls_back_to_a_full_get() {
    let (server, cfg, auth, session) = setup().await;
    let since = server.identity_state();
    server.put_identity(admin());
    server.forget_identity_changes();
    let update = identity_changes(&session, &auth, &cfg, &since)
        .await
        .expect("changes");
    let IdentityUpdate::Full(list) = update else {
        panic!("a full list: {update:?}");
    };
    assert_eq!(list.list.len(), 2);
    assert_eq!(list.state, server.identity_state());
    // With no stored state, refreshing reads everything too.
    let first = refresh_identities(&session, &auth, &cfg, None)
        .await
        .expect("first");
    assert!(matches!(first, IdentityUpdate::Full(ref l) if l.list.len() == 2));
}

#[tokio::test]
async fn without_submission_there_is_no_identity_capability() {
    let server = FakeJmap::builder().start().await.expect("server");
    server.drop_submission();
    let cfg = ClientConfig {
        timeout: HANG_GUARD,
        extra_roots: vec![server.root_cert_der().to_vec()],
    };
    let auth = Auth::Bearer("token".into());
    let session = discover(&server.base_url(), &auth, &cfg)
        .await
        .expect("session");
    assert!(!session.submission);
    let (_s, _c, _a, with) = setup().await;
    assert!(with.submission);
}

/// RFC 8621 §7.5: the fake, like a real server, refuses a submission whose
/// envelope From isn't the identity's address, so tests can rely on it.
#[tokio::test]
async fn a_submission_from_another_address_is_forbidden() {
    let (server, cfg, auth, session) = setup().await;
    server.put_identity(admin());
    let out = Outgoing {
        raw: b"From: admin@example.org\r\nTo: bob@example.net\r\nSubject: x\r\n\r\nHi\r\n".to_vec(),
        identity_id: "id-1".into(),
        mail_from: "admin@example.org".into(),
        rcpt_to: vec!["bob@example.net".into()],
        drafts_mailbox_id: "mb-drafts".into(),
        sent_mailbox_id: Some("mb-sent".into()),
    };
    let err = send_message(&session, &auth, &cfg, &out)
        .await
        .expect_err("mismatched pair");
    assert_eq!(err, JmapError::Method("forbiddenFrom".into()));
    assert!(server.submissions().is_empty());
    let ok = Outgoing {
        identity_id: "id-admin".into(),
        ..out
    };
    send_message(&session, &auth, &cfg, &ok)
        .await
        .expect("matching pair");
    assert_eq!(server.submissions()[0].identity_id, "id-admin");
}
