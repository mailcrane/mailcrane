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
        security: Default::default(),
        priority: Default::default(),
        request_read_receipt: false,
        keep_photo_details: false,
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
        forward_excluded: Vec::new(),
        rich: None,
        identity: None,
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
    // Recorded after this first failure (#1920): the store can't read the
    // keychain, so without the row a background retry would try again.
    let rows = store.sign_in_needed(account).expect("read");
    assert_eq!(
        rows.iter().map(|r| (r.scope, r.method)).collect::<Vec<_>>(),
        vec![(
            mailcrane_store::SignInScope::Receiving,
            mailcrane_store::SignInMethod::OAuth
        )],
        "{rows:?}"
    );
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

#[tokio::test]
async fn a_refused_refresh_is_a_permanent_login_error_not_offline() {
    // #740 review: the provider refusing a refresh with something other than invalid_grant (here
    // invalid_client) keeps the refresh token, so it isn't "sign in again", and it isn't a connection
    // problem to retry forever either.
    use mailcrane_core::account::credentials::{refresh_refused, refresh_token, CredentialError};
    use mailcrane_core::oauth::{begin, complete, OAuthProvider};
    use mailcrane_testkit::FakeTokenEndpoint;
    use std::time::Duration;
    const REDIRECT: &str = "app.mailcrane:/oauth2redirect";
    let server = FakeTokenEndpoint::start().await.expect("server");
    let provider = OAuthProvider {
        id: "test".into(),
        authorization_endpoint: url::Url::parse("https://auth.example.org/authorize").expect("url"),
        token_endpoint: url::Url::parse(&server.token_url()).expect("url"),
        client_id: "client-1".into(),
        scopes: vec!["mail".into()],
        redirect_uri: REDIRECT.into(),
        extra_auth_params: vec![],
        revocation_endpoint: None,
    };
    let roots = [server.root_cert_der().to_vec()];
    let (request, pending) = begin(&provider, None).expect("begin");
    let challenge = request
        .url
        .query_pairs()
        .find(|(k, _)| k == "code_challenge")
        .map(|(_, v)| v.into_owned())
        .expect("challenge");
    let code = server.authorize(&challenge, REDIRECT, "client-1");
    let redirect = format!("{REDIRECT}?code={code}&state={}", request.state);
    let tokens = complete(&pending, &redirect, &roots, Duration::from_secs(10))
        .await
        .expect("tokens");
    let (store, secrets, account) = oauth_account();
    secrets
        .put(
            &SecretKey::oauth_refresh_token(account.0),
            &Secret::from_string(tokens.refresh_token.clone().expect("refresh token")),
        )
        .expect("token");
    let scope = store.cache_scope().to_owned();
    let t = Duration::from_secs(10);

    server.refuse_refreshes(Some("invalid_client"));
    assert_eq!(
        refresh_token(&secrets, &scope, account, &provider, &roots, t).await,
        Err(CredentialError::Refused)
    );
    assert!(refresh_refused(&store, account));
    assert!(
        !needs_sign_in(&store, &secrets, account).expect("read"),
        "the token is kept"
    );
    assert_eq!(
        stored::imap_login(&store, &secrets, account, None).err(),
        Some(SyncErrorKind::Auth),
        "permanent, not Network"
    );
    assert_eq!(
        prepare_send(&store, &secrets, &draft(account), &SendOptions::default()).err(),
        Some(SendError::AuthFailed)
    );

    // #740 review, round 2: an outage (503 with an HTML page) is not a refusal. It's transient, and it
    // doesn't change what's remembered.
    server.refuse_refreshes(None);
    server.outage(true);
    assert_eq!(
        refresh_token(&secrets, &scope, account, &provider, &roots, t).await,
        Err(CredentialError::Missing)
    );
    assert!(
        refresh_refused(&store, account),
        "an outage teaches nothing new"
    );
    server.outage(false);
    assert_eq!(
        refresh_token(&secrets, &scope, account, &provider, &roots, t).await,
        Ok(())
    );
    mailcrane_core::oauth::token_cache().forget(&scope, account.0);
    server.outage(true);
    assert_eq!(
        refresh_token(&secrets, &scope, account, &provider, &roots, t).await,
        Err(CredentialError::Missing)
    );
    assert!(!refresh_refused(&store, account));
    assert_eq!(
        stored::imap_login(&store, &secrets, account, None).err(),
        Some(SyncErrorKind::Network),
        "an outage is retried, not permanent"
    );
    assert_eq!(
        prepare_send(&store, &secrets, &draft(account), &SendOptions::default()).err(),
        Some(SendError::CannotConnect)
    );
    server.outage(false);

    // Once the provider answers again, it's forgotten and the login works.
    assert_eq!(
        refresh_token(&secrets, &scope, account, &provider, &roots, t).await,
        Ok(())
    );
    assert!(!refresh_refused(&store, account));
    assert!(stored::imap_login(&store, &secrets, account, None).is_ok());
}

#[test]
fn a_signed_out_account_is_never_logged_in_on_the_pool_path_either() {
    // #867 review: the pool, IDLE and prefetch log in through imap_login; it refuses too.
    let (store, secrets, account) = oauth_account();
    keep_refresh_token(&secrets, account);
    store
        .set_sign_in_needed(
            account,
            mailcrane_store::SignInScope::Receiving,
            mailcrane_store::SignInMethod::OAuth,
            1,
        )
        .expect("signed out");
    assert_eq!(
        stored::imap_login(&store, &secrets, account, None).err(),
        Some(SyncErrorKind::SignInAgain)
    );
}

/// A secret store that runs `on_get` once, on the first read of the
/// account's refresh token: the moment a request has read its credential.
struct SignInAfterRead {
    inner: MemorySecretStore,
    on_get: std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl SecretStore for SignInAfterRead {
    // Not shared: work runs in the caller (#1816).
    fn shared(&self) -> Option<std::sync::Arc<dyn SecretStore>> {
        None
    }
    fn put(
        &self,
        key: &SecretKey,
        value: &Secret,
    ) -> Result<(), mailcrane_core::secrets::SecretError> {
        self.inner.put(key, value)
    }

    fn get(&self, key: &SecretKey) -> Result<Option<Secret>, mailcrane_core::secrets::SecretError> {
        let read = self.inner.get(key);
        let on_get = self.on_get.lock().expect("lock").take();
        if let Some(on_get) = on_get {
            on_get();
        }
        read
    }

    fn delete(&self, key: &SecretKey) -> Result<(), mailcrane_core::secrets::SecretError> {
        self.inner.delete(key)
    }
}

/// #1820: a login that read the account's credential before the user signed
/// in again, and is rejected after, doesn't sign the account out again: the
/// rejection was of the credential the sign-in replaced.
#[tokio::test]
async fn a_rejection_of_a_credential_read_before_signing_in_again_isnt_recorded() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("mail.db");
    let store = Store::open(&path).expect("store");
    let account = store
        .insert_account(&NewAccount {
            display_name: "Ann".into(),
            email: "ann@example.org".into(),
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
    // The login reads its credential (none left: refused), then the user
    // signs in again, from another connection as the app does, before the
    // login's rejection is recorded.
    let signing_in = path.clone();
    let secrets = SignInAfterRead {
        inner: MemorySecretStore::new(),
        on_get: std::sync::Mutex::new(Some(Box::new(move || {
            Store::open(&signing_in)
                .expect("store")
                .clear_sign_in_needed(account)
                .expect("signed in again");
        }))),
    };
    let result = stored::connect(&store, &secrets, account, None).await;
    // Nor is the app told to sign in again (#1872 review): a passing
    // failure, as the next login sends the new credential.
    assert_eq!(result.err(), Some(SyncErrorKind::Network));
    assert!(
        store.sign_in_needed(account).expect("read").is_empty(),
        "the sign-in that came after the read stands"
    );
    // A rejection of a credential read after the sign-in is recorded.
    let result = stored::connect(&store, &secrets, account, None).await;
    assert_eq!(result.err(), Some(SyncErrorKind::SignInAgain));
    assert!(!store.sign_in_needed(account).expect("read").is_empty());
}
