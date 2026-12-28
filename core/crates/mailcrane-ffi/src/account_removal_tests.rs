//! Removing an account while one of its secrets is being written (#1508,
//! #1416), and revoking its refresh token at the provider (RFC 7009, #1508).
//! Fake servers only: the token endpoint, IMAP, SMTP and JMAP from the
//! testkit, and the testkit's in-memory secret store.

use super::*;
use mailcrane_core::oauth::{token_cache, OAuthProvider, Tokens};
use mailcrane_core::secrets::{SecretError, SecretKey};
use mailcrane_store::{AccountId, NewAccount, Security};
use mailcrane_testkit::{FakeTokenEndpoint, MemorySecretStore};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Only a hang guard (#409): never a limit a slow machine could hit.
const HANG_GUARD: Duration = Duration::from_secs(60);
const REDIRECT: &str = "app.mailcrane:/oauth2redirect";

fn now() -> i64 {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs();
    i64::try_from(secs).expect("now")
}

/// The fake's provider, with its revocation endpoint when `revoking`.
fn provider(server: &FakeTokenEndpoint, revoking: bool) -> OAuthProvider {
    OAuthProvider {
        id: "google".into(),
        authorization_endpoint: url::Url::parse("https://auth.example.org/authorize").expect("url"),
        token_endpoint: url::Url::parse(&server.token_url()).expect("url"),
        client_id: "client-1".into(),
        scopes: vec!["mail".into()],
        redirect_uri: REDIRECT.into(),
        extra_auth_params: vec![],
        revocation_endpoint: revoking.then(|| url::Url::parse(&server.revoke_url()).expect("url")),
    }
}

/// Removal revoking at the fake: accounts stored as `google` get its
/// provider.
fn revocation(server: &FakeTokenEndpoint, revoking: bool) -> Revocation {
    let p = provider(server, revoking);
    Revocation {
        provider: Box::new(move |id| (id == "google").then(|| p.clone())),
        extra_roots: vec![server.root_cert_der().to_vec()],
        timeout: HANG_GUARD,
    }
}

fn new_account(email: &str, imap_port: u16, smtp_port: u16) -> NewAccount {
    NewAccount {
        display_name: "Ann".into(),
        email: email.into(),
        imap_host: "localhost".into(),
        imap_port,
        imap_security: Security::Tls,
        smtp_host: "localhost".into(),
        smtp_port,
        smtp_security: Security::Tls,
        username: email.into(),
    }
}

/// A database in `dir` with one account, signing in with OAuth (`google`)
/// when `oauth`. Returns the database path and the account id.
fn account(dir: &tempfile::TempDir, oauth: bool) -> (String, i64) {
    let path = dir.path().join("mail.db").to_string_lossy().into_owned();
    let store = Store::open(&path).expect("store");
    let id = store
        .insert_account(&new_account("ann@example.org", 993, 465))
        .expect("account");
    if oauth {
        assert!(store.set_oauth_provider(id, Some("google")).expect("oauth"));
    }
    (path, id.0)
}

/// Signs in at the fake (the browser step played by the test).
async fn sign_in(server: &FakeTokenEndpoint) -> Tokens {
    let (request, pending) =
        mailcrane_core::oauth::begin(&provider(server, false), None).expect("begin");
    let challenge = request
        .url
        .query_pairs()
        .find(|(k, _)| k == "code_challenge")
        .map(|(_, v)| v.into_owned())
        .expect("challenge");
    let code = server.authorize(&challenge, REDIRECT, "client-1");
    let redirect = format!("{REDIRECT}?code={code}&state={}", request.state);
    mailcrane_core::oauth::complete(
        &pending,
        &redirect,
        &[server.root_cert_der().to_vec()],
        HANG_GUARD,
    )
    .await
    .expect("tokens")
}

/// A finished sign-in through the FFI (`oauth_begin`, `complete_with`),
/// waiting for an account: its id and access token.
async fn finished_sign_in(server: &FakeTokenEndpoint) -> (String, String) {
    let config = crate::oauth::OAuthProviderConfig {
        id: "google".into(),
        authorization_endpoint: "https://auth.example.org/authorize".into(),
        token_endpoint: server.token_url(),
        client_id: "client-1".into(),
        scopes: vec!["mail".into()],
        redirect_uri: REDIRECT.into(),
        extra_auth_params: vec![],
    };
    let start = crate::oauth::oauth_begin(config, None).expect("begin");
    let url = url::Url::parse(&start.url).expect("url");
    let q: std::collections::HashMap<String, String> = url.query_pairs().into_owned().collect();
    let code = server.authorize(&q["code_challenge"], REDIRECT, "client-1");
    let redirect = format!("{REDIRECT}?code={code}&state={}", q["state"]);
    let id = crate::oauth::complete_with(redirect, vec![server.root_cert_der().to_vec()])
        .await
        .expect("signed in");
    let token = crate::oauth::finished_access_token(&id)
        .expect("token")
        .to_string();
    (id, token)
}

/// An OAuth account signed in at the fake: its refresh token stored, its
/// access token cached. Returns the database path, the id and the refresh
/// token.
async fn signed_in_account(
    server: &FakeTokenEndpoint,
    dir: &tempfile::TempDir,
    secrets: &MemorySecretStore,
) -> (String, i64, String) {
    let (path, id) = account(dir, true);
    let tokens = sign_in(server).await;
    let refresh = tokens.refresh_token.clone().expect("refresh token");
    token_cache()
        .save(secrets, &Store::scope_of(&path), id, &tokens, now())
        .expect("save");
    (path, id, refresh)
}

/// Waits (without blocking the runtime the fake servers run on) until the
/// revoking thread is done.
async fn finished(handle: std::thread::JoinHandle<()>) {
    let deadline = Instant::now() + HANG_GUARD;
    while !handle.is_finished() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    handle.join().expect("revoking thread");
}

/// Everything removal must leave behind: no row, no secret, no cached token.
fn assert_gone(path: &str, secrets: &MemorySecretStore, id: i64) {
    let store = Store::open(path).expect("store");
    assert!(store.get_account(AccountId(id)).expect("read").is_none());
    assert!(
        secrets.keys().is_empty(),
        "no secret left: {:?}",
        secrets.keys()
    );
    assert_eq!(token_cache().cached(store.cache_scope(), id, now()), None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn removal_revokes_the_refresh_token_once_with_its_hint() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let dir = tempfile::tempdir().expect("tempdir");
    let secrets = MemorySecretStore::new();
    let (path, id, refresh) = signed_in_account(&server, &dir, &secrets).await;

    let handle = remove_account_revoking(&path, &secrets, id, &revocation(&server, true))
        .expect("removed")
        .expect("revoking");
    // Removal doesn't wait: poll the fake's record, with a deadline.
    let deadline = Instant::now() + HANG_GUARD;
    while server.revoked().is_empty() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    finished(handle).await;
    assert_eq!(server.revoked(), [refresh], "exactly once");
    assert_eq!(server.revoke_hints(), ["refresh_token"]);
    assert_gone(&path, &secrets, id);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_provider_without_an_endpoint_or_no_refresh_token_sends_nothing() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    // No revocation endpoint (Microsoft, say).
    let dir = tempfile::tempdir().expect("tempdir");
    let secrets = MemorySecretStore::new();
    let (path, id, _) = signed_in_account(&server, &dir, &secrets).await;
    let handle =
        remove_account_revoking(&path, &secrets, id, &revocation(&server, false)).expect("removed");
    assert!(handle.is_none());
    assert_gone(&path, &secrets, id);

    // An OAuth account already signed out: no refresh token to revoke.
    let dir = tempfile::tempdir().expect("tempdir");
    let secrets = MemorySecretStore::new();
    let (path, id) = account(&dir, true);
    let handle =
        remove_account_revoking(&path, &secrets, id, &revocation(&server, true)).expect("removed");
    assert!(handle.is_none());
    assert_gone(&path, &secrets, id);

    // A password account.
    let dir = tempfile::tempdir().expect("tempdir");
    let secrets = MemorySecretStore::new();
    let (path, id) = account(&dir, false);
    secrets
        .put(
            &SecretKey::account_password(id),
            &Secret::from_string("pw".into()),
        )
        .expect("put");
    let handle =
        remove_account_revoking(&path, &secrets, id, &revocation(&server, true)).expect("removed");
    assert!(handle.is_none());
    assert_gone(&path, &secrets, id);

    // A provider id this build doesn't know (an older build's): skipped.
    // The store only takes `google`, so here no id is known.
    let dir = tempfile::tempdir().expect("tempdir");
    let secrets = MemorySecretStore::new();
    let (path, id, _) = signed_in_account(&server, &dir, &secrets).await;
    let unknown = Revocation {
        provider: Box::new(|_| None),
        ..revocation(&server, true)
    };
    let handle = remove_account_revoking(&path, &secrets, id, &unknown).expect("removed");
    assert!(handle.is_none());
    assert_gone(&path, &secrets, id);

    assert!(server.revoked().is_empty(), "nothing sent");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_slow_or_down_provider_never_holds_up_removal() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    // The revocation is held: removal returns all the same. The proof is
    // the fake's state, not the clock (#3195): the provider never answers
    // until `release` below, and the revocation's own timeout is
    // `HANG_GUARD`, so a removal that waited for it could only return once
    // the revoke had timed out, and "still held" would fail.
    let dir = tempfile::tempdir().expect("tempdir");
    let secrets = MemorySecretStore::new();
    let (path, id, refresh) = signed_in_account(&server, &dir, &secrets).await;
    let hold = server.hold_next_revoke();
    let started = Instant::now();
    let handle = remove_account_revoking(&path, &secrets, id, &revocation(&server, true))
        .expect("removed")
        .expect("revoking");
    // A hang guard only: the revoke is held for up to `HANG_GUARD` (60 s),
    // so a removal that waited for it shows as 30 s or more on any machine.
    assert!(
        started.elapsed() < HANG_GUARD / 2,
        "removal waited for the held revocation: {:?}",
        started.elapsed()
    );
    // Removal is done while the provider hasn't answered: everything local
    // is gone, the revocation reached the provider (before or after removal
    // returned, either way), and it is still held there.
    assert_gone(&path, &secrets, id);
    tokio::time::timeout(HANG_GUARD, hold.reached())
        .await
        .expect("the revocation arrived");
    assert!(
        !handle.is_finished(),
        "still held: the revocation ended before the provider answered"
    );
    hold.release();
    finished(handle).await;
    assert_eq!(server.revoked(), [refresh]);

    // The provider is down: removal succeeds, the revocation only fails.
    server.outage(true);
    let dir = tempfile::tempdir().expect("tempdir");
    let secrets = MemorySecretStore::new();
    let (path, id) = account(&dir, true);
    secrets
        .put(
            &SecretKey::oauth_refresh_token(id),
            &Secret::from_string("refresh-down".into()),
        )
        .expect("put");
    let handle = remove_account_revoking(&path, &secrets, id, &revocation(&server, true))
        .expect("removed")
        .expect("revoking");
    assert_gone(&path, &secrets, id);
    finished(handle).await;
    assert_eq!(server.revoked().len(), 1, "the outage recorded nothing");
}

/// Every event at every level, with its fields, from the current thread.
#[derive(Default)]
struct Captured(Mutex<String>);

struct Everything(Arc<Captured>);

impl tracing::Subscriber for Everything {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        let mut text = String::new();
        span.record(&mut Fields(&mut text));
        if let Ok(mut all) = self.0 .0.lock() {
            all.push_str(&text);
        }
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, values: &tracing::span::Record<'_>) {
        let mut text = String::new();
        values.record(&mut Fields(&mut text));
        if let Ok(mut all) = self.0 .0.lock() {
            all.push_str(&text);
        }
    }
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        let mut text = String::new();
        event.record(&mut Fields(&mut text));
        if let Ok(mut all) = self.0 .0.lock() {
            all.push_str(&text);
            all.push('\n');
        }
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

struct Fields<'a>(&'a mut String);

impl tracing::field::Visit for Fields<'_> {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        self.0.push_str(&format!(" {}={value:?}", field.name()));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_log_never_holds_the_refresh_token() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let dir = tempfile::tempdir().expect("tempdir");
    let secrets = MemorySecretStore::new();
    let (path, id, refresh) = signed_in_account(&server, &dir, &secrets).await;
    let captured = Arc::new(Captured::default());
    // The subscriber is this thread's only, so everything runs here: the
    // removal starts no revoking thread, and the test does its work.
    let how = revocation(&server, false);
    let p = provider(&server, true);
    let roots = vec![server.root_cert_der().to_vec()];
    let token = Secret::from_string(refresh.clone());
    // #2413: a sign-in whose refresh token can't be written drops it, at a
    // provider without an endpoint here, so it's logged on this thread.
    let signed_in = sign_in(&server).await;
    let failing = PutFailsOnce {
        inner: MemorySecretStore::new(),
        fail_next: AtomicBool::new(true),
    };
    let scope = Store::scope_of(&path);
    let no_endpoint = provider(&server, false);
    let subscriber = Everything(captured.clone());
    let (removed, saved) = tokio::task::block_in_place(|| {
        tracing::subscriber::with_default(subscriber, || {
            tracing::callsite::rebuild_interest_cache();
            let removed = remove_account_revoking(&path, &secrets, id, &how);
            // Once revoked, once refused (the provider down).
            revoke_now(Some(id), &p, &token, &roots, HANG_GUARD);
            server.outage(true);
            revoke_now(Some(id), &p, &token, &roots, HANG_GUARD);
            let saved = tokio::runtime::Handle::current().block_on(token_cache().save_signed_in(
                &failing,
                &scope,
                id + 1,
                &signed_in,
                now(),
                HANG_GUARD,
                Some(&no_endpoint),
                &roots,
                &|| false,
            ));
            (removed, saved)
        })
    });
    assert!(matches!(removed, Ok(None)));
    assert!(saved.is_err());
    assert_eq!(server.revoked(), std::slice::from_ref(&refresh));
    let log = captured.0.lock().expect("lock").clone();
    assert!(log.contains("refresh token revoked"), "{log}");
    assert!(log.contains("refresh token not revoked"), "{log}");
    assert!(
        log.contains("dropped refresh token not revoked: no endpoint"),
        "{log}"
    );
    assert!(!log.contains(&refresh), "the log holds the refresh token");
    let dropped = signed_in.refresh_token.as_deref().expect("refresh token");
    assert!(!log.contains(dropped), "the log holds the dropped token");
    assert!(!log.contains("refresh-"), "{log}");
}

/// #1508: a refresh held at the provider while the account is removed, then answered.
async fn a_refresh_racing_removal_keeps_nothing(rotate: bool) {
    let server = FakeTokenEndpoint::start().await.expect("server");
    if rotate {
        server.rotate_refresh_tokens();
    }
    let dir = tempfile::tempdir().expect("tempdir");
    let secrets = MemorySecretStore::new();
    let (path, id) = account(&dir, true);
    let scope = Store::scope_of(&path);
    // Signed in long ago: the access token has expired, so the next one needs a refresh.
    token_cache()
        .save(&secrets, &scope, id, &sign_in(&server).await, 0)
        .expect("save");
    let hold = server.hold_next_refresh();
    let p = provider(&server, false);
    let roots = [server.root_cert_der().to_vec()];
    let refreshing =
        token_cache().access_token(&secrets, &scope, id, &p, now(), &roots, HANG_GUARD);
    let removing = async {
        hold.reached().await;
        remove_account_with(&path, &secrets, id).expect("removed");
        hold.release();
    };
    let (result, ()) = tokio::join!(refreshing, removing);
    assert!(result.is_err(), "no token for a removed account");
    assert_gone(&path, &secrets, id);
    assert_eq!(server.grants(), ["authorization_code", "refresh_token"]);
}

#[tokio::test]
async fn a_refresh_that_finishes_after_removal_keeps_no_rotated_token() {
    a_refresh_racing_removal_keeps_nothing(true).await;
}

#[tokio::test]
async fn a_refresh_that_finishes_after_removal_caches_nothing() {
    a_refresh_racing_removal_keeps_nothing(false).await;
}

/// #1881: a refresh held at the provider while the account is removed,
/// then answered. Whichever token the provider holds at the end is revoked,
/// once. The removal's own revocation is held until the refresh is answered,
/// so the provider still takes the token the refresh sent.
async fn a_refresh_racing_removal_revokes_the_token_live_at_the_end(rotate: bool) {
    let server = FakeTokenEndpoint::start().await.expect("server");
    if rotate {
        server.rotate_refresh_tokens();
    }
    let dir = tempfile::tempdir().expect("tempdir");
    let secrets = MemorySecretStore::new();
    let (path, id) = account(&dir, true);
    let scope = Store::scope_of(&path);
    // Signed in long ago: the access token has expired, so the next one needs a refresh.
    token_cache()
        .save(&secrets, &scope, id, &sign_in(&server).await, 0)
        .expect("save");
    let refresh_held = server.hold_next_refresh();
    let p = provider(&server, true);
    let roots = [server.root_cert_der().to_vec()];
    let refreshing =
        token_cache().access_token(&secrets, &scope, id, &p, now(), &roots, HANG_GUARD);
    let removing = async {
        refresh_held.reached().await;
        let revoke_held = server.hold_next_revoke();
        let handle = remove_account_revoking(&path, &secrets, id, &revocation(&server, true))
            .expect("removed")
            .expect("revoking");
        revoke_held.reached().await;
        refresh_held.release();
        (handle, revoke_held)
    };
    let (result, (handle, revoke_held)) = tokio::join!(refreshing, removing);
    assert!(result.is_err(), "no token for a removed account");
    revoke_held.release();
    finished(handle).await;
    // The refresh revokes a rotated token on a thread of its own: waited for through the fake's record.
    let deadline = Instant::now() + HANG_GUARD;
    while !server.live_refresh_tokens().is_empty() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let issued = server.issued_refresh_tokens();
    let last = issued.last().expect("issued").clone();
    let revoked = server.revoked();
    assert_eq!(
        server.live_refresh_tokens(),
        Vec::<String>::new(),
        "nothing live: {revoked:?}"
    );
    assert_eq!(
        revoked.iter().filter(|t| **t == last).count(),
        1,
        "the last issued, once: {revoked:?}"
    );
    assert_eq!(issued.len(), if rotate { 2 } else { 1 });
    assert_eq!(
        revoked.len(),
        issued.len(),
        "each issued token at most once: {revoked:?}"
    );
    assert_gone(&path, &secrets, id);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refresh_racing_removal_revokes_the_rotated_token_live_at_the_end() {
    a_refresh_racing_removal_revokes_the_token_live_at_the_end(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refresh_racing_removal_revokes_a_token_that_never_rotates_once() {
    // Google keeps the refresh token: the one token is revoked once, not twice.
    a_refresh_racing_removal_revokes_the_token_live_at_the_end(false).await;
}

/// #1881: a refresh still out when the account is removed, at a provider
/// with no revocation endpoint: nothing is sent, as before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refresh_racing_removal_sends_nothing_without_an_endpoint() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    server.rotate_refresh_tokens();
    let dir = tempfile::tempdir().expect("tempdir");
    let secrets = MemorySecretStore::new();
    let (path, id) = account(&dir, true);
    let scope = Store::scope_of(&path);
    token_cache()
        .save(&secrets, &scope, id, &sign_in(&server).await, 0)
        .expect("save");
    let hold = server.hold_next_refresh();
    let p = provider(&server, false);
    let roots = [server.root_cert_der().to_vec()];
    let refreshing =
        token_cache().access_token(&secrets, &scope, id, &p, now(), &roots, HANG_GUARD);
    let removing = async {
        hold.reached().await;
        let handle = remove_account_revoking(&path, &secrets, id, &revocation(&server, false))
            .expect("removed");
        assert!(handle.is_none());
        hold.release();
    };
    let (result, ()) = tokio::join!(refreshing, removing);
    assert!(result.is_err(), "no token for a removed account");
    assert_eq!(server.issued_refresh_tokens().len(), 2, "rotated");
    assert!(server.revoked().is_empty(), "nothing sent");
    assert_gone(&path, &secrets, id);
}

#[tokio::test]
async fn a_sign_in_attached_after_removal_stores_nothing() {
    // #1508: `attach_with` for an account removed meanwhile.
    let server = FakeTokenEndpoint::start().await.expect("server");
    let (sign_in_id, _) = finished_sign_in(&server).await;
    let dir = tempfile::tempdir().expect("tempdir");
    let secrets = MemorySecretStore::new();
    let (path, id) = account(&dir, true);
    remove_account_with(&path, &secrets, id).expect("removed");
    let how = Revocation::default();
    let scope = Store::scope_of(&path);
    assert_eq!(
        crate::oauth::attach_with(&secrets, &scope, &sign_in_id, id, "google", &how, &|| false)
            .await,
        Err(crate::oauth::OAuthFailure::ReauthRequired)
    );
    assert_gone(&path, &secrets, id);
}

/// #2393: a sign-in attached after its account's removal finished stores
/// nothing, and the refresh token it dropped is revoked at the provider
/// stored for the account, once, with its hint (RFC 7009 §2.1).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sign_in_attached_after_removal_revokes_its_refresh_token() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let (sign_in_id, _) = finished_sign_in(&server).await;
    let dir = tempfile::tempdir().expect("tempdir");
    let secrets = MemorySecretStore::new();
    let (path, id) = account(&dir, true);
    remove_account_with(&path, &secrets, id).expect("removed");
    let how = revocation(&server, true);
    let scope = Store::scope_of(&path);
    assert_eq!(
        crate::oauth::attach_with(&secrets, &scope, &sign_in_id, id, "google", &how, &|| false)
            .await,
        Err(crate::oauth::OAuthFailure::ReauthRequired)
    );
    assert_gone(&path, &secrets, id);
    none_live(&server).await;
    assert_eq!(server.revoked(), server.issued_refresh_tokens(), "once");
    assert_eq!(server.revoke_hints(), ["refresh_token"]);
    // Used up: attached again, it finds nothing, and revokes nothing more.
    assert_eq!(
        crate::oauth::attach_with(&secrets, &scope, &sign_in_id, id, "google", &how, &|| false)
            .await,
        Err(crate::oauth::OAuthFailure::NoSuchSignIn)
    );
    assert_eq!(server.revoked().len(), 1);
}

/// #2393: the same at a provider without a revocation endpoint, or one
/// Mailcrane doesn't know: nothing is sent, and the result is the same.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sign_in_attached_after_removal_sends_nothing_without_an_endpoint() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    for how in [revocation(&server, false), Revocation::default()] {
        let (sign_in_id, _) = finished_sign_in(&server).await;
        let dir = tempfile::tempdir().expect("tempdir");
        let secrets = MemorySecretStore::new();
        let (path, id) = account(&dir, true);
        remove_account_with(&path, &secrets, id).expect("removed");
        let scope = Store::scope_of(&path);
        assert_eq!(
            crate::oauth::attach_with(&secrets, &scope, &sign_in_id, id, "google", &how, &|| false)
                .await,
            Err(crate::oauth::OAuthFailure::ReauthRequired)
        );
        assert_gone(&path, &secrets, id);
    }
    assert!(server.revoked().is_empty(), "nothing sent");
}

/// #2393: adding an account whose removal finished while its sign-in was
/// attached (its id tombstoned before the attach) keeps nothing, and the
/// sign-in's refresh token is revoked.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn adding_an_account_removed_during_its_attach_revokes_its_token() {
    use mailcrane_testkit::{FakeImap, FakeSmtp};
    let server = FakeTokenEndpoint::start().await.expect("server");
    let (sign_in_id, token) = finished_sign_in(&server).await;
    let imap = FakeImap::builder()
        .user("ann@example.org", "unused")
        .xoauth2_token(token)
        .start()
        .await
        .expect("fake imap");
    let smtp = FakeSmtp::builder().start().await.expect("fake smtp");
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("mail.db").to_string_lossy().into_owned();
    // Created first: the scope is the file's canonical path.
    drop(Store::open(&path).expect("store"));
    let scope = Store::scope_of(&path);
    let mut config =
        mailcrane_core::oauth::providers::google::account_config("ann@example.org", "Ann");
    config.imap.host = "localhost".into();
    config.imap.port = u32::from(imap.addr().port());
    config.smtp.host = "localhost".into();
    config.smtp.port = u32::from(smtp.addr().port());
    let options = core::SetupOptions {
        timeout: HANG_GUARD,
        extra_root_certs: vec![imap.root_cert_der().to_vec(), smtp.root_cert_der().to_vec()],
    };
    // The first account in a new database gets id 1: its removal ran to its
    // end before the attach.
    token_cache().remove_account(&scope, 1);
    assert!(token_cache().removal_succeeded(&scope, 1, None).is_empty());
    let how = revocation(&server, true);
    let secrets = MemorySecretStore::new();
    assert_eq!(
        add_oauth_revoking(
            &path,
            &secrets,
            &sign_in_id,
            &config,
            "google",
            &options,
            &how
        )
        .await,
        Err(AddAccountError::SaveFailed)
    );
    let store = Store::open(&path).expect("store");
    assert!(store.list_accounts().expect("list").is_empty(), "no row");
    assert!(secrets.keys().is_empty(), "no secret left");
    none_live(&server).await;
    assert_eq!(server.revoked(), server.issued_refresh_tokens(), "once");
}

/// A sign-in at `server` added as a new account in the database at `path`
/// through `secrets`, revoking as `how` says: fake IMAP and SMTP servers
/// take its access token.
async fn add_signed_in(
    server: &FakeTokenEndpoint,
    path: &str,
    secrets: &dyn SecretStore,
    how: &Revocation,
) -> Result<i64, AddAccountError> {
    use mailcrane_testkit::{FakeImap, FakeSmtp};
    let (sign_in_id, token) = finished_sign_in(server).await;
    let imap = FakeImap::builder()
        .user("ann@example.org", "unused")
        .xoauth2_token(token)
        .start()
        .await
        .expect("fake imap");
    let smtp = FakeSmtp::builder().start().await.expect("fake smtp");
    let mut config =
        mailcrane_core::oauth::providers::google::account_config("ann@example.org", "Ann");
    config.imap.host = "localhost".into();
    config.imap.port = u32::from(imap.addr().port());
    config.smtp.host = "localhost".into();
    config.smtp.port = u32::from(smtp.addr().port());
    let options = core::SetupOptions {
        timeout: HANG_GUARD,
        extra_root_certs: vec![imap.root_cert_der().to_vec(), smtp.root_cert_der().to_vec()],
    };
    add_oauth_revoking(path, secrets, &sign_in_id, &config, "google", &options, how).await
}

/// A new database in `dir`, created so its scope is the file's canonical
/// path: the path and the scope.
fn new_database(dir: &tempfile::TempDir) -> (String, String) {
    let path = dir.path().join("mail.db").to_string_lossy().into_owned();
    drop(Store::open(&path).expect("store"));
    let scope = Store::scope_of(&path);
    (path, scope)
}

/// A secret store whose next write stores the value and then reports a
/// failure, as a keychain may (#2413).
struct PutWritesThenFails {
    inner: MemorySecretStore,
    fail_next: AtomicBool,
}

impl SecretStore for PutWritesThenFails {
    // Not shared: work runs in the caller (#1816).
    fn shared(&self) -> Option<std::sync::Arc<dyn SecretStore>> {
        None
    }
    fn put(&self, key: &SecretKey, value: &Secret) -> Result<(), SecretError> {
        self.inner.put(key, value)?;
        if self.fail_next.swap(false, Ordering::SeqCst) {
            return Err(SecretError::Unavailable);
        }
        Ok(())
    }
    fn get(&self, key: &SecretKey) -> Result<Option<Secret>, SecretError> {
        self.inner.get(key)
    }
    fn delete(&self, key: &SecretKey) -> Result<(), SecretError> {
        self.inner.delete(key)
    }
}

/// #2413: adding an account whose refresh token can't be written fails and
/// leaves nothing: no row, no secret, and the provider's grant revoked once
/// (RFC 7009 §2.1). A second add then succeeds, under a new id, and keeps
/// its token live.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_add_revokes_its_refresh_token_and_the_next_add_succeeds() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let dir = tempfile::tempdir().expect("tempdir");
    let (path, _) = new_database(&dir);
    let how = revocation(&server, true);
    let secrets = PutFailsOnce {
        inner: MemorySecretStore::new(),
        fail_next: AtomicBool::new(true),
    };
    assert_eq!(
        add_signed_in(&server, &path, &secrets, &how).await,
        Err(AddAccountError::SaveFailed)
    );
    let store = Store::open(&path).expect("store");
    assert!(store.list_accounts().expect("list").is_empty(), "no row");
    assert!(secrets.inner.keys().is_empty(), "no secret left");
    none_live(&server).await;
    assert_eq!(server.revoked(), server.issued_refresh_tokens(), "once");
    assert_eq!(server.revoke_hints(), ["refresh_token"]);

    // The failed add's id stays tombstoned: ids are never reused, so the
    // next add isn't refused for it.
    let id = add_signed_in(&server, &path, &secrets, &how)
        .await
        .expect("added");
    assert_ne!(id, 1, "a new id");
    let stored = secrets
        .inner
        .get(&SecretKey::oauth_refresh_token(id))
        .expect("read")
        .map(|s| String::from_utf8(s.expose().to_vec()).expect("text"));
    let issued = server.issued_refresh_tokens();
    assert_eq!(stored.as_deref(), issued.last().map(String::as_str));
    assert_eq!(server.live_refresh_tokens(), issued.get(1..).expect("two"));
    assert_eq!(server.revoked().len(), 1, "the kept one isn't revoked");
}

/// #2413: a keychain that stored the token but reported a failure: the add
/// fails, and the removal it then runs deletes what was stored. Nothing is
/// left stored or live.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_add_whose_write_was_kept_leaves_nothing_stored() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let dir = tempfile::tempdir().expect("tempdir");
    let (path, _) = new_database(&dir);
    let secrets = PutWritesThenFails {
        inner: MemorySecretStore::new(),
        fail_next: AtomicBool::new(true),
    };
    assert_eq!(
        add_signed_in(&server, &path, &secrets, &revocation(&server, true)).await,
        Err(AddAccountError::SaveFailed)
    );
    let store = Store::open(&path).expect("store");
    assert!(store.list_accounts().expect("list").is_empty(), "no row");
    assert!(secrets.inner.keys().is_empty(), "no secret left");
    none_live(&server).await;
}

/// A secret store that is locked: no write or delete works (#2413 review).
struct Locked {
    inner: MemorySecretStore,
}

impl SecretStore for Locked {
    // Not shared: work runs in the caller (#1816).
    fn shared(&self) -> Option<std::sync::Arc<dyn SecretStore>> {
        None
    }
    fn put(&self, _: &SecretKey, _: &Secret) -> Result<(), SecretError> {
        Err(SecretError::Unavailable)
    }
    fn get(&self, key: &SecretKey) -> Result<Option<Secret>, SecretError> {
        self.inner.get(key)
    }
    fn delete(&self, _: &SecretKey) -> Result<(), SecretError> {
        Err(SecretError::Unavailable)
    }
}

/// #2413 review: with the keychain locked, the removal a failed add runs
/// can't delete its secrets and fails; the row goes anyway, so the same
/// account can be added again once the keychain works, and the token is
/// still revoked.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_add_with_a_locked_keychain_leaves_no_row() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let dir = tempfile::tempdir().expect("tempdir");
    let (path, _) = new_database(&dir);
    let how = revocation(&server, true);
    let locked = Locked {
        inner: MemorySecretStore::new(),
    };
    assert_eq!(
        add_signed_in(&server, &path, &locked, &how).await,
        Err(AddAccountError::SaveFailed)
    );
    let store = Store::open(&path).expect("store");
    assert!(store.list_accounts().expect("list").is_empty(), "no row");
    none_live(&server).await;
    let secrets = MemorySecretStore::new();
    assert!(
        add_signed_in(&server, &path, &secrets, &how).await.is_ok(),
        "added again"
    );
}

/// #2413: an add whose attach runs while a removal of its new id is still
/// under way (a tombstone with nothing finished): its row goes through the
/// removal path, not a bare delete, so the token the attach kept for the
/// removal is deleted and revoked; one whose write failed is revoked too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_add_during_a_pending_removal_leaves_nothing() {
    for fail in [false, true] {
        let server = FakeTokenEndpoint::start().await.expect("server");
        let dir = tempfile::tempdir().expect("tempdir");
        let (path, scope) = new_database(&dir);
        // The first account in a new database gets id 1: a removal of it is
        // under way when it's attached.
        token_cache().remove_account(&scope, 1);
        let secrets = PutFailsOnce {
            inner: MemorySecretStore::new(),
            fail_next: AtomicBool::new(fail),
        };
        assert_eq!(
            add_signed_in(&server, &path, &secrets, &revocation(&server, true)).await,
            Err(AddAccountError::SaveFailed),
            "fail: {fail}"
        );
        let store = Store::open(&path).expect("store");
        assert!(store.list_accounts().expect("list").is_empty(), "no row");
        assert!(
            secrets.inner.keys().is_empty(),
            "no secret left (fail: {fail}): {:?}",
            secrets.inner.keys()
        );
        none_live(&server).await;
        assert_eq!(server.revoked(), server.issued_refresh_tokens(), "once");
    }
}

/// Waits until no revocation at `server` is under way, as threads of their
/// own revoke (#2413 review): what they sent is then in `server.revoked()`.
async fn settled(server: &FakeTokenEndpoint) {
    assert!(
        mailcrane_core::oauth::revocations_settled(&provider(server, true), HANG_GUARD).await,
        "revocations settled"
    );
}

/// The two keychains that fail a sign-in's write (#2413): one that stores
/// nothing, and one that stores the value and then reports a failure. Each
/// fails only once `fail_next` is set.
fn failing_keychains() -> (PutFailsOnce, PutWritesThenFails) {
    (
        PutFailsOnce {
            inner: MemorySecretStore::new(),
            fail_next: AtomicBool::new(false),
        },
        PutWritesThenFails {
            inner: MemorySecretStore::new(),
            fail_next: AtomicBool::new(false),
        },
    )
}

/// #2425 (#2413 review): signing an account in again when the new refresh
/// token can't be written fails and keeps the account, and revokes nothing:
/// at Google, revoking the new token would end the whole grant, and with it
/// the account's own token. A keychain that kept the new one anyway leaves
/// the account that one, live.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn signing_in_again_whose_write_fails_revokes_nothing() {
    use mailcrane_testkit::{FakeImap, FakeSmtp};
    let (fails, writes_then_fails) = failing_keychains();
    let keychains: [(&dyn SecretStore, &AtomicBool, &MemorySecretStore, bool); 2] = [
        (&fails, &fails.fail_next, &fails.inner, false),
        (
            &writes_then_fails,
            &writes_then_fails.fail_next,
            &writes_then_fails.inner,
            true,
        ),
    ];
    for (secrets, fail_next, inner, writes) in keychains {
        let server = FakeTokenEndpoint::start().await.expect("server");
        let (sign_in_id, token) = finished_sign_in(&server).await;
        let imap = FakeImap::builder()
            .user("ann@example.org", "unused")
            .xoauth2_token(token)
            .start()
            .await
            .expect("fake imap");
        let smtp = FakeSmtp::builder().start().await.expect("fake smtp");
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("mail.db").to_string_lossy().into_owned();
        let id = {
            let store = Store::open(&path).expect("store");
            let id = store
                .insert_account(&new_account(
                    "ann@example.org",
                    imap.addr().port(),
                    smtp.addr().port(),
                ))
                .expect("account");
            assert!(store.set_oauth_provider(id, Some("google")).expect("oauth"));
            id.0
        };
        let old = Secret::from_string("old-token".into());
        secrets
            .put(&SecretKey::oauth_refresh_token(id), &old)
            .expect("put");
        fail_next.store(true, Ordering::SeqCst);
        let options = core::SetupOptions {
            timeout: HANG_GUARD,
            extra_root_certs: vec![imap.root_cert_der().to_vec(), smtp.root_cert_der().to_vec()],
        };
        let how = revocation(&server, true);
        assert_eq!(
            sign_in_again_revoking(&path, secrets, &sign_in_id, id, &options, &how).await,
            Err(AddAccountError::SaveFailed)
        );
        let stored = inner
            .get(&SecretKey::oauth_refresh_token(id))
            .expect("read")
            .map(|s| String::from_utf8(s.expose().to_vec()).expect("text"));
        let issued = server.issued_refresh_tokens();
        let expected = if writes {
            issued.last().cloned()
        } else {
            Some("old-token".to_owned())
        };
        assert_eq!(stored, expected, "writes: {writes}");
        assert!(Store::open(&path)
            .expect("store")
            .get_account(AccountId(id))
            .expect("read")
            .is_some());
        settled(&server).await;
        assert_eq!(server.revoked(), Vec::<String>::new(), "writes: {writes}");
        assert_eq!(server.live_refresh_tokens(), issued, "writes: {writes}");
    }
}

/// #2413 review: a failed add for a Google user that already has an
/// account here under another address (a dot or googlemail.com variant
/// that `ensure_not_added` can't see) revokes nothing: at Google, revoking
/// the new token would end the whole grant and sign that account out.
/// Whatever the keychain did with the new token, the row and the secret
/// go, and the account already there keeps its token, live.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_add_never_revokes_a_grant_another_account_may_use() {
    let (fails, writes_then_fails) = failing_keychains();
    let keychains: [(&dyn SecretStore, &AtomicBool, &MemorySecretStore); 2] = [
        (&fails, &fails.fail_next, &fails.inner),
        (
            &writes_then_fails,
            &writes_then_fails.fail_next,
            &writes_then_fails.inner,
        ),
    ];
    for (secrets, fail_next, inner) in keychains {
        let server = FakeTokenEndpoint::start().await.expect("server");
        let dir = tempfile::tempdir().expect("tempdir");
        let (path, _) = new_database(&dir);
        let existing = {
            let store = Store::open(&path).expect("store");
            let id = store
                .insert_account(&new_account("first.last@example.org", 993, 465))
                .expect("account");
            assert!(store.set_oauth_provider(id, Some("google")).expect("oauth"));
            id
        };
        let kept = sign_in(&server).await;
        let kept_refresh = kept.refresh_token.clone().expect("refresh token");
        secrets
            .put(
                &SecretKey::oauth_refresh_token(existing.0),
                &Secret::from_string(kept_refresh.clone()),
            )
            .expect("put");
        fail_next.store(true, Ordering::SeqCst);
        assert_eq!(
            add_signed_in(&server, &path, secrets, &revocation(&server, true)).await,
            Err(AddAccountError::SaveFailed)
        );
        let store = Store::open(&path).expect("store");
        let ids: Vec<AccountId> = store
            .list_accounts()
            .expect("list")
            .into_iter()
            .map(|a| a.id)
            .collect();
        assert_eq!(ids, [existing], "only the account already there");
        assert_eq!(inner.keys().len(), 1, "only its secret: {:?}", inner.keys());
        settled(&server).await;
        assert_eq!(server.revoked(), Vec::<String>::new(), "nothing revoked");
        assert!(server.live_refresh_tokens().contains(&kept_refresh));
    }
}

/// #2413 review: a failed add revokes nothing while another finished
/// sign-in at the same provider waits for its account: it may be the same
/// user's, and the revoke would end its grant too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_add_never_revokes_while_another_sign_in_waits() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let dir = tempfile::tempdir().expect("tempdir");
    let (path, _) = new_database(&dir);
    let (waiting, _) = finished_sign_in(&server).await;
    let waiting_refresh = server
        .issued_refresh_tokens()
        .last()
        .cloned()
        .expect("issued");
    let secrets = PutFailsOnce {
        inner: MemorySecretStore::new(),
        fail_next: AtomicBool::new(true),
    };
    assert_eq!(
        add_signed_in(&server, &path, &secrets, &revocation(&server, true)).await,
        Err(AddAccountError::SaveFailed)
    );
    settled(&server).await;
    assert_eq!(server.revoked(), Vec::<String>::new(), "nothing revoked");
    assert!(server.live_refresh_tokens().contains(&waiting_refresh));
    assert!(crate::oauth::finished_access_token(&waiting).is_some());
}

/// #2413 review: a failed add revokes nothing while another sign-in at the
/// same provider is still trading its code: out of `pending` and not yet in
/// `finished`, its new grant would be ended by the revoke all the same.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_add_never_revokes_while_another_sign_in_trades_its_code() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let dir = tempfile::tempdir().expect("tempdir");
    let (path, _) = new_database(&dir);
    let held = server.hold_next_code();
    let again = server.clone();
    let trading = tokio::spawn(async move { finished_sign_in(&again).await });
    tokio::time::timeout(HANG_GUARD, held.reached())
        .await
        .expect("the code exchange arrived");
    let secrets = PutFailsOnce {
        inner: MemorySecretStore::new(),
        fail_next: AtomicBool::new(true),
    };
    assert_eq!(
        add_signed_in(&server, &path, &secrets, &revocation(&server, true)).await,
        Err(AddAccountError::SaveFailed)
    );
    settled(&server).await;
    assert_eq!(server.revoked(), Vec::<String>::new(), "nothing revoked");
    held.release();
    let (waiting, _) = tokio::time::timeout(HANG_GUARD, trading)
        .await
        .expect("signed in")
        .expect("task");
    assert!(crate::oauth::finished_access_token(&waiting).is_some());
    assert_eq!(
        server.revoked(),
        Vec::<String>::new(),
        "still nothing revoked"
    );
}

/// A sign-in at `server` started through the FFI (`oauth_begin`) and
/// approved in the browser, not yet back: its state and the redirect that
/// finishes it.
fn started_sign_in(server: &FakeTokenEndpoint) -> (String, String) {
    let config = crate::oauth::OAuthProviderConfig {
        id: "google".into(),
        authorization_endpoint: "https://auth.example.org/authorize".into(),
        token_endpoint: server.token_url(),
        client_id: "client-1".into(),
        scopes: vec!["mail".into()],
        redirect_uri: REDIRECT.into(),
        extra_auth_params: vec![],
    };
    let start = crate::oauth::oauth_begin(config, None).expect("begin");
    let url = url::Url::parse(&start.url).expect("url");
    let q: std::collections::HashMap<String, String> = url.query_pairs().into_owned().collect();
    let code = server.authorize(&q["code_challenge"], REDIRECT, "client-1");
    let redirect = format!("{REDIRECT}?code={code}&state={}", q["state"]);
    (q["state"].clone(), redirect)
}

/// #2413 review: a failed add revokes nothing while another sign-in at the
/// same provider has started and not yet come back from the browser: the
/// user may already have approved it, and the revoke would end that grant.
/// #2440: up to shortly before it is `PENDING_SHARED_FOR` old. The age keeps
/// a margin of `SLOW_ADD`: the add starts a fake IMAP and SMTP server and
/// a TLS handshake after the sign-in is backdated, which took over a second
/// on a loaded Windows runner, and the sign-in aged past the limit meanwhile
/// (#2827).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_add_never_revokes_while_another_sign_in_is_pending() {
    const SLOW_ADD: Duration = Duration::from_secs(30);
    let young = [Duration::ZERO, crate::oauth::PENDING_SHARED_FOR - SLOW_ADD];
    for age in young {
        let server = FakeTokenEndpoint::start().await.expect("server");
        let dir = tempfile::tempdir().expect("tempdir");
        let (path, _) = new_database(&dir);
        let (state, redirect) = started_sign_in(&server);
        crate::oauth::backdate_pending(&state, age);
        let secrets = PutFailsOnce {
            inner: MemorySecretStore::new(),
            fail_next: AtomicBool::new(true),
        };
        assert_eq!(
            add_signed_in(&server, &path, &secrets, &revocation(&server, true)).await,
            Err(AddAccountError::SaveFailed)
        );
        settled(&server).await;
        assert_eq!(
            server.revoked(),
            Vec::<String>::new(),
            "nothing revoked (age {age:?})"
        );
        let id = crate::oauth::complete_with(redirect, vec![server.root_cert_der().to_vec()])
            .await
            .expect("the pending sign-in still finishes");
        assert!(crate::oauth::finished_access_token(&id).is_some());
    }
}

/// #2440: a sign-in started `PENDING_SHARED_FOR` ago or longer and never
/// back from the browser no longer keeps a failed add's token live: the
/// add (through `add_oauth_revoking`, or `attach_with` alone) revokes it
/// once. The old sign-in still finishes afterwards: it is forgotten only
/// after `PENDING_FOR`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_add_revokes_once_another_pending_sign_in_is_old() {
    let old = [
        crate::oauth::PENDING_SHARED_FOR,
        Duration::from_secs(5 * 60),
    ];
    for attach_only in [false, true] {
        for age in old {
            let server = FakeTokenEndpoint::start().await.expect("server");
            let dir = tempfile::tempdir().expect("tempdir");
            let (path, _) = new_database(&dir);
            let (state, redirect) = started_sign_in(&server);
            crate::oauth::backdate_pending(&state, age);
            let secrets = PutFailsOnce {
                inner: MemorySecretStore::new(),
                fail_next: AtomicBool::new(true),
            };
            let how = revocation(&server, true);
            if attach_only {
                let (sign_in_id, _) = finished_sign_in(&server).await;
                let (_, id) = account(&dir, true);
                assert_eq!(
                    crate::oauth::attach_with(
                        &secrets,
                        &Store::scope_of(&path),
                        &sign_in_id,
                        id,
                        "google",
                        &how,
                        &|| false,
                    )
                    .await,
                    Err(crate::oauth::OAuthFailure::Storage),
                    "age {age:?}"
                );
            } else {
                assert_eq!(
                    add_signed_in(&server, &path, &secrets, &how).await,
                    Err(AddAccountError::SaveFailed),
                    "age {age:?}"
                );
            }
            settled(&server).await;
            assert_eq!(
                server.revoked(),
                server.issued_refresh_tokens(),
                "the add's token revoked once (age {age:?}, attach only: {attach_only})"
            );
            let id = crate::oauth::complete_with(redirect, vec![server.root_cert_der().to_vec()])
                .await
                .expect("the old pending sign-in still finishes");
            assert!(crate::oauth::finished_access_token(&id).is_some());
            let newest = server
                .issued_refresh_tokens()
                .last()
                .cloned()
                .expect("issued");
            assert!(server.live_refresh_tokens().contains(&newest));
        }
    }
}

/// A keychain that writes and then fails its first put once `fail_next` is
/// set, and runs `watch` on its first delete: the moment a failed add's
/// removal deletes the account's secrets, after it decided whether the
/// grant is shared and before its revoke is under way.
struct WatchesDelete<'a> {
    inner: PutWritesThenFails,
    watched: AtomicBool,
    watch: Box<dyn Fn() + Send + Sync + 'a>,
}

impl SecretStore for WatchesDelete<'_> {
    // Not shared: work runs in the caller (#1816).
    fn shared(&self) -> Option<std::sync::Arc<dyn SecretStore>> {
        None
    }
    fn put(&self, key: &SecretKey, value: &Secret) -> Result<(), SecretError> {
        self.inner.put(key, value)
    }
    fn get(&self, key: &SecretKey) -> Result<Option<Secret>, SecretError> {
        self.inner.get(key)
    }
    fn delete(&self, key: &SecretKey) -> Result<(), SecretError> {
        if !self.watched.swap(true, Ordering::SeqCst) {
            (self.watch)();
        }
        self.inner.delete(key)
    }
}

/// #2413 review: a failed add counts its removal's revoke as under way
/// from before it asks whether the grant is shared, so a sign-in that
/// starts in between waits for that revoke instead of trading its code
/// while it goes out.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_add_counts_as_revoking_before_it_asks_whether_the_grant_is_shared() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let dir = tempfile::tempdir().expect("tempdir");
    let (path, _) = new_database(&dir);
    let p = provider(&server, true);
    let seen = Mutex::new(Vec::new());
    let secrets = WatchesDelete {
        inner: PutWritesThenFails {
            inner: MemorySecretStore::new(),
            fail_next: AtomicBool::new(true),
        },
        watched: AtomicBool::new(false),
        watch: Box::new(|| {
            // The attach's own revoke of the dropped token lands first;
            // only what the removal holds may still count.
            let deadline = Instant::now() + HANG_GUARD;
            while server.revoked().is_empty() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            std::thread::sleep(Duration::from_millis(300));
            seen.lock()
                .expect("lock")
                .push(mailcrane_core::oauth::revocations_under_way(&p));
        }),
    };
    assert_eq!(
        add_signed_in(&server, &path, &secrets, &revocation(&server, true)).await,
        Err(AddAccountError::SaveFailed)
    );
    assert_eq!(
        *seen.lock().expect("lock"),
        [true],
        "under way at the delete"
    );
    settled(&server).await;
}

/// #2413 review: Google ends the whole grant when any of its refresh tokens
/// is revoked, so a sign-in that trades its code while a revoke at the same
/// provider is still under way (a failed add's, or a removal's) could get
/// a token that revoke then ends. The new sign-in waits for it instead,
/// and its token stays live.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_sign_in_waits_for_a_revoke_under_way() {
    for removal in [false, true] {
        let server = FakeTokenEndpoint::start().await.expect("server");
        let dir = tempfile::tempdir().expect("tempdir");
        let held = server.hold_next_revoke();
        if removal {
            let secrets = MemorySecretStore::new();
            let (path, id, _) = signed_in_account(&server, &dir, &secrets).await;
            let handle = remove_account_revoking(&path, &secrets, id, &revocation(&server, true))
                .expect("removed");
            drop(handle);
        } else {
            let (path, _) = new_database(&dir);
            let secrets = PutFailsOnce {
                inner: MemorySecretStore::new(),
                fail_next: AtomicBool::new(true),
            };
            assert_eq!(
                add_signed_in(&server, &path, &secrets, &revocation(&server, true)).await,
                Err(AddAccountError::SaveFailed)
            );
        }
        tokio::time::timeout(HANG_GUARD, held.reached())
            .await
            .expect("the revoke arrived");
        let traded = |server: &FakeTokenEndpoint| {
            server
                .grants()
                .iter()
                .filter(|g| *g == "authorization_code")
                .count()
        };
        let before = traded(&server);
        let again = server.clone();
        let mut signing_in = tokio::spawn(async move { finished_sign_in(&again).await });
        assert!(
            tokio::time::timeout(Duration::from_millis(500), &mut signing_in)
                .await
                .is_err(),
            "signed in while the revoke was under way (removal: {removal})"
        );
        assert_eq!(traded(&server), before, "no code traded yet");
        held.release();
        let (waiting, _) = tokio::time::timeout(HANG_GUARD, signing_in)
            .await
            .expect("signed in")
            .expect("task");
        assert_eq!(server.revoked().len(), 1, "removal: {removal}");
        let newest = server
            .issued_refresh_tokens()
            .last()
            .cloned()
            .expect("issued");
        assert!(server.live_refresh_tokens().contains(&newest));
        assert!(crate::oauth::finished_access_token(&waiting).is_some());
    }
}

/// #2393: a sign-in attached to an account that is still there keeps its
/// refresh token, live: nothing is revoked.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sign_in_attached_to_a_kept_account_revokes_nothing() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let (sign_in_id, _) = finished_sign_in(&server).await;
    let dir = tempfile::tempdir().expect("tempdir");
    let secrets = MemorySecretStore::new();
    let (path, id) = account(&dir, true);
    let how = revocation(&server, true);
    crate::oauth::attach_with(
        &secrets,
        &Store::scope_of(&path),
        &sign_in_id,
        id,
        "google",
        &how,
        &|| false,
    )
    .await
    .expect("attached");
    let stored = secrets
        .get(&SecretKey::oauth_refresh_token(id))
        .expect("read")
        .map(|s| String::from_utf8(s.expose().to_vec()).expect("text"));
    assert_eq!(
        stored.as_deref(),
        server.issued_refresh_tokens().last().map(String::as_str)
    );
    assert_eq!(server.live_refresh_tokens(), server.issued_refresh_tokens());
    assert!(server.revoked().is_empty(), "nothing revoked");
}

/// The testkit's secret store, running `after_put` and `after_delete`
/// right after each write: a removal (or an update) finishing just then
/// (#1416).
struct Hooked<P, D> {
    inner: MemorySecretStore,
    after_put: P,
    after_delete: D,
}

impl<P, D> SecretStore for Hooked<P, D>
where
    P: Fn(&MemorySecretStore, &SecretKey) + Send + Sync,
    D: Fn(&MemorySecretStore, &SecretKey) + Send + Sync,
{
    // Not shared: work runs in the caller (#1816).
    fn shared(&self) -> Option<std::sync::Arc<dyn SecretStore>> {
        None
    }

    fn put(&self, key: &SecretKey, value: &Secret) -> Result<(), SecretError> {
        self.inner.put(key, value)?;
        (self.after_put)(&self.inner, key);
        Ok(())
    }
    fn get(&self, key: &SecretKey) -> Result<Option<Secret>, SecretError> {
        self.inner.get(key)
    }
    fn delete(&self, key: &SecretKey) -> Result<(), SecretError> {
        self.inner.delete(key)?;
        (self.after_delete)(&self.inner, key);
        Ok(())
    }
}

#[test]
fn a_password_put_after_removals_first_pass_is_deleted_by_its_second() {
    // #1416, the race from the other side: removal deletes the secrets, a password update that saw the row
    // still there puts its password, then the row goes.
    let dir = tempfile::tempdir().expect("tempdir");
    let (path, id) = account(&dir, false);
    let fired = AtomicBool::new(false);
    let last_of_first_pass = SecretKey::oauth_refresh_token(id);
    let secrets = Hooked {
        inner: MemorySecretStore::new(),
        after_put: |_: &MemorySecretStore, _: &SecretKey| {},
        after_delete: |inner: &MemorySecretStore, key: &SecretKey| {
            if key == &last_of_first_pass && !fired.swap(true, Ordering::SeqCst) {
                inner
                    .put(
                        &SecretKey::account_password(id),
                        &Secret::from_string("new-password".into()),
                    )
                    .expect("put");
            }
        },
    };
    secrets
        .put(
            &SecretKey::account_password(id),
            &Secret::from_string("old-password".into()),
        )
        .expect("put");
    remove_account_with(&path, &secrets, id).expect("removed");
    assert!(fired.load(Ordering::SeqCst), "the update ran mid-removal");
    assert_gone(&path, &secrets.inner, id);
}

/// A password account on the fake IMAP (implicit TLS) and SMTP servers, with
/// `old` stored.
fn password_account_on(
    dir: &tempfile::TempDir,
    imap: &mailcrane_testkit::FakeImap,
    smtp: &mailcrane_testkit::FakeSmtp,
    secrets: &dyn SecretStore,
) -> (String, i64) {
    let path = dir.path().join("mail.db").to_string_lossy().into_owned();
    let id = Store::open(&path)
        .expect("store")
        .insert_account(&new_account(
            "alice@example.org",
            imap.addr().port(),
            smtp.addr().port(),
        ))
        .expect("account");
    secrets
        .put(
            &SecretKey::account_password(id.0),
            &Secret::from_string("old".into()),
        )
        .expect("put");
    (path, id.0)
}

#[tokio::test]
async fn an_imap_password_update_racing_removal_keeps_nothing() {
    // #1416 end to end: the account is removed while the server checks the new password.
    use mailcrane_testkit::{FakeImap, FakeSmtp, Fault, Hold};
    let hold = Hold::new();
    let imap = FakeImap::builder()
        .user("alice@example.org", "s3cret-value")
        .fault(Fault::HoldOnce {
            text: "AUTHENTICATE".into(),
            hold: hold.clone(),
        })
        .start()
        .await
        .expect("fake imap");
    let smtp = FakeSmtp::builder().start().await.expect("fake smtp");
    let dir = tempfile::tempdir().expect("tempdir");
    let secrets = MemorySecretStore::new();
    let (path, id) = password_account_on(&dir, &imap, &smtp, &secrets);
    let options = core::SetupOptions {
        timeout: HANG_GUARD,
        extra_root_certs: vec![imap.root_cert_der().to_vec(), smtp.root_cert_der().to_vec()],
    };
    let updating = update_password_with(&path, &secrets, id, "s3cret-value".into(), &options);
    let removing = async {
        tokio::time::timeout(HANG_GUARD, hold.reached())
            .await
            .expect("login held");
        remove_account_with(&path, &secrets, id).expect("removed");
        hold.release();
    };
    let (result, ()) = tokio::join!(updating, removing);
    assert_eq!(result, Err(AddAccountError::SaveFailed));
    assert_gone(&path, &secrets, id);
}

#[tokio::test]
async fn a_jmap_password_update_racing_removal_keeps_nothing() {
    // #1416 end to end, JMAP: the account is removed while the session request (the login) is held.
    use mailcrane_testkit::{FakeJmap, Fault, Hold};
    let hold = Hold::new();
    let server = FakeJmap::builder()
        .user("ana@example.org", "app-password")
        .fault(Fault::HoldOnce {
            text: "/.well-known/jmap".into(),
            hold: hold.clone(),
        })
        .start()
        .await
        .expect("fake jmap");
    let dir = tempfile::tempdir().expect("tempdir");
    let secrets = MemorySecretStore::new();
    let path = dir.path().join("mail.db").to_string_lossy().into_owned();
    let session_url =
        mailcrane_jmap::session::session_url(&server.base_url()).expect("session url");
    let id = Store::open(&path)
        .expect("store")
        .insert_jmap_account(
            &NewAccount {
                display_name: "Ana".into(),
                email: "ana@example.org".into(),
                imap_host: String::new(),
                imap_port: 0,
                imap_security: Security::Tls,
                smtp_host: String::new(),
                smtp_port: 0,
                smtp_security: Security::Tls,
                username: "ana@example.org".into(),
            },
            session_url.as_str(),
        )
        .expect("account")
        .0;
    secrets
        .put(
            &SecretKey::account_password(id),
            &Secret::from_string("old".into()),
        )
        .expect("put");
    let options = core::SetupOptions {
        timeout: HANG_GUARD,
        extra_root_certs: vec![server.root_cert_der().to_vec()],
    };
    let updating = update_password_with(&path, &secrets, id, "app-password".into(), &options);
    let removing = async {
        tokio::time::timeout(HANG_GUARD, hold.reached())
            .await
            .expect("login held");
        remove_account_with(&path, &secrets, id).expect("removed");
        hold.release();
    };
    let (result, ()) = tokio::join!(updating, removing);
    assert_eq!(result, Err(AddAccountError::SaveFailed));
    assert_gone(&path, &secrets, id);
}

#[tokio::test]
async fn signing_in_again_while_the_account_is_removed_keeps_nothing() {
    // #1416: the account goes between the #740 re-check and the attach (the removal finishing while the
    // refresh token is written, so no tombstone was there to see).
    use mailcrane_testkit::{FakeImap, FakeSmtp};
    let tokens = FakeTokenEndpoint::start().await.expect("token endpoint");
    let (sign_in_id, token) = finished_sign_in(&tokens).await;
    let imap = FakeImap::builder()
        .user("ann@example.org", "unused")
        .xoauth2_token(token)
        .start()
        .await
        .expect("fake imap");
    let smtp = FakeSmtp::builder().start().await.expect("fake smtp");
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("mail.db").to_string_lossy().into_owned();
    let id = {
        let store = Store::open(&path).expect("store");
        let id = store
            .insert_account(&new_account(
                "ann@example.org",
                imap.addr().port(),
                smtp.addr().port(),
            ))
            .expect("account");
        assert!(store.set_oauth_provider(id, Some("google")).expect("oauth"));
        id
    };
    let remover = path.clone();
    let secrets = Hooked {
        inner: MemorySecretStore::new(),
        after_put: move |_: &MemorySecretStore, _: &SecretKey| {
            Store::open(&remover)
                .expect("store")
                .delete_account(id)
                .expect("removed");
        },
        after_delete: |_: &MemorySecretStore, _: &SecretKey| {},
    };
    let options = core::SetupOptions {
        timeout: HANG_GUARD,
        extra_root_certs: vec![imap.root_cert_der().to_vec(), smtp.root_cert_der().to_vec()],
    };
    // #2393: the token just stored is revoked too: no removal saw it.
    let how = revocation(&tokens, true);
    assert_eq!(
        sign_in_again_revoking(&path, &secrets, &sign_in_id, id.0, &options, &how).await,
        Err(AddAccountError::SaveFailed)
    );
    assert_gone(&path, &secrets.inner, id.0);
    none_live(&tokens).await;
    assert_eq!(tokens.revoked(), tokens.issued_refresh_tokens(), "once");
}

#[tokio::test]
async fn a_send_time_refresh_after_the_row_is_gone_keeps_nothing() {
    // #1416: `refresh_oauth` (before a send) reopens the store after the refresh and drops what it brought for
    // a removed account.
    let server = FakeTokenEndpoint::start().await.expect("server");
    server.rotate_refresh_tokens();
    let dir = tempfile::tempdir().expect("tempdir");
    let secrets = MemorySecretStore::new();
    let (path, id) = account(&dir, true);
    let tokens = sign_in(&server).await;
    secrets
        .put(
            &SecretKey::oauth_refresh_token(id),
            &Secret::from_string(tokens.refresh_token.clone().expect("refresh")),
        )
        .expect("put");
    let hold = server.hold_next_refresh();
    let p = provider(&server, false);
    let roots = [server.root_cert_der().to_vec()];
    let refreshing = crate::secrets::refresh_oauth_for(&path, &secrets, AccountId(id), &p, &roots);
    let removing = async {
        hold.reached().await;
        // The row goes some other way than `remove_account_with`: no tombstone.
        secrets
            .delete(&SecretKey::oauth_refresh_token(id))
            .expect("delete");
        Store::open(&path)
            .expect("store")
            .delete_account(AccountId(id))
            .expect("removed");
        hold.release();
    };
    tokio::join!(refreshing, removing);
    assert_gone(&path, &secrets, id);
}

#[tokio::test]
async fn a_cancelled_send_time_refresh_after_the_row_is_gone_keeps_nothing() {
    // #1816 review: as above, but the send is cancelled while the refresh is out. The refresh still saves
    // on a thread of its own, so it runs #1416's check itself.
    let server = FakeTokenEndpoint::start().await.expect("server");
    server.rotate_refresh_tokens();
    let dir = tempfile::tempdir().expect("tempdir");
    let secrets = MemorySecretStore::new();
    let (path, id) = account(&dir, true);
    let tokens = sign_in(&server).await;
    secrets
        .put(
            &SecretKey::oauth_refresh_token(id),
            &Secret::from_string(tokens.refresh_token.clone().expect("refresh")),
        )
        .expect("put");
    let hold = server.hold_next_refresh();
    let p = provider(&server, false);
    let roots = [server.root_cert_der().to_vec()];
    {
        let refreshing =
            crate::secrets::refresh_oauth_for(&path, &secrets, AccountId(id), &p, &roots);
        tokio::select! {
            () = refreshing => panic!("the refresh is held"),
            () = hold.reached() => {}
        }
        // `refreshing` is dropped here, with its refresh out.
    }
    // The row goes some other way than `remove_account_with`: no tombstone.
    secrets
        .delete(&SecretKey::oauth_refresh_token(id))
        .expect("delete");
    Store::open(&path)
        .expect("store")
        .delete_account(AccountId(id))
        .expect("removed");
    hold.release();
    // Waits for that refresh's flight (it runs no check of its own): once free, the refresh saved and checked.
    let next = tokio::time::timeout(
        HANG_GUARD,
        token_cache().access_token(
            &secrets,
            &Store::scope_of(&path),
            id,
            &p,
            now(),
            &roots,
            HANG_GUARD,
        ),
    )
    .await
    .expect("not held up");
    assert_eq!(
        next.err(),
        Some(mailcrane_core::oauth::OAuthError::ReauthRequired)
    );
    assert_gone(&path, &secrets, id);
}

/// A secret store whose next write fails while `fail_next` is set.
struct PutFailsOnce {
    inner: MemorySecretStore,
    fail_next: AtomicBool,
}

impl SecretStore for PutFailsOnce {
    // Not shared: work runs in the caller (#1816).
    fn shared(&self) -> Option<std::sync::Arc<dyn SecretStore>> {
        None
    }
    fn put(&self, key: &SecretKey, value: &Secret) -> Result<(), SecretError> {
        if self.fail_next.swap(false, Ordering::SeqCst) {
            return Err(SecretError::Unavailable);
        }
        self.inner.put(key, value)
    }
    fn get(&self, key: &SecretKey) -> Result<Option<Secret>, SecretError> {
        self.inner.get(key)
    }
    fn delete(&self, key: &SecretKey) -> Result<(), SecretError> {
        self.inner.delete(key)
    }
}

/// #1827 review: a refresh rotated R1 to R2 but couldn't write R2, so R2 is
/// held in memory only and the provider took R1 back. Removing the account
/// revokes R2, the live grant, not the dead R1 still stored.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn removal_revokes_a_rotated_token_whose_write_failed() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    server.rotate_refresh_tokens();
    let dir = tempfile::tempdir().expect("tempdir");
    let secrets = PutFailsOnce {
        inner: MemorySecretStore::new(),
        fail_next: AtomicBool::new(false),
    };
    let (path, id) = account(&dir, true);
    let scope = Store::scope_of(&path);
    let tokens = sign_in(&server).await;
    let r1 = tokens.refresh_token.clone().expect("refresh token");
    // Signed in long ago: the access token has expired.
    token_cache()
        .save(&secrets, &scope, id, &tokens, 0)
        .expect("save");
    secrets.fail_next.store(true, Ordering::SeqCst);
    let p = provider(&server, false);
    let roots = [server.root_cert_der().to_vec()];
    token_cache()
        .access_token(&secrets, &scope, id, &p, now(), &roots, HANG_GUARD)
        .await
        .expect("refreshed, R2 kept in memory");

    let handle = remove_account_revoking(&path, &secrets, id, &revocation(&server, true))
        .expect("removed")
        .expect("revoking");
    finished(handle).await;
    let revoked = server.revoked();
    assert_eq!(revoked.len(), 1, "exactly once: {revoked:?}");
    assert_ne!(revoked[0], r1, "the live R2 is revoked, not the dead R1");
    assert!(secrets.inner.keys().is_empty(), "no secret left");
}

/// A secret store whose deletes fail: a removal that can't wipe the account.
struct DeleteFails(MemorySecretStore);

impl SecretStore for DeleteFails {
    // Not shared: work runs in the caller (#1816).
    fn shared(&self) -> Option<std::sync::Arc<dyn SecretStore>> {
        None
    }
    fn put(&self, key: &SecretKey, value: &Secret) -> Result<(), SecretError> {
        self.0.put(key, value)
    }
    fn get(&self, key: &SecretKey) -> Result<Option<Secret>, SecretError> {
        self.0.get(key)
    }
    fn delete(&self, _: &SecretKey) -> Result<(), SecretError> {
        Err(SecretError::Unavailable)
    }
}

/// #1881: a removal that fails after its tombstone (the secrets can't be
/// deleted) leaves the account working, and revokes nothing: revocation
/// comes only after the local wipe (#1508).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_removal_that_fails_after_its_tombstone_revokes_nothing() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    server.rotate_refresh_tokens();
    let dir = tempfile::tempdir().expect("tempdir");
    let secrets = DeleteFails(MemorySecretStore::new());
    let (path, id) = account(&dir, true);
    let scope = Store::scope_of(&path);
    let tokens = sign_in(&server).await;
    let refresh = tokens.refresh_token.clone().expect("refresh token");
    token_cache()
        .save(&secrets, &scope, id, &tokens, 0)
        .expect("save");

    let removed = remove_account_revoking(&path, &secrets, id, &revocation(&server, true));
    assert!(matches!(removed, Err(RemoveAccountFailure::Storage)));
    assert!(server.revoked().is_empty(), "nothing revoked");
    assert!(Store::open(&path)
        .expect("store")
        .get_account(AccountId(id))
        .expect("read")
        .is_some());
    // The tombstone is lifted: the stored token still refreshes, and the new one is kept.
    let p = provider(&server, true);
    let roots = [server.root_cert_der().to_vec()];
    token_cache()
        .access_token(&secrets, &scope, id, &p, now(), &roots, HANG_GUARD)
        .await
        .expect("the account still works");
    assert_eq!(server.live_refresh_tokens().len(), 1);
    assert_ne!(server.live_refresh_tokens(), [refresh]);
    assert!(server.revoked().is_empty(), "still nothing revoked");
}

/// A secret store whose first delete waits for the test (the removal's
/// first, after its tombstone), and whose deletes then fail when `fail`.
struct DeleteGated {
    /// Shared with other stores: two removals of one account (#1881 review).
    inner: Arc<MemorySecretStore>,
    fail: bool,
    /// Told when the first delete is reached; waited on before it goes on.
    gate: Mutex<Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>>,
}

impl DeleteGated {
    /// Over `inner`, with what tells the test its first delete was reached
    /// and what lets it go on.
    fn over(
        inner: &Arc<MemorySecretStore>,
        fail: bool,
    ) -> (
        Arc<Self>,
        std::sync::mpsc::Receiver<()>,
        std::sync::mpsc::Sender<()>,
    ) {
        let (reached_tx, reached_rx) = std::sync::mpsc::channel();
        let (go_tx, go_rx) = std::sync::mpsc::channel();
        let store = Arc::new(Self {
            inner: Arc::clone(inner),
            fail,
            gate: Mutex::new(Some((reached_tx, go_rx))),
        });
        (store, reached_rx, go_tx)
    }
}

/// Waits, off the runtime, until `reached` is told.
async fn reached(reached: std::sync::mpsc::Receiver<()>) {
    tokio::task::spawn_blocking(move || reached.recv_timeout(HANG_GUARD))
        .await
        .expect("join")
        .expect("reached");
}

/// Removes the account on a blocking thread through `secrets`, revoking at
/// `p`; `then` runs on that thread right after the row is deleted.
fn removal_over(
    path: &str,
    secrets: &Arc<DeleteGated>,
    id: i64,
    p: &OAuthProvider,
    roots: &[Vec<u8>],
    then: Option<Box<dyn FnOnce() + Send>>,
) -> tokio::task::JoinHandle<Result<Option<std::thread::JoinHandle<()>>, RemoveAccountFailure>> {
    let (path, secrets, p, roots) = (
        path.to_owned(),
        Arc::clone(secrets),
        p.clone(),
        roots.to_vec(),
    );
    tokio::task::spawn_blocking(move || {
        if let Some(then) = then {
            let then: Box<dyn FnOnce()> = then;
            super::ROW_DELETED.with(|hook| *hook.borrow_mut() = Some(then));
        }
        let how = Revocation {
            provider: Box::new(move |stored| (stored == "google").then(|| p.clone())),
            extra_roots: roots,
            timeout: HANG_GUARD,
        };
        remove_account_revoking(&path, secrets.as_ref(), id, &how)
    })
}

/// Waits for the provider to have no live refresh token left, as threads
/// of their own revoke them.
async fn none_live(server: &FakeTokenEndpoint) {
    let deadline = Instant::now() + HANG_GUARD;
    while !server.live_refresh_tokens().is_empty() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        server.live_refresh_tokens(),
        Vec::<String>::new(),
        "nothing live: revoked {:?}",
        server.revoked()
    );
}

impl SecretStore for DeleteGated {
    // Not shared: work runs in the caller (#1816).
    fn shared(&self) -> Option<std::sync::Arc<dyn SecretStore>> {
        None
    }
    fn put(&self, key: &SecretKey, value: &Secret) -> Result<(), SecretError> {
        self.inner.put(key, value)
    }
    fn get(&self, key: &SecretKey) -> Result<Option<Secret>, SecretError> {
        self.inner.get(key)
    }
    fn delete(&self, key: &SecretKey) -> Result<(), SecretError> {
        let gate = self.gate.lock().expect("gate").take();
        if let Some((reached, go)) = gate {
            reached.send(()).expect("reached");
            go.recv_timeout(HANG_GUARD).expect("go");
        }
        if self.fail {
            return Err(SecretError::Unavailable);
        }
        self.inner.delete(key)
    }
}

/// #1881 review: a refresh rotating the token while the removal is still
/// under way, after its tombstone and before it knows whether it succeeds.
/// The refresh keeps nothing and revokes nothing itself: a removal that then
/// succeeds revokes the new token, and the one it read before, each once;
/// one that fails leaves the account working with the new one, revoked
/// nowhere.
async fn a_refresh_landing_while_removal_is_pending(fail: bool) {
    let server = FakeTokenEndpoint::start().await.expect("server");
    server.rotate_refresh_tokens();
    let dir = tempfile::tempdir().expect("tempdir");
    let (reached_tx, reached_rx) = std::sync::mpsc::channel();
    let (go_tx, go_rx) = std::sync::mpsc::channel();
    let secrets = Arc::new(DeleteGated {
        inner: Arc::new(MemorySecretStore::new()),
        fail,
        gate: Mutex::new(Some((reached_tx, go_rx))),
    });
    let (path, id) = account(&dir, true);
    let scope = Store::scope_of(&path);
    token_cache()
        .save(secrets.as_ref(), &scope, id, &sign_in(&server).await, 0)
        .expect("save");
    let hold = server.hold_next_refresh();
    let p = provider(&server, true);
    let roots = [server.root_cert_der().to_vec()];
    let refreshing =
        token_cache().access_token(secrets.as_ref(), &scope, id, &p, now(), &roots, HANG_GUARD);
    // Yields the removal's task, awaited once the refresh is checked.
    #[allow(clippy::async_yields_async)]
    let removing = async {
        hold.reached().await;
        let (path, secrets, p, roots) = (
            path.clone(),
            Arc::clone(&secrets),
            p.clone(),
            roots.to_vec(),
        );
        let removal = tokio::task::spawn_blocking(move || {
            let how = Revocation {
                provider: Box::new(move |stored| (stored == "google").then(|| p.clone())),
                extra_roots: roots,
                timeout: HANG_GUARD,
            };
            remove_account_revoking(&path, secrets.as_ref(), id, &how)
        });
        // The tombstone is up and the removal waits in its first delete.
        tokio::task::spawn_blocking(move || reached_rx.recv_timeout(HANG_GUARD))
            .await
            .expect("join")
            .expect("reached");
        hold.release();
        removal
    };
    let (result, removal) = tokio::join!(refreshing, removing);
    assert!(
        result.is_err(),
        "nothing kept while the removal is under way"
    );
    let rotated = server
        .issued_refresh_tokens()
        .last()
        .expect("issued")
        .clone();
    assert!(
        server.revoked().is_empty(),
        "the refresh revokes nothing itself"
    );
    go_tx.send(()).expect("go");
    let removed = removal.await.expect("join");
    if fail {
        assert!(matches!(removed, Err(RemoveAccountFailure::Storage)));
        // Stored too, not only in memory: it outlives a restart.
        let stored = secrets
            .inner
            .get(&SecretKey::oauth_refresh_token(id))
            .expect("get")
            .expect("stored");
        assert_eq!(stored.expose(), rotated.as_bytes());
        // The account still works, with the token the refresh got.
        token_cache()
            .access_token(secrets.as_ref(), &scope, id, &p, now(), &roots, HANG_GUARD)
            .await
            .expect("the account still works");
        assert!(server.revoked().is_empty(), "nothing revoked");
        assert_eq!(server.live_refresh_tokens().len(), 1);
        assert!(
            !server.live_refresh_tokens().contains(&rotated),
            "it was sent and rotated"
        );
    } else {
        finished(removed.expect("removed").expect("revoking")).await;
        // The newest token first, then the one read before, dead at a
        // provider that rotates: each once (#1881 review).
        let revoked = server.revoked();
        assert_eq!(revoked.len(), 2, "{revoked:?}");
        assert_eq!(revoked[0], rotated, "the newest token first");
        assert_eq!(server.live_refresh_tokens(), Vec::<String>::new());
        assert_gone(&path, &secrets.inner, id);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_removal_that_succeeds_revokes_the_token_a_refresh_got_meanwhile() {
    a_refresh_landing_while_removal_is_pending(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_removal_that_fails_leaves_the_token_a_refresh_got_meanwhile_working() {
    a_refresh_landing_while_removal_is_pending(true).await;
}

/// #1881 review: a second removal (a double tap) that got past its check
/// before the first deleted the row puts its tombstone up after the first
/// succeeded. A refresh landing then isn't left for that second removal,
/// which finds the row gone and revokes nothing: it revokes its own token.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refresh_landing_during_a_second_removal_revokes_its_token() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    server.rotate_refresh_tokens();
    let dir = tempfile::tempdir().expect("tempdir");
    let secrets = MemorySecretStore::new();
    let (path, id) = account(&dir, true);
    let scope = Store::scope_of(&path);
    token_cache()
        .save(&secrets, &scope, id, &sign_in(&server).await, 0)
        .expect("save");
    let refresh_held = server.hold_next_refresh();
    let p = provider(&server, true);
    let roots = [server.root_cert_der().to_vec()];
    let refreshing =
        token_cache().access_token(&secrets, &scope, id, &p, now(), &roots, HANG_GUARD);
    let removing = async {
        refresh_held.reached().await;
        // The first removal, whole; its revoke of the token sent is held so
        // the refresh still gets its answer.
        let revoke_held = server.hold_next_revoke();
        let first = remove_account_revoking(&path, &secrets, id, &revocation(&server, true))
            .expect("removed")
            .expect("revoking");
        revoke_held.reached().await;
        // The second removal's tombstone, as `remove_account_revoking` puts it up.
        token_cache().remove_account(&scope, id);
        refresh_held.release();
        (first, revoke_held)
    };
    let (result, (first, revoke_held)) = tokio::join!(refreshing, removing);
    assert!(result.is_err(), "no token for a removed account");
    // The second removal then finds the row gone, and leaves the cache be.
    revoke_held.release();
    finished(first).await;
    let deadline = Instant::now() + HANG_GUARD;
    while !server.live_refresh_tokens().is_empty() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let rotated = server
        .issued_refresh_tokens()
        .last()
        .expect("issued")
        .clone();
    assert_eq!(server.live_refresh_tokens(), Vec::<String>::new());
    assert_eq!(
        server.revoked().iter().filter(|t| **t == rotated).count(),
        1
    );
    assert_gone(&path, &secrets, id);
}

/// #1881 review: a double tap. The first removal (A) is under way when a
/// refresh rotates the token, so the new one waits in memory for it; the
/// second (B) got past its check too. B finds the row gone just after A
/// deleted it, before A takes the new token: B leaves it to A, which
/// revokes it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_removal_finding_the_row_gone_leaves_the_rotated_token_to_the_first() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    server.rotate_refresh_tokens();
    let dir = tempfile::tempdir().expect("tempdir");
    let inner = Arc::new(MemorySecretStore::new());
    let (path, id) = account(&dir, true);
    let scope = Store::scope_of(&path);
    token_cache()
        .save(inner.as_ref(), &scope, id, &sign_in(&server).await, 0)
        .expect("save");
    let (a_store, a_reached, a_go) = DeleteGated::over(&inner, false);
    let (b_store, b_reached, b_go) = DeleteGated::over(&inner, false);
    let (b_done_tx, b_done_rx) = std::sync::mpsc::channel();
    let p = provider(&server, true);
    let roots = [server.root_cert_der().to_vec()];
    // A, once the row is gone: B ends, before A goes on.
    let b_ends: Box<dyn FnOnce() + Send> = Box::new(move || {
        b_go.send(()).expect("go");
        b_done_rx.recv_timeout(HANG_GUARD).expect("B done");
    });
    let hold = server.hold_next_refresh();
    let refreshing =
        token_cache().access_token(inner.as_ref(), &scope, id, &p, now(), &roots, HANG_GUARD);
    // Yields A's task, awaited once the refresh is checked.
    #[allow(clippy::async_yields_async)]
    let removing = async {
        hold.reached().await;
        let a = removal_over(&path, &a_store, id, &p, &roots, Some(b_ends));
        reached(a_reached).await;
        hold.release();
        a
    };
    let (result, a) = tokio::join!(refreshing, removing);
    assert!(
        result.is_err(),
        "nothing kept while the removal is under way"
    );
    let b = removal_over(&path, &b_store, id, &p, &roots, None);
    reached(b_reached).await;
    // B waits in its first delete: tell it when it's done.
    let b = tokio::spawn(async move {
        let removed = b.await.expect("join");
        b_done_tx.send(()).expect("done");
        removed
    });
    a_go.send(()).expect("go");
    let a = a.await.expect("join").expect("removed").expect("revoking");
    assert!(matches!(
        b.await.expect("join"),
        Err(RemoveAccountFailure::NotFound)
    ));
    finished(a).await;
    none_live(&server).await;
    let rotated = server
        .issued_refresh_tokens()
        .last()
        .expect("issued")
        .clone();
    assert_eq!(
        server.revoked().iter().filter(|t| **t == rotated).count(),
        1,
        "the rotated token, once"
    );
    assert_gone(&path, &inner, id);
}

/// #1881 review: a sign-in finishing while the account's removal is under
/// way. The removal revokes the token the sign-in got and the one it read
/// before: both are live at the provider.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_removal_revokes_both_the_token_it_read_and_a_sign_ins_token() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let dir = tempfile::tempdir().expect("tempdir");
    let inner = Arc::new(MemorySecretStore::new());
    let (path, id) = account(&dir, true);
    let scope = Store::scope_of(&path);
    let first = sign_in(&server).await;
    let read = first.refresh_token.clone().expect("refresh token");
    token_cache()
        .save(inner.as_ref(), &scope, id, &first, 0)
        .expect("save");
    let (store, removal_reached, go) = DeleteGated::over(&inner, false);
    let p = provider(&server, true);
    let roots = [server.root_cert_der().to_vec()];
    let removal = removal_over(&path, &store, id, &p, &roots, None);
    reached(removal_reached).await;
    let late = sign_in(&server).await;
    let signed_in = late.refresh_token.clone().expect("refresh token");
    assert!(
        token_cache()
            .save(inner.as_ref(), &scope, id, &late, now())
            .is_err(),
        "nothing kept while the removal is under way"
    );
    go.send(()).expect("go");
    finished(
        removal
            .await
            .expect("join")
            .expect("removed")
            .expect("revoking"),
    )
    .await;
    none_live(&server).await;
    let mut revoked = server.revoked();
    revoked.sort();
    let mut both = vec![read, signed_in];
    both.sort();
    assert_eq!(revoked, both, "each once");
    assert_gone(&path, &inner, id);
}

/// #1881 review: a double tap whose first removal fails while the second is
/// still under way. The account stays tombstoned for the second: a refresh
/// landing then keeps its new token for it, and the second, succeeding,
/// revokes it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_removal_leaves_the_tombstone_to_a_second_still_under_way() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    server.rotate_refresh_tokens();
    let dir = tempfile::tempdir().expect("tempdir");
    let inner = Arc::new(MemorySecretStore::new());
    let (path, id) = account(&dir, true);
    let scope = Store::scope_of(&path);
    token_cache()
        .save(inner.as_ref(), &scope, id, &sign_in(&server).await, 0)
        .expect("save");
    let (a_store, a_reached, a_go) = DeleteGated::over(&inner, true);
    let (b_store, b_reached, b_go) = DeleteGated::over(&inner, false);
    let p = provider(&server, true);
    let roots = [server.root_cert_der().to_vec()];
    let a = removal_over(&path, &a_store, id, &p, &roots, None);
    reached(a_reached).await;
    let b = removal_over(&path, &b_store, id, &p, &roots, None);
    reached(b_reached).await;
    a_go.send(()).expect("go");
    assert!(matches!(
        a.await.expect("join"),
        Err(RemoveAccountFailure::Storage)
    ));
    let refreshed = token_cache()
        .access_token(inner.as_ref(), &scope, id, &p, now(), &roots, HANG_GUARD)
        .await;
    assert!(refreshed.is_err(), "still being removed");
    b_go.send(()).expect("go");
    finished(b.await.expect("join").expect("removed").expect("revoking")).await;
    none_live(&server).await;
    assert_gone(&path, &inner, id);
}

/// #1881 review: the account's row deleted some other way while its removal
/// is under way, after a refresh rotated the token. The removal finds the
/// row gone and, the only one under way here, revokes the new token and
/// the one it read.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_removal_finding_the_row_deleted_otherwise_revokes_what_a_refresh_left() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    server.rotate_refresh_tokens();
    let dir = tempfile::tempdir().expect("tempdir");
    let inner = Arc::new(MemorySecretStore::new());
    let (path, id) = account(&dir, true);
    let scope = Store::scope_of(&path);
    token_cache()
        .save(inner.as_ref(), &scope, id, &sign_in(&server).await, 0)
        .expect("save");
    let (store, removal_reached, go) = DeleteGated::over(&inner, false);
    let p = provider(&server, true);
    let roots = [server.root_cert_der().to_vec()];
    let removal = removal_over(&path, &store, id, &p, &roots, None);
    reached(removal_reached).await;
    let refreshed = token_cache()
        .access_token(inner.as_ref(), &scope, id, &p, now(), &roots, HANG_GUARD)
        .await;
    assert!(
        refreshed.is_err(),
        "nothing kept while the removal is under way"
    );
    assert!(Store::open(&path)
        .expect("store")
        .delete_account(AccountId(id))
        .expect("deleted"));
    go.send(()).expect("go");
    assert!(matches!(
        removal.await.expect("join"),
        Err(RemoveAccountFailure::NotFound)
    ));
    none_live(&server).await;
    assert!(
        inner.keys().is_empty(),
        "no secret left: {:?}",
        inner.keys()
    );
}

/// #2437: a second account at the same provider in the database at `path`,
/// signed in at `server` with its own refresh token stored in `secrets`:
/// its id and that token. At Google it may be the same user's, holding the
/// same grant.
async fn twin(server: &FakeTokenEndpoint, path: &str, secrets: &dyn SecretStore) -> (i64, String) {
    let id = {
        let store = Store::open(path).expect("store");
        let id = store
            .insert_account(&new_account("first.last@example.org", 993, 465))
            .expect("account");
        assert!(store.set_oauth_provider(id, Some("google")).expect("oauth"));
        id.0
    };
    let tokens = sign_in(server).await;
    let refresh = tokens.refresh_token.clone().expect("refresh token");
    token_cache()
        .save(secrets, &Store::scope_of(path), id, &tokens, now())
        .expect("save");
    (id, refresh)
}

/// What removing `id` must leave when its grant was shared (#2437): no row,
/// none of its secrets, no cached token; `other`'s secret stays.
fn assert_removed_beside(path: &str, secrets: &MemorySecretStore, id: i64, other: i64) {
    let store = Store::open(path).expect("store");
    assert!(store.get_account(AccountId(id)).expect("read").is_none());
    assert!(store.get_account(AccountId(other)).expect("read").is_some());
    assert_eq!(
        secrets.keys().len(),
        1,
        "only the other's: {:?}",
        secrets.keys()
    );
    assert!(secrets
        .get(&SecretKey::oauth_refresh_token(other))
        .expect("read")
        .is_some());
    assert_eq!(token_cache().cached(store.cache_scope(), id, now()), None);
}

/// #2437: removing one of two accounts at the same provider deletes it
/// locally and revokes nothing: the other may be the same user's, and
/// Google would end its grant too. The log says so, by account id only.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn removing_one_of_two_accounts_at_a_provider_revokes_nothing() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let dir = tempfile::tempdir().expect("tempdir");
    let secrets = MemorySecretStore::new();
    let (path, id, refresh) = signed_in_account(&server, &dir, &secrets).await;
    let (other, other_refresh) = twin(&server, &path, &secrets).await;
    let captured = Arc::new(Captured::default());
    let subscriber = Everything(captured.clone());
    let how = revocation(&server, true);
    let removed = tokio::task::block_in_place(|| {
        tracing::subscriber::with_default(subscriber, || {
            tracing::callsite::rebuild_interest_cache();
            remove_account_revoking(&path, &secrets, id, &how)
        })
    });
    assert!(matches!(removed, Ok(None)), "nothing to revoke");
    settled(&server).await;
    assert_eq!(server.revoked(), Vec::<String>::new(), "nothing revoked");
    let live = server.live_refresh_tokens();
    assert!(
        live.contains(&other_refresh),
        "the other account's stays live"
    );
    assert!(
        live.contains(&refresh),
        "left live: the grant may be shared"
    );
    assert_removed_beside(&path, &secrets, id, other);
    assert!(!mailcrane_core::oauth::revocations_under_way(&provider(
        &server, true
    )));
    let log = captured.0.lock().expect("lock").clone();
    assert!(log.contains("not revoked: grant may be in use"), "{log}");
    for secret in [&refresh, &other_refresh, "ann@example.org", "first.last"] {
        assert!(!log.contains(secret), "the log holds {secret}: {log}");
    }
}

/// #2437: removing an account while a sign-in at its provider waits for
/// its account revokes nothing: it may be the same user's, and the revoke
/// would end its grant. The account goes locally all the same.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn removal_revokes_nothing_while_a_sign_in_at_the_provider_waits() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let dir = tempfile::tempdir().expect("tempdir");
    let secrets = MemorySecretStore::new();
    let (path, id, _) = signed_in_account(&server, &dir, &secrets).await;
    let (waiting, _) = finished_sign_in(&server).await;
    let removed = remove_account_revoking(&path, &secrets, id, &revocation(&server, true));
    assert!(matches!(removed, Ok(None)), "nothing to revoke");
    settled(&server).await;
    assert_eq!(server.revoked(), Vec::<String>::new(), "nothing revoked");
    assert!(crate::oauth::finished_access_token(&waiting).is_some());
    assert_gone(&path, &secrets, id);
}

/// #2437 review: a sign-in trading its code while the account is removed
/// (out of `pending`, not yet in `finished`) holds a grant the removal's
/// revoke would end: the removal sees it and revokes nothing, and the
/// sign-in's new token stays live.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sign_in_trading_its_code_during_removal_keeps_its_token_live() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let dir = tempfile::tempdir().expect("tempdir");
    let secrets = MemorySecretStore::new();
    let (path, id, _) = signed_in_account(&server, &dir, &secrets).await;
    let held = server.hold_next_code();
    let again = server.clone();
    let trading = tokio::spawn(async move { finished_sign_in(&again).await });
    tokio::time::timeout(HANG_GUARD, held.reached())
        .await
        .expect("the code exchange arrived");
    let removed = remove_account_revoking(&path, &secrets, id, &revocation(&server, true));
    assert!(matches!(removed, Ok(None)), "nothing to revoke");
    held.release();
    let (waiting, _) = tokio::time::timeout(HANG_GUARD, trading)
        .await
        .expect("signed in")
        .expect("task");
    settled(&server).await;
    assert_eq!(server.revoked(), Vec::<String>::new(), "nothing revoked");
    let newest = server
        .issued_refresh_tokens()
        .last()
        .cloned()
        .expect("issued");
    assert!(server.live_refresh_tokens().contains(&newest));
    assert!(crate::oauth::finished_access_token(&waiting).is_some());
    assert_gone(&path, &secrets, id);
}

/// #2437, #1416: signing an account in again while it is removed deletes
/// the new token, and revokes nothing while another account at the provider
/// may hold the grant. Without one it is revoked once
/// (`signing_in_again_while_the_account_is_removed_keeps_nothing`).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn signing_in_again_while_removed_beside_another_account_revokes_nothing() {
    use mailcrane_testkit::{FakeImap, FakeSmtp};
    let tokens = FakeTokenEndpoint::start().await.expect("token endpoint");
    let (sign_in_id, token) = finished_sign_in(&tokens).await;
    let imap = FakeImap::builder()
        .user("ann@example.org", "unused")
        .xoauth2_token(token)
        .start()
        .await
        .expect("fake imap");
    let smtp = FakeSmtp::builder().start().await.expect("fake smtp");
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("mail.db").to_string_lossy().into_owned();
    let id = {
        let store = Store::open(&path).expect("store");
        let id = store
            .insert_account(&new_account(
                "ann@example.org",
                imap.addr().port(),
                smtp.addr().port(),
            ))
            .expect("account");
        assert!(store.set_oauth_provider(id, Some("google")).expect("oauth"));
        id
    };
    let inner = MemorySecretStore::new();
    let (other, other_refresh) = twin(&tokens, &path, &inner).await;
    let remover = path.clone();
    let secrets = Hooked {
        inner,
        after_put: move |_: &MemorySecretStore, key: &SecretKey| {
            if key == &SecretKey::oauth_refresh_token(id.0) {
                Store::open(&remover)
                    .expect("store")
                    .delete_account(id)
                    .expect("removed");
            }
        },
        after_delete: |_: &MemorySecretStore, _: &SecretKey| {},
    };
    let options = core::SetupOptions {
        timeout: HANG_GUARD,
        extra_root_certs: vec![imap.root_cert_der().to_vec(), smtp.root_cert_der().to_vec()],
    };
    let how = revocation(&tokens, true);
    assert_eq!(
        sign_in_again_revoking(&path, &secrets, &sign_in_id, id.0, &options, &how).await,
        Err(AddAccountError::SaveFailed)
    );
    settled(&tokens).await;
    assert_eq!(tokens.revoked(), Vec::<String>::new(), "nothing revoked");
    assert!(tokens.live_refresh_tokens().contains(&other_refresh));
    assert_removed_beside(&path, &secrets.inner, id.0, other);
}

/// #2437: a refresh that finishes with a rotated token after its account's
/// removal, which left the grant live as another account at the provider
/// may hold it, drops that token unrevoked and stores nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_token_rotated_after_a_shared_removal_is_dropped_unrevoked() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    server.rotate_refresh_tokens();
    let dir = tempfile::tempdir().expect("tempdir");
    let secrets = MemorySecretStore::new();
    let (path, id) = account(&dir, true);
    let scope = Store::scope_of(&path);
    // Signed in long ago: the access token has expired, so the next one needs a refresh.
    token_cache()
        .save(&secrets, &scope, id, &sign_in(&server).await, 0)
        .expect("save");
    let (other, other_refresh) = twin(&server, &path, &secrets).await;
    let hold = server.hold_next_refresh();
    let p = provider(&server, true);
    let roots = [server.root_cert_der().to_vec()];
    let refreshing =
        token_cache().access_token(&secrets, &scope, id, &p, now(), &roots, HANG_GUARD);
    let removing = async {
        hold.reached().await;
        let removed = remove_account_revoking(&path, &secrets, id, &revocation(&server, true));
        assert!(matches!(removed, Ok(None)), "nothing to revoke");
        hold.release();
    };
    let (result, ()) = tokio::join!(refreshing, removing);
    assert!(result.is_err(), "no token for a removed account");
    settled(&server).await;
    assert_eq!(
        server.grants().last().map(String::as_str),
        Some("refresh_token")
    );
    assert_eq!(server.revoked(), Vec::<String>::new(), "nothing revoked");
    assert!(server.live_refresh_tokens().contains(&other_refresh));
    assert_removed_beside(&path, &secrets, id, other);
}

/// How the fake IMAP server of [`add_finished`] answers the sign-in's
/// access token.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Imap {
    Takes,
    Refuses,
    Down,
}

/// Adds the finished sign-in `sign_in_id` (access token `token`) as a new
/// account in the database at `path`, revoking as `how` says, against fake
/// servers whose IMAP answers as `imap` says.
async fn add_finished(
    sign_in_id: &str,
    token: &str,
    path: &str,
    secrets: &dyn SecretStore,
    how: &Revocation,
    imap: Imap,
) -> Result<i64, AddAccountError> {
    use mailcrane_testkit::{FakeImap, FakeSmtp};
    let accepted = if imap == Imap::Refuses {
        "some-other-token".to_owned()
    } else {
        token.to_owned()
    };
    let server = FakeImap::builder()
        .user("ann@example.org", "unused")
        .xoauth2_token(accepted)
        .start()
        .await
        .expect("fake imap");
    let smtp = FakeSmtp::builder().start().await.expect("fake smtp");
    let port = if imap == Imap::Down {
        // A port nobody listens on: the connection is refused. Kept
        // reserved, so no parallel test's server takes it (#2546).
        mailcrane_testkit::ClosedPort::new()
            .expect("reserve")
            .leak()
    } else {
        server.addr().port()
    };
    let mut config =
        mailcrane_core::oauth::providers::google::account_config("ann@example.org", "Ann");
    config.imap.host = "localhost".into();
    config.imap.port = u32::from(port);
    config.smtp.host = "localhost".into();
    config.smtp.port = u32::from(smtp.addr().port());
    let options = core::SetupOptions {
        timeout: HANG_GUARD,
        extra_root_certs: vec![
            server.root_cert_der().to_vec(),
            smtp.root_cert_der().to_vec(),
        ],
    };
    add_oauth_revoking(path, secrets, sign_in_id, &config, "google", &options, how).await
}

/// Waits for the revoking threads `handles` started.
async fn all_finished(handles: Vec<std::thread::JoinHandle<()>>) {
    for handle in handles {
        finished(handle).await;
    }
}

/// #2428: a finished sign-in no account kept within `FINISHED_FOR` is
/// revoked at the next sweep, once, and is gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_expired_sign_in_is_revoked_at_the_next_sweep() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let (sign_in_id, _) = finished_sign_in(&server).await;
    crate::oauth::backdate_finished(&sign_in_id);
    let how = revocation(&server, true);
    all_finished(crate::oauth::revoke_expired(&how, &|_| false)).await;
    none_live(&server).await;
    assert_eq!(server.revoked(), server.issued_refresh_tokens(), "once");
    assert!(crate::oauth::finished_access_token(&sign_in_id).is_none());
}

/// #2428 under #2425: an expired sign-in at a provider where an account is
/// stored isn't revoked (that account may hold the same grant), only
/// dropped.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_expired_sign_in_beside_a_stored_account_is_dropped_unrevoked() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let (sign_in_id, _) = finished_sign_in(&server).await;
    crate::oauth::backdate_finished(&sign_in_id);
    let how = revocation(&server, true);
    all_finished(crate::oauth::revoke_expired(&how, &|p| p == "google")).await;
    settled(&server).await;
    assert_eq!(server.revoked(), Vec::<String>::new());
    assert_eq!(server.live_refresh_tokens(), server.issued_refresh_tokens());
    assert!(crate::oauth::finished_access_token(&sign_in_id).is_none());
}

/// #2428: a sweep leaves a sign-in still in time alone: it's added after.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sweep_leaves_a_sign_in_in_time_to_its_add() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let (sign_in_id, token) = finished_sign_in(&server).await;
    let how = revocation(&server, true);
    all_finished(crate::oauth::revoke_expired(&how, &|_| false)).await;
    let dir = tempfile::tempdir().expect("tempdir");
    let (path, _) = new_database(&dir);
    let secrets = MemorySecretStore::new();
    assert!(
        add_finished(&sign_in_id, &token, &path, &secrets, &how, Imap::Takes)
            .await
            .is_ok()
    );
    settled(&server).await;
    assert_eq!(server.revoked(), Vec::<String>::new());
}

/// #2428: a sweep that doesn't know an expired sign-in's provider keeps it
/// for one that does, which revokes it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_expired_sign_in_waits_for_a_sweep_that_knows_its_provider() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let (sign_in_id, _) = finished_sign_in(&server).await;
    crate::oauth::backdate_finished(&sign_in_id);
    let unknown = Revocation {
        provider: Box::new(|_| None),
        extra_roots: vec![],
        timeout: HANG_GUARD,
    };
    assert!(crate::oauth::revoke_expired(&unknown, &|_| false).is_empty());
    settled(&server).await;
    assert_eq!(server.revoked(), Vec::<String>::new());
    let how = revocation(&server, true);
    all_finished(crate::oauth::revoke_expired(&how, &|_| false)).await;
    none_live(&server).await;
    assert_eq!(server.revoked(), server.issued_refresh_tokens(), "once");
}

/// #2414: a sign-in its server refuses is dropped and revoked: no account
/// will keep it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_add_revokes_its_sign_in() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let (sign_in_id, token) = finished_sign_in(&server).await;
    let dir = tempfile::tempdir().expect("tempdir");
    let (path, _) = new_database(&dir);
    let secrets = MemorySecretStore::new();
    let how = revocation(&server, true);
    assert!(matches!(
        add_finished(&sign_in_id, &token, &path, &secrets, &how, Imap::Refuses).await,
        Err(AddAccountError::AuthFailed { .. })
    ));
    none_live(&server).await;
    assert_eq!(server.revoked(), server.issued_refresh_tokens(), "once");
    assert!(crate::oauth::finished_access_token(&sign_in_id).is_none());
    assert!(secrets.keys().is_empty());
}

/// #2414 under #2425: a sign-in refused as a duplicate is dropped, never
/// revoked: the account already there holds the same grant.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_duplicate_add_drops_its_sign_in_unrevoked() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let dir = tempfile::tempdir().expect("tempdir");
    let (path, _) = new_database(&dir);
    let secrets = MemorySecretStore::new();
    let how = revocation(&server, true);
    let (first, token) = finished_sign_in(&server).await;
    add_finished(&first, &token, &path, &secrets, &how, Imap::Takes)
        .await
        .expect("first add");
    let (second, token) = finished_sign_in(&server).await;
    assert_eq!(
        add_finished(&second, &token, &path, &secrets, &how, Imap::Takes).await,
        Err(AddAccountError::AlreadyAdded)
    );
    settled(&server).await;
    assert_eq!(server.revoked(), Vec::<String>::new());
    assert_eq!(server.live_refresh_tokens(), server.issued_refresh_tokens());
    assert!(crate::oauth::finished_access_token(&second).is_none());
}

/// #2414: a sign-in that couldn't reach its server is kept for another try,
/// unrevoked, and that try adds it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_add_that_cant_connect_keeps_its_sign_in_for_another_try() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let (sign_in_id, token) = finished_sign_in(&server).await;
    let dir = tempfile::tempdir().expect("tempdir");
    let (path, _) = new_database(&dir);
    let secrets = MemorySecretStore::new();
    let how = revocation(&server, true);
    assert!(matches!(
        add_finished(&sign_in_id, &token, &path, &secrets, &how, Imap::Down).await,
        Err(AddAccountError::CannotConnect { .. })
    ));
    assert!(crate::oauth::finished_access_token(&sign_in_id).is_some());
    assert!(
        add_finished(&sign_in_id, &token, &path, &secrets, &how, Imap::Takes)
            .await
            .is_ok()
    );
    settled(&server).await;
    assert_eq!(server.revoked(), Vec::<String>::new());
}

/// An OAuth account at `google` in a new database in `dir`, whose fake
/// IMAP server takes `accepted`: the path, the id and the servers (kept
/// running while held).
async fn stored_oauth_account(
    dir: &tempfile::TempDir,
    accepted: &str,
) -> (
    String,
    i64,
    core::SetupOptions,
    mailcrane_testkit::FakeImap,
    mailcrane_testkit::FakeSmtp,
) {
    use mailcrane_testkit::{FakeImap, FakeSmtp};
    let imap = FakeImap::builder()
        .user("ann@example.org", "unused")
        .xoauth2_token(accepted.to_owned())
        .start()
        .await
        .expect("fake imap");
    let smtp = FakeSmtp::builder().start().await.expect("fake smtp");
    let path = dir.path().join("mail.db").to_string_lossy().into_owned();
    let store = Store::open(&path).expect("store");
    let id = store
        .insert_account(&new_account(
            "ann@example.org",
            imap.addr().port(),
            smtp.addr().port(),
        ))
        .expect("account");
    assert!(store.set_oauth_provider(id, Some("google")).expect("oauth"));
    let options = core::SetupOptions {
        timeout: HANG_GUARD,
        extra_root_certs: vec![imap.root_cert_der().to_vec(), smtp.root_cert_der().to_vec()],
    };
    (path, id.0, options, imap, smtp)
}

/// #2414 under #2425: signing in again refused while the account is stored
/// drops the sign-in and revokes nothing: the account's own token may hold
/// the same grant.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_sign_in_again_drops_its_sign_in_unrevoked() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let (sign_in_id, _) = finished_sign_in(&server).await;
    let dir = tempfile::tempdir().expect("tempdir");
    let (path, id, options, _imap, _smtp) = stored_oauth_account(&dir, "some-other-token").await;
    let secrets = MemorySecretStore::new();
    let how = revocation(&server, true);
    assert!(matches!(
        sign_in_again_revoking(&path, &secrets, &sign_in_id, id, &options, &how).await,
        Err(AddAccountError::AuthFailed { .. })
    ));
    settled(&server).await;
    assert_eq!(server.revoked(), Vec::<String>::new());
    assert!(crate::oauth::finished_access_token(&sign_in_id).is_none());
}

/// #2414: signing in again an account already removed revokes the sign-in
/// (nothing will keep it), unless another account at the provider may hold
/// its grant (#2425).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn signing_in_again_a_removed_account_revokes_its_sign_in() {
    for other in [false, true] {
        let server = FakeTokenEndpoint::start().await.expect("server");
        let (sign_in_id, token) = finished_sign_in(&server).await;
        let dir = tempfile::tempdir().expect("tempdir");
        let (path, id, options, _imap, _smtp) = stored_oauth_account(&dir, &token).await;
        let store = Store::open(&path).expect("store");
        if other {
            let bob = store
                .insert_account(&new_account("bob@example.org", 993, 465))
                .expect("account");
            assert!(store
                .set_oauth_provider(bob, Some("google"))
                .expect("oauth"));
        }
        store.delete_account(AccountId(id)).expect("removed");
        let secrets = MemorySecretStore::new();
        let how = revocation(&server, true);
        assert_eq!(
            sign_in_again_revoking(&path, &secrets, &sign_in_id, id, &options, &how).await,
            Err(AddAccountError::SaveFailed)
        );
        assert!(crate::oauth::finished_access_token(&sign_in_id).is_none());
        if other {
            settled(&server).await;
            assert_eq!(server.revoked(), Vec::<String>::new(), "other: {other}");
        } else {
            none_live(&server).await;
            assert_eq!(server.revoked(), server.issued_refresh_tokens(), "once");
        }
    }
}

/// #2420: signing in again an account removed during the attach revokes the
/// token this sign-in attached, not whatever the key holds by then.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn signing_in_again_revokes_the_token_it_attached_not_the_stored_one() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let (sign_in_id, token) = finished_sign_in(&server).await;
    let dir = tempfile::tempdir().expect("tempdir");
    let (path, id, options, _imap, _smtp) = stored_oauth_account(&dir, &token).await;
    let remover = path.clone();
    let secrets = Hooked {
        inner: MemorySecretStore::new(),
        after_put: move |inner: &MemorySecretStore, key: &SecretKey| {
            // Another write replaced it, then the row went.
            inner
                .put(key, &Secret::from_string("unrelated".into()))
                .expect("put");
            Store::open(&remover)
                .expect("store")
                .delete_account(AccountId(id))
                .expect("removed");
        },
        after_delete: |_: &MemorySecretStore, _: &SecretKey| {},
    };
    let how = revocation(&server, true);
    assert_eq!(
        sign_in_again_revoking(&path, &secrets, &sign_in_id, id, &options, &how).await,
        Err(AddAccountError::SaveFailed)
    );
    none_live(&server).await;
    assert_eq!(
        server.revoked(),
        server.issued_refresh_tokens(),
        "the attached one"
    );
}

/// #2414 review: a sign-in refused as the duplicate of an account that
/// signs in with a password is revoked: that account holds no grant.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_duplicate_of_a_password_account_revokes_its_sign_in() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let dir = tempfile::tempdir().expect("tempdir");
    let (path, _) = account(&dir, false);
    let secrets = MemorySecretStore::new();
    let how = revocation(&server, true);
    let (sign_in_id, token) = finished_sign_in(&server).await;
    assert_eq!(
        add_finished(&sign_in_id, &token, &path, &secrets, &how, Imap::Takes).await,
        Err(AddAccountError::AlreadyAdded)
    );
    none_live(&server).await;
    assert_eq!(server.revoked(), server.issued_refresh_tokens(), "once");
    assert!(crate::oauth::finished_access_token(&sign_in_id).is_none());
}

/// #2414 review: signing in again an account that signs in with a password
/// revokes the sign-in: that account holds no grant.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn signing_in_again_a_password_account_revokes_its_sign_in() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let (sign_in_id, _) = finished_sign_in(&server).await;
    let dir = tempfile::tempdir().expect("tempdir");
    let (path, id) = account(&dir, false);
    let secrets = MemorySecretStore::new();
    let how = revocation(&server, true);
    let options = core::SetupOptions {
        timeout: HANG_GUARD,
        extra_root_certs: vec![],
    };
    assert_eq!(
        sign_in_again_revoking(&path, &secrets, &sign_in_id, id, &options, &how).await,
        Err(AddAccountError::SaveFailed)
    );
    none_live(&server).await;
    assert_eq!(server.revoked(), server.issued_refresh_tokens(), "once");
    assert!(crate::oauth::finished_access_token(&sign_in_id).is_none());
}

/// #2482 review: an expired sign-in isn't dropped by a sweep while another
/// sign-in at its server waits (it may hold the same grant), and is revoked
/// by the sweep at the end of that sign-in's refused add, once it has gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sweep_during_an_add_at_the_same_server_revokes_after_it() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let (expired, _) = finished_sign_in(&server).await;
    crate::oauth::backdate_finished(&expired);
    let (sign_in_id, token) = finished_sign_in(&server).await;
    let how = revocation(&server, true);
    assert!(crate::oauth::revoke_expired(&how, &|_| false).is_empty());
    settled(&server).await;
    assert_eq!(
        server.revoked(),
        Vec::<String>::new(),
        "kept while one waits"
    );
    let dir = tempfile::tempdir().expect("tempdir");
    let (path, _) = new_database(&dir);
    let secrets = MemorySecretStore::new();
    assert!(matches!(
        add_finished(&sign_in_id, &token, &path, &secrets, &how, Imap::Refuses).await,
        Err(AddAccountError::AuthFailed { .. })
    ));
    none_live(&server).await;
    let mut revoked = server.revoked();
    let mut issued = server.issued_refresh_tokens();
    revoked.sort();
    issued.sort();
    assert_eq!(revoked, issued, "both, once");
}

/// #2482 review: a double tap. The second add of a sign-in, refused as the
/// duplicate of the account the first one just saved, leaves the sign-in
/// to the first, whose attach needs it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_duplicate_add_leaves_a_sign_in_another_add_is_using() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let dir = tempfile::tempdir().expect("tempdir");
    let (path, _) = new_database(&dir);
    let secrets = MemorySecretStore::new();
    let how = revocation(&server, true);
    let (first, token) = finished_sign_in(&server).await;
    add_finished(&first, &token, &path, &secrets, &how, Imap::Takes)
        .await
        .expect("first add");
    let (second, token) = finished_sign_in(&server).await;
    // The first tap, between its save and its attach.
    let winner = crate::oauth::using(&second);
    assert_eq!(
        add_finished(&second, &token, &path, &secrets, &how, Imap::Takes).await,
        Err(AddAccountError::AlreadyAdded)
    );
    assert!(
        crate::oauth::finished_access_token(&second).is_some(),
        "left to the first tap"
    );
    drop(winner);
    settled(&server).await;
    assert_eq!(server.revoked(), Vec::<String>::new());
}

/// #2482 review: an add whose database can't be opened keeps its sign-in
/// for another try, unrevoked.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_add_that_cant_open_its_database_keeps_its_sign_in() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let (sign_in_id, token) = finished_sign_in(&server).await;
    let dir = tempfile::tempdir().expect("tempdir");
    // A directory: no database opens there.
    let path = dir.path().to_string_lossy().into_owned();
    let secrets = MemorySecretStore::new();
    let how = revocation(&server, true);
    assert_eq!(
        add_finished(&sign_in_id, &token, &path, &secrets, &how, Imap::Takes).await,
        Err(AddAccountError::SaveFailed)
    );
    assert!(crate::oauth::finished_access_token(&sign_in_id).is_some());
    settled(&server).await;
    assert_eq!(server.revoked(), Vec::<String>::new());
}

/// #2482 self-review: an expired sign-in a sweep finds possibly in use (a
/// stored account at the provider, or a database that can't be read) is
/// kept for a later sweep, which revokes it once the grant is free.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_expired_sign_in_in_use_at_one_sweep_is_revoked_at_a_later_one() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let (sign_in_id, _) = finished_sign_in(&server).await;
    crate::oauth::backdate_finished(&sign_in_id);
    let how = revocation(&server, true);
    assert!(crate::oauth::revoke_expired(&how, &|_| true).is_empty());
    settled(&server).await;
    assert_eq!(server.revoked(), Vec::<String>::new(), "kept, not revoked");
    all_finished(crate::oauth::revoke_expired(&how, &|_| false)).await;
    none_live(&server).await;
    assert_eq!(server.revoked(), server.issued_refresh_tokens(), "once");
}

/// #2525: an account removed while a finished sign-in at its provider waits
/// (a refused add the user gave up on) revokes nothing then, but its token
/// is kept in memory and revoked at the first sweep after nothing waits
/// there. It is not revoked while the sign-in still waits, nor while a
/// stored account holds the grant, and never twice.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_removal_during_a_waiting_sign_in_revokes_at_a_later_sweep() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let dir = tempfile::tempdir().expect("tempdir");
    let secrets = MemorySecretStore::new();
    let (path, id, refresh) = signed_in_account(&server, &dir, &secrets).await;
    let (waiting, _) = finished_sign_in(&server).await;
    let how = revocation(&server, true);
    let removed = remove_account_revoking(&path, &secrets, id, &how);
    assert!(matches!(removed, Ok(None)), "nothing revoked now");
    assert_gone(&path, &secrets, id);
    settled(&server).await;
    assert_eq!(server.revoked(), Vec::<String>::new(), "nothing revoked");
    // Still waiting: the sweep leaves the kept token alone.
    all_finished(crate::oauth::revoke_expired(&how, &|_| false)).await;
    settled(&server).await;
    assert_eq!(server.revoked(), Vec::<String>::new(), "still waiting");
    assert!(crate::oauth::finished_access_token(&waiting).is_some());
    // The sign-in ages out. A stored account holds the grant: kept again.
    crate::oauth::backdate_finished(&waiting);
    all_finished(crate::oauth::revoke_expired(&how, &|_| true)).await;
    settled(&server).await;
    assert_eq!(server.revoked(), Vec::<String>::new(), "grant in use");
    // Nothing waits, nothing holds the grant: revoked, with the sign-in's.
    all_finished(crate::oauth::revoke_expired(&how, &|_| false)).await;
    none_live(&server).await;
    let revoked = server.revoked();
    assert!(revoked.contains(&refresh), "the removed account's token");
    assert_eq!(revoked.len(), 2, "that and the sign-in's, once each");
    // Nothing is left to revoke.
    all_finished(crate::oauth::revoke_expired(&how, &|_| false)).await;
    settled(&server).await;
    assert_eq!(server.revoked().len(), 2, "not revoked again");
}

/// #2525: another stored account at the provider at removal time: nothing
/// is kept, and nothing is revoked at any sweep (it may hold the grant).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_removal_beside_a_stored_account_keeps_no_token_for_a_sweep() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let dir = tempfile::tempdir().expect("tempdir");
    let secrets = MemorySecretStore::new();
    let (path, id, _) = signed_in_account(&server, &dir, &secrets).await;
    let store = Store::open(&path).expect("store");
    let other = store
        .insert_account(&new_account("bob@example.org", 993, 465))
        .expect("account");
    assert!(store
        .set_oauth_provider(other, Some("google"))
        .expect("oauth"));
    let (waiting, _) = finished_sign_in(&server).await;
    let how = revocation(&server, true);
    let removed = remove_account_revoking(&path, &secrets, id, &how);
    assert!(matches!(removed, Ok(None)), "nothing revoked now");
    crate::oauth::backdate_finished(&waiting);
    // The sweep sees no stored account only if the test says so: the
    // removed account's token must not be among what it revokes.
    all_finished(crate::oauth::revoke_expired(&how, &|_| false)).await;
    settled(&server).await;
    assert_eq!(
        server.revoked().len(),
        1,
        "only the sign-in's: {:?}",
        server.revoked()
    );
}

/// #2525: a failed add, its token dropped by a keychain write that fails (or
/// kept by one that reports a failure), while another sign-in at the
/// provider waits: nothing is revoked then, but the token is kept and
/// revoked at the first sweep after nothing waits there, once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_add_beside_a_waiting_sign_in_revokes_at_a_later_sweep() {
    for writes_then_fails in [false, true] {
        let server = FakeTokenEndpoint::start().await.expect("server");
        let dir = tempfile::tempdir().expect("tempdir");
        let (path, _) = new_database(&dir);
        let (waiting, _) = finished_sign_in(&server).await;
        let how = revocation(&server, true);
        let added = if writes_then_fails {
            let secrets = PutWritesThenFails {
                inner: MemorySecretStore::new(),
                fail_next: AtomicBool::new(true),
            };
            add_signed_in(&server, &path, &secrets, &how).await
        } else {
            let secrets = PutFailsOnce {
                inner: MemorySecretStore::new(),
                fail_next: AtomicBool::new(true),
            };
            add_signed_in(&server, &path, &secrets, &how).await
        };
        assert_eq!(added, Err(AddAccountError::SaveFailed));
        settled(&server).await;
        assert_eq!(server.revoked(), Vec::<String>::new(), "nothing now");
        // The waiting sign-in ages out: the sweep revokes both, once each.
        crate::oauth::backdate_finished(&waiting);
        all_finished(crate::oauth::revoke_expired(&how, &|_| false)).await;
        none_live(&server).await;
        let mut revoked = server.revoked();
        revoked.sort();
        let mut issued = server.issued_refresh_tokens();
        issued.sort();
        assert_eq!(
            revoked, issued,
            "once each (writes then fails: {writes_then_fails})"
        );
    }
}

/// #2525: an add refused for good while another sign-in at the provider
/// waits: its token is kept for a later sweep, not dropped live.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_add_beside_a_waiting_sign_in_revokes_at_a_later_sweep() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let (waiting, _) = finished_sign_in(&server).await;
    let (sign_in_id, token) = finished_sign_in(&server).await;
    let dir = tempfile::tempdir().expect("tempdir");
    let (path, _) = new_database(&dir);
    let secrets = MemorySecretStore::new();
    let how = revocation(&server, true);
    assert!(matches!(
        add_finished(&sign_in_id, &token, &path, &secrets, &how, Imap::Refuses).await,
        Err(AddAccountError::AuthFailed { .. })
    ));
    settled(&server).await;
    assert_eq!(server.revoked(), Vec::<String>::new(), "nothing now");
    assert!(crate::oauth::finished_access_token(&sign_in_id).is_none());
    crate::oauth::backdate_finished(&waiting);
    all_finished(crate::oauth::revoke_expired(&how, &|_| false)).await;
    none_live(&server).await;
    let mut revoked = server.revoked();
    revoked.sort();
    let mut issued = server.issued_refresh_tokens();
    issued.sort();
    assert_eq!(revoked, issued, "once each");
}
