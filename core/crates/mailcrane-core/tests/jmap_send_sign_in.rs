//! A JMAP server's 401 on a send (RFC 9110 §15.5.2) asks to sign in again
//! and is recorded for sending, so no later send or retry resends the
//! rejected password (#1814 review), as #766 did for SMTP: many servers
//! lock an account, or block the IP, after a few failed logins.

#![allow(clippy::expect_used)] // test helpers may panic

use mailcrane_core::compose::{send, ComposeDraft, SendError, SendOptions};
use mailcrane_core::secrets::{Secret, SecretKey, SecretStore};
use mailcrane_store::{AccountId, NewAccount, Security, SignInScope, Store};
use mailcrane_testkit::{FakeJmap, MemorySecretStore};
use std::time::Duration;

/// Only a hang guard, as in `jmap_sync.rs` (#409).
const HANG_GUARD: Duration = Duration::from_secs(60);

fn draft(account: AccountId) -> ComposeDraft {
    ComposeDraft {
        security: Default::default(),
        priority: Default::default(),
        request_read_receipt: false,
        keep_photo_details: false,
        account_id: account,
        to: vec!["bob@example.net".into()],
        cc: vec![],
        bcc: vec![],
        subject: "Hi".into(),
        body_text: "Hi\n".into(),
        in_reply_to: None,
        references: vec![],
        attachments: Vec::new(),
        forward_attachments_of: None,
        forward_excluded: Vec::new(),
        rich: None,
        identity: None,
    }
}

/// What the app does with a prepared send (the FFI's `send_with`): send it,
/// then settle a rejected login against the sign-in it read the password
/// under (#1873).
async fn finish(
    store: &Store,
    account: AccountId,
    prepared: mailcrane_core::compose::PreparedSend,
) -> Result<(), SendError> {
    let epoch = prepared.sign_in_epoch();
    mailcrane_core::compose::send_prepared(prepared)
        .await
        .map(|_| ())
        .map_err(|e| mailcrane_core::compose::settle_sign_out(store, account, epoch, e))
}

/// #1873: a 401 for a password the user has replaced since the send read it
/// signs neither scope out, and the send is temporary.
#[tokio::test]
async fn a_jmap_rejection_after_signing_in_again_signs_nothing_out() {
    use mailcrane_core::compose::prepare_send;
    let server = FakeJmap::builder()
        .user("alice@example.org", "pw")
        .start()
        .await
        .expect("server");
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
    let secrets = MemorySecretStore::new();
    secrets
        .put(
            &SecretKey::account_password(account.0),
            &Secret::from_string("pw".into()),
        )
        .expect("password");
    let options = SendOptions {
        timeout: HANG_GUARD,
        extra_root_certs: vec![server.root_cert_der().to_vec()],
    };
    server.revoke_password();
    let prepared = prepare_send(&store, &secrets, &draft(account), &options).expect("prepared");
    store.clear_sign_in_needed(account).expect("signed in");
    let sent = finish(&store, account, prepared).await;
    assert!(matches!(sent, Err(SendError::CannotConnect)), "{sent:?}");
    for scope in [SignInScope::Sending, SignInScope::Receiving] {
        assert!(!store.needs_sign_in_for(account, scope).expect("read"));
    }
}

#[tokio::test]
async fn a_rejected_password_on_a_jmap_send_signs_the_account_out_for_sending() {
    let server = FakeJmap::builder()
        .user("alice@example.org", "pw")
        .start()
        .await
        .expect("server");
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
    let secrets = MemorySecretStore::new();
    secrets
        .put(
            &SecretKey::account_password(account.0),
            &Secret::from_string("pw".into()),
        )
        .expect("password");
    let options = SendOptions {
        timeout: HANG_GUARD,
        extra_root_certs: vec![server.root_cert_der().to_vec()],
    };
    // The user revoked the app password at the provider.
    server.revoke_password();

    let sent = send(&store, &secrets, &draft(account), &options).await;
    assert_eq!(sent.map(|_| ()), Err(SendError::SignInAgain));
    assert!(
        store
            .needs_sign_in_for(account, SignInScope::Sending)
            .expect("read"),
        "a send's 401 must record the sign-out"
    );
    // One password for both (#1814 review): syncing stops too, and the app
    // shows the account signed out for receiving, not still syncing.
    assert!(
        store
            .needs_sign_in_for(account, SignInScope::Receiving)
            .expect("read"),
        "a JMAP send's 401 must sign receiving out too"
    );

    // The next send stops before any request: no second try of the
    // rejected password.
    let before = server.requests().await.len();
    let again = send(&store, &secrets, &draft(account), &options).await;
    assert_eq!(again.map(|_| ()), Err(SendError::SignInAgain));
    assert_eq!(server.requests().await.len(), before);
}
