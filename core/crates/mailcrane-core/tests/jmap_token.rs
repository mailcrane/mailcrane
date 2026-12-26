//! JMAP accounts that sign in with an API token, sent as a Bearer token
//! (RFC 6750 §2.1), as Fastmail requires (#1194), against the fake JMAP
//! server. Every secret here is a made-up string.

#![allow(clippy::expect_used)] // test helpers may panic

use mailcrane_core::account::jmap::{
    check_jmap_account, jmap_auth, looks_like_token, save_jmap_account, JmapAccountConfig,
    JmapSetupOptions,
};
use mailcrane_core::account::setup::{AddAccountError, Protocol};
use mailcrane_core::secrets::{Secret, SecretKey, SecretStore};
use mailcrane_store::Store;
use mailcrane_testkit::{FakeEmail, FakeJmap, MemorySecretStore, Quirk};
use std::time::Duration;

/// Only a hang guard against a busy machine (#409).
const HANG_GUARD: Duration = Duration::from_secs(60);
/// A made-up secret in the shape of a Fastmail API token.
const TOKEN: &str = "fmu1-fake-0000-test";
/// A made-up token without that shape, as another server could issue.
const PLAIN_TOKEN: &str = "fake-plain-token";

fn config(server: &FakeJmap) -> JmapAccountConfig {
    JmapAccountConfig {
        email: "alice@example.org".into(),
        display_name: "Alice".into(),
        server: server.base_url(),
        username: "alice@example.org".into(),
    }
}

fn options(server: &FakeJmap) -> JmapSetupOptions {
    JmapSetupOptions {
        timeout: HANG_GUARD,
        extra_roots: vec![server.root_cert_der().to_vec()],
    }
}

fn secret(s: &str) -> Secret {
    Secret::from_string(s.into())
}

async fn bearer_only(token: &str) -> FakeJmap {
    FakeJmap::builder()
        .quirk(Quirk::BearerOnly)
        .token(token)
        .email(FakeEmail {
            id: "m1".into(),
            mailbox_id: "mb-inbox".into(),
            received_at: "2026-11-20T08:00:00Z".into(),
            subject: "Hello".into(),
            from: "bob@example.net".into(),
            seen: false,
            raw: "From: bob@example.net\r\nSubject: Hello\r\n\r\nBody\r\n".into(),
        })
        .start()
        .await
        .expect("fake jmap")
}

#[test]
fn only_a_fastmail_shaped_secret_looks_like_a_token() {
    assert!(looks_like_token(TOKEN));
    // Spaces around a pasted token don't hide it (#1194 self-review).
    assert!(looks_like_token(" fmu1-space\n"));
    for not in ["", "app-password", "FMU1-upper", PLAIN_TOKEN] {
        assert!(!looks_like_token(not), "{not}");
    }
}

#[tokio::test]
async fn a_token_signs_in_where_only_bearer_is_taken_and_is_saved_as_one() {
    let server = bearer_only(TOKEN).await;
    let checked = check_jmap_account(&config(&server), &secret(TOKEN), &options(&server))
        .await
        .expect("checked");
    assert!(checked.signs_in_with_token);
    // A token-shaped secret goes as Bearer at once: one try, no Basic.
    let requests = server.requests().await;
    assert!(!requests.is_empty());
    assert!(
        requests
            .iter()
            .all(|r| r.authorized && r.scheme.as_deref() == Some("Bearer")),
        "{requests:?}"
    );

    let store = Store::open_in_memory().expect("store");
    let secrets = MemorySecretStore::new();
    let id = save_jmap_account(&store, &secrets, &config(&server), &checked, &secret(TOKEN))
        .expect("saved");
    assert!(store.jmap_signs_in_with_token(id).expect("read"));
    let saved = secrets
        .get(&SecretKey::account_password(id.0))
        .expect("read")
        .expect("saved");
    assert_eq!(saved.expose(), TOKEN.as_bytes());
}

#[tokio::test]
async fn a_token_without_the_prefix_is_tried_as_bearer_when_basic_is_refused() {
    // The server refuses Basic with `WWW-Authenticate: Bearer`, so the same
    // secret is tried once as a Bearer token.
    let server = bearer_only(PLAIN_TOKEN).await;
    let checked = check_jmap_account(&config(&server), &secret(PLAIN_TOKEN), &options(&server))
        .await
        .expect("checked");
    assert!(checked.signs_in_with_token);
    // Basic once, refused, then Bearer for the rest.
    let schemes: Vec<_> = server
        .requests()
        .await
        .into_iter()
        .map(|r| r.scheme)
        .collect();
    assert_eq!(
        schemes.first(),
        Some(&Some("Basic".to_string())),
        "{schemes:?}"
    );
    assert!(schemes.len() > 1, "{schemes:?}");
    assert!(
        schemes[1..].iter().all(|s| s.as_deref() == Some("Bearer")),
        "{schemes:?}"
    );
}

/// A password that happens to start like a Fastmail token still signs in to a
/// server that takes only Basic: the prefix orders the tries, it decides
/// nothing.
#[tokio::test]
async fn a_token_shaped_password_still_signs_in_with_basic() {
    const PASSWORD: &str = "fmu1-fake-password";
    let server = FakeJmap::builder()
        .user("alice@example.org", PASSWORD)
        .token("fake-some-other-token")
        .start()
        .await
        .expect("fake jmap");
    let checked = check_jmap_account(&config(&server), &secret(PASSWORD), &options(&server))
        .await
        .expect("checked");
    assert!(!checked.signs_in_with_token);
    // Bearer first, as the prefix suggests; refused, so Basic, which works.
    let schemes: Vec<_> = server
        .requests()
        .await
        .into_iter()
        .map(|r| r.scheme)
        .collect();
    assert_eq!(
        schemes.first(),
        Some(&Some("Bearer".to_string())),
        "{schemes:?}"
    );
    assert_eq!(
        schemes.last(),
        Some(&Some("Basic".to_string())),
        "{schemes:?}"
    );
}

#[tokio::test]
async fn a_password_where_a_token_is_wanted_says_so() {
    let server = bearer_only(TOKEN).await;
    let got =
        check_jmap_account(&config(&server), &secret("app-password"), &options(&server)).await;
    assert_eq!(
        got,
        Err(AddAccountError::TokenRequired {
            server: Protocol::Imap
        })
    );
    // A wrong token is a wrong login, not a request for a token.
    let wrong = check_jmap_account(
        &config(&server),
        &secret("fmu1-fake-wrong"),
        &options(&server),
    )
    .await;
    assert_eq!(
        wrong,
        Err(AddAccountError::AuthFailed {
            server: Protocol::Imap
        })
    );
}

/// #1194 self-review: a token pasted with spaces around it signs in as
/// the token alone, now and at every later request.
#[tokio::test]
async fn a_token_pasted_with_spaces_signs_in_without_them() {
    let server = bearer_only(TOKEN).await;
    let pasted = format!("  {TOKEN} ");
    let checked = check_jmap_account(&config(&server), &secret(&pasted), &options(&server))
        .await
        .expect("checked");
    assert!(checked.signs_in_with_token);
    assert!(matches!(
        jmap_auth("alice@example.org", &pasted, true),
        mailcrane_jmap::Auth::Bearer(ref t) if t == TOKEN
    ));
}

/// #1194 review: a server whose 401 offers Basic and Bearer takes a
/// password and a Fastmail-shaped token, and a wrong password there is
/// tried once, as Basic only: never twice, never sent as a token (#766).
#[tokio::test]
async fn a_server_offering_both_schemes_tries_a_wrong_password_once() {
    let server = FakeJmap::builder()
        .quirk(Quirk::BearerBesideBasic)
        .user("alice@example.org", "app-password")
        .token(TOKEN)
        .start()
        .await
        .expect("fake jmap");
    let wrong =
        check_jmap_account(&config(&server), &secret("fake-wrong"), &options(&server)).await;
    assert_eq!(
        wrong,
        Err(AddAccountError::AuthFailed {
            server: Protocol::Imap
        })
    );
    let schemes: Vec<_> = server
        .requests()
        .await
        .into_iter()
        .map(|r| r.scheme)
        .collect();
    assert_eq!(schemes, vec![Some("Basic".to_string())]);

    let checked = check_jmap_account(&config(&server), &secret(TOKEN), &options(&server))
        .await
        .expect("checked");
    assert!(checked.signs_in_with_token);
    let password = check_jmap_account(&config(&server), &secret("app-password"), &options(&server))
        .await
        .expect("checked");
    assert!(!password.signs_in_with_token);
}

#[tokio::test]
async fn a_basic_only_server_is_unchanged() {
    let server = FakeJmap::builder()
        .user("alice@example.org", "app-password")
        .start()
        .await
        .expect("fake jmap");
    let checked = check_jmap_account(&config(&server), &secret("app-password"), &options(&server))
        .await
        .expect("checked");
    assert!(!checked.signs_in_with_token);
    // A wrong password is still a wrong password, tried once: the server
    // offers no Bearer challenge.
    let before = server.requests().await.len();
    let wrong = check_jmap_account(&config(&server), &secret("nope"), &options(&server)).await;
    assert_eq!(
        wrong,
        Err(AddAccountError::AuthFailed {
            server: Protocol::Imap
        })
    );
    let tries: Vec<_> = server.requests().await.split_off(before);
    assert!(
        tries.iter().filter(|r| r.authorized).count() <= 2,
        "one session fetch (and its redirect): {tries:?}"
    );
}

/// #1172's credential rule holds for a token: a redirect to another
/// organisation never gets it.
#[tokio::test]
async fn a_cross_organisation_redirect_never_gets_the_token() {
    let server = FakeJmap::builder()
        .quirk(Quirk::BearerOnly)
        .token(TOKEN)
        .redirect_session_to_host("127.0.0.1")
        .session_host("127.0.0.1")
        .start()
        .await
        .expect("fake jmap");
    let got = check_jmap_account(&config(&server), &secret(TOKEN), &options(&server)).await;
    assert!(got.is_err(), "{got:?}");
    let requests = server.requests().await;
    let elsewhere: Vec<_> = requests
        .iter()
        .filter(|r| r.host.starts_with("127.0.0.1"))
        .collect();
    assert!(
        !elsewhere.is_empty(),
        "the redirect was followed: {requests:?}"
    );
    assert!(
        elsewhere.iter().all(|r| !r.authorized),
        "the token went to 127.0.0.1: {requests:?}"
    );
}

async fn token_account(
    server: &FakeJmap,
    store: &Store,
    secrets: &MemorySecretStore,
) -> mailcrane_store::AccountId {
    let checked = check_jmap_account(&config(server), &secret(TOKEN), &options(server))
        .await
        .expect("checked");
    save_jmap_account(store, secrets, &config(server), &checked, &secret(TOKEN)).expect("saved")
}

#[tokio::test]
async fn a_token_account_syncs_and_sends() {
    use mailcrane_core::compose::{send, ComposeDraft, SendOptions};
    use mailcrane_core::events::NoListener;
    use mailcrane_core::sync::{JmapSyncer, SyncConfig};
    let server = bearer_only(TOKEN).await;
    let store = Store::open_in_memory().expect("store");
    let secrets = MemorySecretStore::new();
    let account = token_account(&server, &store, &secrets).await;

    // Sync signs in as the ffi does: the stored kind picks Bearer.
    let auth = jmap_auth(
        "alice@example.org",
        TOKEN,
        store.jmap_signs_in_with_token(account).expect("kind"),
    );
    let mut syncer = JmapSyncer::connect(
        &store,
        &NoListener,
        account,
        &server.base_url(),
        auth,
        mailcrane_jmap::ClientConfig {
            timeout: HANG_GUARD,
            extra_roots: vec![server.root_cert_der().to_vec()],
        },
        SyncConfig::default(),
    )
    .await
    .expect("connect with the token");
    let inbox = syncer
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    syncer.sync_folder(inbox).await.expect("sync");
    assert_eq!(store.list_messages(inbox, 10, 0).expect("list").len(), 1);

    let draft = ComposeDraft {
        security: Default::default(),
        priority: Default::default(),
        request_read_receipt: false,
        keep_photo_details: false,
        account_id: account,
        to: vec!["bob@example.net".into()],
        cc: vec![],
        bcc: vec![],
        subject: "Over JMAP with a token".into(),
        body_text: "Hello Bob\n".into(),
        in_reply_to: None,
        references: vec![],
        attachments: Vec::new(),
        forward_attachments_of: None,
        forward_excluded: Vec::new(),
        rich: None,
        identity: None,
    };
    let send_options = SendOptions {
        timeout: HANG_GUARD,
        extra_root_certs: vec![server.root_cert_der().to_vec()],
    };
    send(&store, &secrets, &draft, &send_options)
        .await
        .expect("sent with the token");
    assert_eq!(server.submissions().len(), 1);

    // The same secret as a password account is refused: the kind matters.
    store
        .set_jmap_signs_in_with_token(account, false)
        .expect("kind");
    assert!(send(&store, &secrets, &draft, &send_options).await.is_err());
}

#[tokio::test]
async fn update_password_takes_a_token_in_place_of_a_password() {
    use mailcrane_core::account::setup::SetupOptions;
    use mailcrane_core::account::stored::update_password;
    let server = bearer_only(TOKEN).await;
    let store = Store::open_in_memory().expect("store");
    let secrets = MemorySecretStore::new();
    let account = token_account(&server, &store, &secrets).await;
    // As if the account had been set up with a password.
    store
        .set_jmap_signs_in_with_token(account, false)
        .expect("kind");
    let setup = SetupOptions {
        timeout: HANG_GUARD,
        extra_root_certs: vec![server.root_cert_der().to_vec()],
    };

    let refused = update_password(&store, &secrets, account, &secret("app-password"), &setup).await;
    assert_eq!(
        refused,
        Err(AddAccountError::TokenRequired {
            server: Protocol::Imap
        })
    );
    assert!(!store.jmap_signs_in_with_token(account).expect("read"));

    update_password(&store, &secrets, account, &secret(TOKEN), &setup)
        .await
        .expect("updated");
    assert!(store.jmap_signs_in_with_token(account).expect("read"));
}

/// A secret store whose reads always fail, as Android's keystore does after
/// a restore to a new phone (`SecretStoreException.Invalidated`).
struct UnreadableSecrets(MemorySecretStore);

impl SecretStore for UnreadableSecrets {
    // Not shared: work runs in the caller (#1816).
    fn shared(&self) -> Option<std::sync::Arc<dyn SecretStore>> {
        None
    }
    fn put(
        &self,
        key: &SecretKey,
        value: &Secret,
    ) -> Result<(), mailcrane_core::secrets::SecretError> {
        self.0.put(key, value)
    }

    fn get(&self, _: &SecretKey) -> Result<Option<Secret>, mailcrane_core::secrets::SecretError> {
        Err(mailcrane_core::secrets::SecretError::Unavailable)
    }

    fn delete(&self, key: &SecretKey) -> Result<(), mailcrane_core::secrets::SecretError> {
        self.0.delete(key)
    }
}

/// #1194 review: a password account whose old secret can't be read still
/// takes a token in Update password, the case it exists to recover from.
#[tokio::test]
async fn update_password_takes_a_token_when_the_old_secret_is_unreadable() {
    use mailcrane_core::account::setup::SetupOptions;
    use mailcrane_core::account::stored::update_password;
    let server = bearer_only(TOKEN).await;
    let store = Store::open_in_memory().expect("store");
    let account = token_account(&server, &store, &MemorySecretStore::new()).await;
    store
        .set_jmap_signs_in_with_token(account, false)
        .expect("kind");
    let secrets = UnreadableSecrets(MemorySecretStore::new());
    let setup = SetupOptions {
        timeout: HANG_GUARD,
        extra_root_certs: vec![server.root_cert_der().to_vec()],
    };
    update_password(&store, &secrets, account, &secret(TOKEN), &setup)
        .await
        .expect("updated");
    assert!(store.jmap_signs_in_with_token(account).expect("read"));
    let saved = secrets
        .0
        .get(&SecretKey::account_password(account.0))
        .expect("read")
        .expect("saved");
    assert_eq!(saved.expose(), TOKEN.as_bytes());
}
