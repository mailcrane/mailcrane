//! The OAuth flow end to end against the fake token endpoint (M3-01).

#![allow(clippy::expect_used)] // test helpers may panic

use mailcrane_core::oauth::{begin, complete, OAuthError, OAuthProvider, TokenCache};
use mailcrane_core::secrets::{Secret, SecretKey, SecretStore};
use mailcrane_testkit::{FakeTokenEndpoint, MemorySecretStore};
use std::time::Duration;

const REDIRECT: &str = "app.mailcrane:/oauth2redirect";
const T: Duration = Duration::from_secs(10);
/// The database the tokens belong to (a `Store::cache_scope`).
const DB: &str = "file:test.db";

fn provider(server: &FakeTokenEndpoint) -> OAuthProvider {
    OAuthProvider {
        id: "test".into(),
        authorization_endpoint: url::Url::parse("https://auth.example.org/authorize").expect("url"),
        token_endpoint: url::Url::parse(&server.token_url()).expect("url"),
        client_id: "client-1".into(),
        scopes: vec!["mail".into()],
        redirect_uri: REDIRECT.into(),
        extra_auth_params: vec![],
        revocation_endpoint: url::Url::parse(&server.revoke_url()).ok(),
    }
}

/// Starts a sign-in and plays the browser: returns the tokens.
async fn sign_in(server: &FakeTokenEndpoint) -> mailcrane_core::oauth::Tokens {
    let (request, pending) = begin(&provider(server), None).expect("begin");
    let challenge = request
        .url
        .query_pairs()
        .find(|(k, _)| k == "code_challenge")
        .map(|(_, v)| v.into_owned())
        .expect("challenge");
    let code = server.authorize(&challenge, REDIRECT, "client-1");
    let redirect = format!("{REDIRECT}?code={code}&state={}", request.state);
    complete(&pending, &redirect, &[server.root_cert_der().to_vec()], T)
        .await
        .expect("tokens")
}

#[tokio::test]
async fn code_exchange_with_pkce_gives_tokens() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let tokens = sign_in(&server).await;
    assert!(tokens.access_token.starts_with("access-"));
    assert_eq!(tokens.expires_in, Some(3600));
    assert!(tokens.refresh_token.is_some());
    assert_eq!(server.grants(), ["authorization_code"]);
}

#[tokio::test]
async fn a_code_used_with_the_wrong_verifier_is_refused() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let (request, pending) = begin(&provider(&server), None).expect("begin");
    // The provider saw a different challenge (another app's request).
    let code = server.authorize("not-our-challenge", REDIRECT, "client-1");
    let redirect = format!("{REDIRECT}?code={code}&state={}", request.state);
    let result = complete(&pending, &redirect, &[server.root_cert_der().to_vec()], T).await;
    assert_eq!(result, Err(OAuthError::ReauthRequired));
}

#[tokio::test]
async fn refresh_tokens_live_only_in_secure_storage_and_are_used_to_refresh() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    server.rotate_refresh_tokens();
    let secrets = MemorySecretStore::new();
    let cache = TokenCache::new();
    let roots = [server.root_cert_der().to_vec()];
    let tokens = sign_in(&server).await;
    let first = cache.save(&secrets, DB, 7, &tokens, 1_000).expect("save");
    assert_eq!(
        secrets.keys(),
        vec![SecretKey::oauth_refresh_token(7).as_str().to_owned()]
    );

    // Still fresh: no request.
    let same = cache
        .access_token(&secrets, DB, 7, &provider(&server), 1_000 + 60, &roots, T)
        .await
        .expect("cached");
    assert_eq!(same, first);
    assert_eq!(server.grants(), ["authorization_code"]);

    // Within 5 minutes of expiry: refreshed, and the rotated refresh token is kept.
    let before = secrets
        .get(&SecretKey::oauth_refresh_token(7))
        .expect("get")
        .expect("stored");
    let fresh = cache
        .access_token(
            &secrets,
            DB,
            7,
            &provider(&server),
            1_000 + 3600 - 200,
            &roots,
            T,
        )
        .await
        .expect("refreshed");
    assert_ne!(fresh, first);
    assert_eq!(server.grants(), ["authorization_code", "refresh_token"]);
    let after = secrets
        .get(&SecretKey::oauth_refresh_token(7))
        .expect("get")
        .expect("stored");
    assert_ne!(
        before.expose(),
        after.expose(),
        "rotated refresh token saved"
    );
    assert!(!format!("{fresh:?}").contains("access-"));
}

#[tokio::test]
async fn invalid_grant_on_refresh_asks_to_sign_in_again() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let secrets = MemorySecretStore::new();
    let cache = TokenCache::new();
    let roots = [server.root_cert_der().to_vec()];
    let tokens = sign_in(&server).await;
    cache.save(&secrets, DB, 3, &tokens, 0).expect("save");
    server.revoke_all();
    let result = cache
        .access_token(&secrets, DB, 3, &provider(&server), 10_000, &roots, T)
        .await;
    assert_eq!(result, Err(OAuthError::ReauthRequired));
    // The dead refresh token is gone, so the app asks once, not on every sync.
    assert!(secrets.keys().is_empty());
    // And without one, it's ReauthRequired at once, with no request.
    let grants = server.grants().len();
    assert_eq!(
        cache
            .access_token(&secrets, DB, 3, &provider(&server), 10_000, &roots, T)
            .await,
        Err(OAuthError::ReauthRequired)
    );
    assert_eq!(server.grants().len(), grants);
}

#[tokio::test]
async fn the_same_account_id_in_two_databases_never_shares_a_token() {
    // #434: account IDs start at 1 in every database; tests running side by side (or two profiles) each have
    // an account 1, and one removing or replacing its cached access token must not touch the other's. (The
    // refresh tokens in the secret store are still keyed by account ID alone: #437.)
    let server = FakeTokenEndpoint::start().await.expect("server");
    let secrets = MemorySecretStore::new();
    let cache = TokenCache::new();
    let first = cache
        .save(&secrets, "file:a.db", 1, &sign_in(&server).await, 0)
        .expect("save a");
    let other = cache
        .save(&secrets, "file:b.db", 1, &sign_in(&server).await, 0)
        .expect("save b");
    assert_ne!(first, other);
    assert_eq!(cache.cached("file:a.db", 1, 60), Some(first.clone()));
    assert_eq!(cache.cached("file:b.db", 1, 60), Some(other));
    // Removing account 1 from b leaves a's alone.
    cache.forget("file:b.db", 1);
    assert_eq!(cache.cached("file:b.db", 1, 60), None);
    assert_eq!(cache.cached("file:a.db", 1, 60), Some(first));
}

/// #1508: a refresh still out when its account is removed must not put a token back. The provider rotates the
/// refresh token, so the answer carries a new one that only the late save would store.
#[tokio::test]
async fn a_refresh_that_finishes_after_removal_keeps_nothing_with_rotation() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    server.rotate_refresh_tokens();
    a_refresh_racing_removal_keeps_nothing(&server).await;
}

/// #1508: the same without rotation: the answer has no refresh token, and the access token isn't cached.
#[tokio::test]
async fn a_refresh_that_finishes_after_removal_keeps_nothing_without_rotation() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    a_refresh_racing_removal_keeps_nothing(&server).await;
}

async fn a_refresh_racing_removal_keeps_nothing(server: &FakeTokenEndpoint) {
    let secrets = MemorySecretStore::new();
    let cache = TokenCache::new();
    let roots = [server.root_cert_der().to_vec()];
    cache
        .save(&secrets, DB, 9, &sign_in(server).await, 0)
        .expect("save");
    let hold = server.hold_next_refresh();
    let p = provider(server);
    // Expired: the next access token needs a refresh, which the provider holds.
    let refreshing = cache.access_token(&secrets, DB, 9, &p, 10_000, &roots, T);
    let removing = async {
        hold.reached().await;
        // What removing the account does (mailcrane-ffi's remove_account_with): the tombstone first, then the
        // secrets.
        cache.remove_account(DB, 9);
        secrets
            .delete(&SecretKey::oauth_refresh_token(9))
            .expect("delete");
        hold.release();
    };
    let (result, ()) = tokio::join!(refreshing, removing);
    assert_eq!(result, Err(OAuthError::ReauthRequired));
    assert!(secrets.keys().is_empty(), "no refresh token survives");
    assert_eq!(cache.cached(DB, 9, 10_000), None, "no access token cached");
    assert_eq!(server.grants(), ["authorization_code", "refresh_token"]);
}

/// #1508: a removal is per database (#434), and one that failed is taken back.
#[tokio::test]
async fn a_removal_blocks_only_its_own_account_until_it_fails() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let secrets = MemorySecretStore::new();
    let cache = TokenCache::new();
    cache.remove_account("file:b.db", 1);
    let kept = cache
        .save(&secrets, "file:a.db", 1, &sign_in(&server).await, 0)
        .expect("a's account 1 is another account");
    assert_eq!(cache.cached("file:a.db", 1, 60), Some(kept));
    assert_eq!(
        cache.save(&secrets, "file:b.db", 1, &sign_in(&server).await, 0),
        Err(OAuthError::ReauthRequired)
    );
    assert_eq!(cache.cached("file:b.db", 1, 60), None);
    // The removal failed, so the account is still there and keeps its tokens again.
    cache.removal_failed("file:b.db", 1);
    let again = cache
        .save(&secrets, "file:b.db", 1, &sign_in(&server).await, 0)
        .expect("kept again");
    assert_eq!(cache.cached("file:b.db", 1, 60), Some(again));
}

/// #1508 review: a refresh with no new refresh token, finishing during a
/// removal, leaves the stored one to the removal, so a removal that fails
/// keeps a working account.
#[tokio::test]
async fn a_save_during_removal_deletes_only_a_token_it_wrote() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let secrets = MemorySecretStore::new();
    let key = SecretKey::oauth_refresh_token(1);
    secrets
        .put(&key, &Secret::from_string("stored".into()))
        .expect("put");
    let cache = TokenCache::new();
    cache.remove_account("file:a.db", 1);
    let mut tokens = sign_in(&server).await;
    tokens.refresh_token = None;
    assert_eq!(
        cache.save(&secrets, "file:a.db", 1, &tokens, 0),
        Err(OAuthError::ReauthRequired)
    );
    assert!(secrets.get(&key).expect("read").is_some(), "still stored");
    assert_eq!(cache.cached("file:a.db", 1, 60), None);
}

/// #1508, RFC 7009 §2.1: the refresh token is posted with its type hint, and stops working.
#[tokio::test]
async fn revoking_sends_the_refresh_token_with_its_hint() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let roots = [server.root_cert_der().to_vec()];
    let tokens = sign_in(&server).await;
    let refresh = tokens.refresh_token.clone().expect("refresh token");
    mailcrane_core::oauth::revoke(&provider(&server), &refresh, &roots, T)
        .await
        .expect("revoked");
    assert_eq!(server.revoked(), std::slice::from_ref(&refresh));
    assert_eq!(server.revoke_hints(), ["refresh_token"]);
    assert_eq!(
        mailcrane_core::oauth::refresh(&provider(&server), &refresh, &roots, T).await,
        Err(OAuthError::ReauthRequired)
    );
    // A provider in an outage: an error, nothing more (the caller only logs it).
    server.outage(true);
    assert_eq!(
        mailcrane_core::oauth::revoke(&provider(&server), &refresh, &roots, T).await,
        Err(OAuthError::Refused)
    );
}
