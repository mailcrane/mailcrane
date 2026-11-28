//! "Sign in again" (#663): an OAuth account whose refresh token the provider
//! refused (`invalid_grant`, which deletes it: tests/oauth.rs) gets its own
//! error kind on every path that logs in, IMAP sync, live updates' connect and
//! SMTP, without a request to anyone. An account that merely has no cached
//! access token (offline at start) is not told to sign in again.
#![allow(clippy::expect_used)] // test helpers may panic

use mailcrane_core::account::credentials::needs_sign_in;
use mailcrane_core::account::stored;
use mailcrane_core::compose::{prepare_send, ComposeDraft, SendError, SendOptions};
use mailcrane_core::events::SyncErrorKind;
use mailcrane_core::secrets::{Secret, SecretKey, SecretStore};
use mailcrane_store::{AccountId, NewAccount, Security, Store};
use mailcrane_testkit::MemorySecretStore;

/// A Google account (as Sign in with Google saves it) and an empty secret
/// store: what is left once the provider refused the refresh token.
fn oauth_account() -> (Store, MemorySecretStore, AccountId) {
    let store = Store::open_in_memory().expect("store");
    let account = store
        .insert_account(&NewAccount {
            display_name: "Ann".into(),
            email: "ann@example.org".into(),
            // Never contacted: every path below stops before connecting.
            imap_host: "imap.invalid".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "smtp.invalid".into(),
            smtp_port: 465,
            smtp_security: Security::Tls,
            username: "ann@example.org".into(),
        })
        .expect("account");
    store
        .set_oauth_provider(account, Some("google"))
        .expect("provider");
    (store, MemorySecretStore::new(), account)
}

fn keep_refresh_token(secrets: &MemorySecretStore, account: AccountId) {
    secrets
        .put(
            &SecretKey::oauth_refresh_token(account.0),
            &Secret::from_string("refresh-example".into()),
        )
        .expect("token");
}

fn draft(account: AccountId) -> ComposeDraft {
    ComposeDraft {
        account_id: account,
        to: vec!["bob@example.net".into()],
        cc: vec![],
        bcc: vec![],
        subject: "Hi".into(),
        body_text: "Hello\n".into(),
        in_reply_to: None,
        references: vec![],
        attachments: Vec::new(),
        forward_attachments_of: None,
        rich: None,
    }
}

#[test]
fn only_an_oauth_account_without_a_refresh_token_needs_to_sign_in() {
    let (store, secrets, account) = oauth_account();
    assert!(needs_sign_in(&store, &secrets, account).expect("read"));
    keep_refresh_token(&secrets, account);
    assert!(!needs_sign_in(&store, &secrets, account).expect("read"));
    // A password account never does, with or without a password.
    store.set_oauth_provider(account, None).expect("provider");
    assert!(!needs_sign_in(&store, &MemorySecretStore::new(), account).expect("read"));
}

#[tokio::test]
async fn a_refused_sign_in_is_sign_in_again_on_connect_with_no_request() {
    // IMAP sync and live updates both log in through `stored::connect`. With no
    // refresh token there's nothing to send the provider and nothing to retry.
    let (store, secrets, account) = oauth_account();
    let result = stored::connect(&store, &secrets, account, None).await;
    assert_eq!(result.err(), Some(SyncErrorKind::SignInAgain));
}

#[test]
fn the_imap_login_says_sign_in_again_only_when_the_refresh_token_is_gone() {
    let (store, secrets, account) = oauth_account();
    assert_eq!(
        stored::imap_login(&store, &secrets, account, None).err(),
        Some(SyncErrorKind::SignInAgain)
    );
    // Still signed in, just no access token cached (couldn't refresh: offline).
    keep_refresh_token(&secrets, account);
    assert_eq!(
        stored::imap_login(&store, &secrets, account, None).err(),
        Some(SyncErrorKind::Network)
    );
}

#[test]
fn sending_says_sign_in_again_only_when_the_refresh_token_is_gone() {
    let (store, secrets, account) = oauth_account();
    let options = SendOptions::default();
    assert_eq!(
        prepare_send(&store, &secrets, &draft(account), &options).err(),
        Some(SendError::SignInAgain)
    );
    keep_refresh_token(&secrets, account);
    assert_eq!(
        prepare_send(&store, &secrets, &draft(account), &options).err(),
        Some(SendError::CannotConnect)
    );
}
