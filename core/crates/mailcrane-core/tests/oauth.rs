//! The OAuth flow end to end against the fake token endpoint (M3-01).

#![allow(clippy::expect_used)] // test helpers may panic

use mailcrane_core::oauth::{begin, complete, OAuthError, OAuthProvider, TokenCache};
use mailcrane_core::secrets::{Secret, SecretError, SecretKey, SecretStore};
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

/// #2497: with an https redirect URI, a redirect for another host, port or
/// userinfo is refused and no token request is sent; ours, with or without
/// the default port written out, still exchanges the code.
#[tokio::test]
async fn only_our_https_redirect_exchanges_the_code() {
    const OURS: &str = "https://app.example.org/cb";
    let server = FakeTokenEndpoint::start().await.expect("server");
    let roots = [server.root_cert_der().to_vec()];
    let mut p = provider(&server);
    p.redirect_uri = OURS.into();
    for forged in [
        "https://other.example.org/cb",
        "https://app.example.org:8443/cb",
        "https://x@app.example.org/cb",
    ] {
        let (request, pending) = begin(&p, None).expect("begin");
        let redirect = format!("{forged}?code=c&state={}", request.state);
        assert_eq!(
            complete(&pending, &redirect, &roots, T).await,
            Err(OAuthError::MalformedRedirect),
            "{forged}"
        );
    }
    assert!(server.grants().is_empty(), "no token request");

    for ours in [OURS, "https://app.example.org:443/cb"] {
        let (request, pending) = begin(&p, None).expect("begin");
        let challenge = request
            .url
            .query_pairs()
            .find(|(k, _)| k == "code_challenge")
            .map(|(_, v)| v.into_owned())
            .expect("challenge");
        let code = server.authorize(&challenge, OURS, "client-1");
        let redirect = format!("{ours}?code={code}&state={}", request.state);
        let tokens = complete(&pending, &redirect, &roots, T)
            .await
            .expect("tokens");
        assert!(tokens.access_token.starts_with("access-"), "{ours}");
    }
    assert_eq!(
        server.grants(),
        ["authorization_code", "authorization_code"]
    );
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

/// #1601: a refresh whose token can't be read because secure storage is locked
/// for now is `StorageLocked` (temporary), not `Storage`, and keeps the token.
#[tokio::test]
async fn a_locked_secret_store_is_a_temporary_refresh_failure() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let secrets = MemorySecretStore::new();
    let cache = TokenCache::new();
    let roots = [server.root_cert_der().to_vec()];
    let tokens = sign_in(&server).await;
    cache.save(&secrets, DB, 4, &tokens, 0).expect("save");
    for (error, expected) in [
        (SecretError::Unavailable, OAuthError::StorageLocked),
        (SecretError::Invalidated, OAuthError::Storage),
    ] {
        secrets.fail_with(Some(error));
        let result = cache
            .access_token(&secrets, DB, 4, &provider(&server), 10_000, &roots, T)
            .await;
        assert_eq!(result, Err(expected));
    }
    secrets.fail_with(None);
    assert!(stored(&secrets, 4).is_some(), "the refresh token is kept");
    let after = cache
        .access_token(&secrets, DB, 4, &provider(&server), 10_000, &roots, T)
        .await;
    assert!(after.is_ok(), "it refreshes once unlocked");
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
    // The rest of the removal (#1881): once the row is gone it takes a token
    // a refresh left it, to revoke, and deletes the secrets once more.
    drop(cache.removal_succeeded(DB, 9, None));
    secrets
        .delete(&SecretKey::oauth_refresh_token(9))
        .expect("delete");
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

/// #1881 review: a double tap whose removals both fail, one of them unable
/// to tell whether the row is still there. That one stops counting, so the
/// other's failure lifts the tombstone, and the account keeps its tokens.
#[tokio::test]
async fn a_removal_that_cant_tell_leaves_the_others_failure_to_lift_the_tombstone() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let secrets = MemorySecretStore::new();
    let cache = TokenCache::new();
    cache.remove_account(DB, 1);
    cache.remove_account(DB, 1);
    cache.removal_unsettled(DB, 1);
    assert_eq!(
        cache.save(&secrets, DB, 1, &sign_in(&server).await, 0),
        Err(OAuthError::ReauthRequired),
        "still tombstoned for the other removal"
    );
    cache.removal_failed(DB, 1);
    let kept = cache
        .save(&secrets, DB, 1, &sign_in(&server).await, 0)
        .expect("kept again");
    assert_eq!(cache.cached(DB, 1, 60), Some(kept));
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

/// #2393: a sign-in saved after its account's removal finished keeps
/// nothing, and the refresh token it dropped is revoked at the provider,
/// once, with its hint. One saved without a refresh token (Google may leave
/// it out) has nothing to revoke and sends nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sign_in_saved_after_removal_revokes_its_refresh_token() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let roots = [server.root_cert_der().to_vec()];
    let p = provider(&server);
    let secrets = MemorySecretStore::new();
    let cache = TokenCache::new();
    // The removal ran to its end: nothing is pending for it.
    cache.remove_account(DB, 3);
    assert!(cache.removal_succeeded(DB, 3, None).is_empty());
    let mut without = sign_in(&server).await;
    without.refresh_token = None;
    assert_eq!(
        cache
            .save_signed_in(&secrets, DB, 3, &without, 0, T, Some(&p), &roots, &|| false)
            .await,
        Err(OAuthError::ReauthRequired)
    );
    let tokens = sign_in(&server).await;
    assert_eq!(
        cache
            .save_signed_in(&secrets, DB, 3, &tokens, 0, T, Some(&p), &roots, &|| false)
            .await,
        Err(OAuthError::ReauthRequired)
    );
    assert!(secrets.keys().is_empty(), "nothing stored");
    assert_eq!(cache.cached(DB, 3, 60), None, "nothing cached");
    // Revoked on a thread of its own: waited for through the fake's record.
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    while server.live_refresh_tokens().len() > 1 && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let dropped = tokens.refresh_token.clone().expect("refresh token");
    assert_eq!(server.revoked(), [dropped], "only the dropped one, once");
    assert_eq!(server.revoke_hints(), ["refresh_token"]);
    // The first sign-in's token was never handed to the cache: still live.
    assert_eq!(server.live_refresh_tokens().len(), 1);
}

/// #2393: a sign-in saved for an account that wasn't removed keeps its
/// refresh token, live: nothing is revoked.
#[tokio::test]
async fn a_sign_in_saved_for_a_kept_account_revokes_nothing() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let roots = [server.root_cert_der().to_vec()];
    let p = provider(&server);
    let secrets = MemorySecretStore::new();
    let cache = TokenCache::new();
    let tokens = sign_in(&server).await;
    let saved = cache
        .save_signed_in(&secrets, DB, 4, &tokens, 0, T, Some(&p), &roots, &|| false)
        .await
        .expect("saved");
    assert_eq!(cache.cached(DB, 4, 60), Some(saved));
    assert_eq!(stored(&secrets, 4), tokens.refresh_token.clone());
    assert_eq!(server.live_refresh_tokens(), server.issued_refresh_tokens());
    assert!(server.revoked().is_empty(), "nothing revoked");
}

/// #2393 review: a removal that failed and couldn't tell whether the row is
/// still there leaves the tombstone with nothing pending, but didn't finish:
/// the account and its stored token may still be there. A sign-in saved
/// then is dropped, never revoked: Google revokes the whole grant for any
/// of its refresh tokens, which would kill the account's stored one too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sign_in_saved_after_an_unsettled_removal_revokes_nothing() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let roots = [server.root_cert_der().to_vec()];
    let p = provider(&server);
    let secrets = MemorySecretStore::new();
    let cache = TokenCache::new();
    cache.remove_account(DB, 5);
    cache.removal_unsettled(DB, 5);
    let tokens = sign_in(&server).await;
    assert_eq!(
        cache
            .save_signed_in(&secrets, DB, 5, &tokens, 0, T, Some(&p), &roots, &|| false)
            .await,
        Err(OAuthError::ReauthRequired),
        "still tombstoned"
    );
    assert_eq!(cache.cached(DB, 5, 60), None, "nothing cached");
    // A revoke would run on a thread of its own: give it time to land.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(server.revoked().is_empty(), "nothing revoked");
    assert_eq!(server.live_refresh_tokens(), server.issued_refresh_tokens());
    // A removal that then finds the row gone finished it: a sign-in saved
    // after that is revoked again.
    cache.remove_account(DB, 5);
    assert!(cache.removal_found_row_gone(DB, 5, None).is_empty());
    let late = sign_in(&server).await;
    assert_eq!(
        cache
            .save_signed_in(&secrets, DB, 5, &late, 0, T, Some(&p), &roots, &|| false)
            .await,
        Err(OAuthError::ReauthRequired)
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    while server.revoked().is_empty() && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let dropped = late.refresh_token.clone().expect("refresh token");
    assert_eq!(server.revoked(), [dropped], "only the late one");
}

/// The account's stored refresh token, as text.
fn stored(secrets: &MemorySecretStore, account: i64) -> Option<String> {
    secrets
        .get(&SecretKey::oauth_refresh_token(account))
        .expect("read")
        .map(|s| String::from_utf8(s.expose().to_vec()).expect("text"))
}

/// Lets the other branches of a `join!` run until they wait.
async fn let_others_run() {
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
}

/// #1639 test A: two callers on an expired cache, against a provider that
/// rotates refresh tokens. One refresh goes out, both get its token, and the
/// rotated refresh token is the one kept. (Two refreshes with R1 would have
/// the second refused, and R2 deleted with it.)
#[tokio::test]
async fn two_callers_at_once_share_one_refresh_with_rotation() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    server.rotate_refresh_tokens();
    let secrets = MemorySecretStore::new();
    let cache = TokenCache::new();
    let roots = [server.root_cert_der().to_vec()];
    let tokens = sign_in(&server).await;
    let r1 = tokens.refresh_token.clone().expect("refresh token");
    cache.save(&secrets, DB, 7, &tokens, 0).expect("save");
    let hold = server.hold_next_refresh();
    let p = provider(&server);
    let first = cache.access_token(&secrets, DB, 7, &p, 10_000, &roots, T);
    let second_after_the_first_is_out = async {
        hold.reached().await;
        let second = cache.access_token(&secrets, DB, 7, &p, 10_000, &roots, T);
        let release = async {
            // The second caller has read the expired cache by now.
            let_others_run().await;
            hold.release();
        };
        tokio::join!(second, release).0
    };
    let (first, second) = tokio::join!(first, second_after_the_first_is_out);
    let first = first.expect("first caller");
    assert_eq!(
        second,
        Ok(first.clone()),
        "the second takes the first's token"
    );
    assert_eq!(
        server.grants(),
        ["authorization_code", "refresh_token"],
        "one refresh, not two"
    );
    let kept = stored(&secrets, 7).expect("still signed in");
    assert!(kept != r1, "the rotated token is kept");
    assert_eq!(cache.cached(DB, 7, 10_000), Some(first));
}

/// #1639 test B: a refresh with R1 is refused because another refresh (here
/// another process) rotated it to R2 and saved R2 meanwhile. The refusal is
/// about R1: R2 stays, and the call takes the access token saved with it.
#[tokio::test]
async fn a_refusal_of_a_replaced_token_keeps_the_newer_one_and_its_access_token() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    server.rotate_refresh_tokens();
    let secrets = MemorySecretStore::new();
    let cache = TokenCache::new();
    let roots = [server.root_cert_der().to_vec()];
    let tokens = sign_in(&server).await;
    let r1 = tokens.refresh_token.clone().expect("refresh token");
    cache.save(&secrets, DB, 7, &tokens, 0).expect("save");
    let hold = server.hold_next_refresh();
    let p = provider(&server);
    let refreshing = cache.access_token(&secrets, DB, 7, &p, 10_000, &roots, T);
    let elsewhere = async {
        hold.reached().await;
        // The other refresh isn't held: it rotates R1 to R2, and both are saved.
        let newer = mailcrane_core::oauth::refresh(&p, &r1, &roots, T)
            .await
            .expect("other refresh");
        let r2 = newer.refresh_token.clone().expect("rotated");
        let saved = cache
            .save(&secrets, DB, 7, &newer, 10_000)
            .expect("save newer");
        hold.release();
        (r2, saved)
    };
    let (result, (r2, saved)) = tokio::join!(refreshing, elsewhere);
    assert_eq!(
        result,
        Ok(saved),
        "the newer access token, not ReauthRequired"
    );
    assert_eq!(stored(&secrets, 7), Some(r2), "R2 stays stored");
    assert_eq!(
        server.grants(),
        ["authorization_code", "refresh_token", "refresh_token"]
    );
}

/// #1639 test B, when the newer refresh token came without a usable access
/// token: the call refreshes with it once, and nothing is deleted.
#[tokio::test]
async fn a_refusal_of_a_replaced_token_refreshes_once_with_the_newer_one() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    server.rotate_refresh_tokens();
    let secrets = MemorySecretStore::new();
    let cache = TokenCache::new();
    let roots = [server.root_cert_der().to_vec()];
    let tokens = sign_in(&server).await;
    let r1 = tokens.refresh_token.clone().expect("refresh token");
    cache.save(&secrets, DB, 7, &tokens, 0).expect("save");
    let hold = server.hold_next_refresh();
    let p = provider(&server);
    let refreshing = cache.access_token(&secrets, DB, 7, &p, 10_000, &roots, T);
    let elsewhere = async {
        hold.reached().await;
        let newer = mailcrane_core::oauth::refresh(&p, &r1, &roots, T)
            .await
            .expect("other refresh");
        let r2 = newer.refresh_token.clone().expect("rotated");
        // Only the refresh token reached this store (another process's
        // access token stays in its own memory).
        secrets
            .put(
                &SecretKey::oauth_refresh_token(7),
                &Secret::from_string(r2.clone()),
            )
            .expect("put");
        hold.release();
        r2
    };
    let (result, r2) = tokio::join!(refreshing, elsewhere);
    let token = result.expect("refreshed with R2");
    let r3 = stored(&secrets, 7).expect("still signed in");
    assert_ne!(r3, r1);
    assert_ne!(r3, r2, "R2 was used once, and rotated");
    assert_eq!(cache.cached(DB, 7, 10_000), Some(token));
    assert_eq!(
        server.grants(),
        [
            "authorization_code",
            "refresh_token",
            "refresh_token",
            "refresh_token"
        ]
    );
}

/// #1639 test C: a refusal of the token still stored signs the account out,
/// as before.
#[tokio::test]
async fn a_refusal_of_the_stored_token_still_deletes_it() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    server.rotate_refresh_tokens();
    let secrets = MemorySecretStore::new();
    let cache = TokenCache::new();
    let roots = [server.root_cert_der().to_vec()];
    cache
        .save(&secrets, DB, 7, &sign_in(&server).await, 0)
        .expect("save");
    server.refuse_refreshes(Some("invalid_grant"));
    assert_eq!(
        cache
            .access_token(&secrets, DB, 7, &provider(&server), 10_000, &roots, T)
            .await,
        Err(OAuthError::ReauthRequired)
    );
    assert!(secrets.keys().is_empty(), "the dead token is deleted");
    assert_eq!(cache.cached(DB, 7, 0), None);
    assert_eq!(server.grants(), ["authorization_code", "refresh_token"]);
}

/// #1639: a refresh out for one account holds up no other account, nor the
/// same account ID in another database (#434).
#[tokio::test]
async fn a_refresh_out_holds_up_only_its_own_account() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let secrets = MemorySecretStore::new();
    let cache = TokenCache::new();
    let roots = [server.root_cert_der().to_vec()];
    cache
        .save(&secrets, DB, 1, &sign_in(&server).await, 0)
        .expect("save 1");
    cache
        .save(&secrets, DB, 2, &sign_in(&server).await, 0)
        .expect("save 2");
    let hold = server.hold_next_refresh();
    let p = provider(&server);
    let held = cache.access_token(&secrets, DB, 1, &p, 10_000, &roots, T);
    let others = async {
        hold.reached().await;
        let other_account = tokio::time::timeout(
            T,
            cache.access_token(&secrets, DB, 2, &p, 10_000, &roots, T),
        )
        .await
        .expect("account 2 doesn't wait");
        // Account 1 of another database (refresh tokens are keyed by account
        // ID alone, #437, so it refreshes with the same one).
        let other_database = tokio::time::timeout(
            T,
            cache.access_token(&secrets, "file:other.db", 1, &p, 10_000, &roots, T),
        )
        .await
        .expect("the other database's account 1 doesn't wait");
        hold.release();
        (other_account, other_database)
    };
    let (held, (other_account, other_database)) = tokio::join!(held, others);
    assert!(held.is_ok());
    assert!(other_account.is_ok());
    assert!(other_database.is_ok());
}

/// #1639: a refresh that fails for another reason (here an outage) lets the
/// next caller try again; it doesn't wait for ever.
#[tokio::test]
async fn a_failed_refresh_lets_the_next_caller_try() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let secrets = MemorySecretStore::new();
    let cache = TokenCache::new();
    let roots = [server.root_cert_der().to_vec()];
    cache
        .save(&secrets, DB, 7, &sign_in(&server).await, 0)
        .expect("save");
    let p = provider(&server);
    server.outage(true);
    let failed = cache
        .access_token(&secrets, DB, 7, &p, 10_000, &roots, T)
        .await;
    assert!(failed.is_err());
    assert_ne!(failed, Err(OAuthError::ReauthRequired));
    assert!(stored(&secrets, 7).is_some(), "an outage signs nobody out");
    server.outage(false);
    let again = tokio::time::timeout(
        T,
        cache.access_token(&secrets, DB, 7, &p, 10_000, &roots, T),
    )
    .await
    .expect("not held up by the failed one");
    assert!(again.is_ok());
}

/// #1639 review: callers waiting behind a refresh that fails (a provider in trouble) take
/// its answer at once, rather than each trying again in turn.
#[tokio::test]
async fn callers_waiting_behind_a_failed_refresh_take_its_answer() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let secrets = MemorySecretStore::new();
    let cache = TokenCache::new();
    let roots = [server.root_cert_der().to_vec()];
    cache
        .save(&secrets, DB, 7, &sign_in(&server).await, 0)
        .expect("save");
    // RFC 6749 §5.2 allows other codes; a provider in trouble (counted in
    // `grants()`, unlike an outage page).
    server.refuse_refreshes(Some("temporarily_unavailable"));
    let hold = server.hold_next_refresh();
    let p = provider(&server);
    let first = cache.access_token(&secrets, DB, 7, &p, 10_000, &roots, T);
    let waiter = async {
        hold.reached().await;
        let waiter = cache.access_token(&secrets, DB, 7, &p, 10_000, &roots, T);
        let release = async {
            let_others_run().await;
            hold.release();
        };
        tokio::join!(waiter, release).0
    };
    let (first, waiter) = tokio::join!(first, waiter);
    let failure = first.expect_err("a provider in trouble");
    assert_ne!(failure, OAuthError::ReauthRequired);
    assert_eq!(waiter, Err(failure), "the same answer");
    assert_eq!(server.grants(), ["authorization_code", "refresh_token"]);
    assert!(
        stored(&secrets, 7).is_some(),
        "a passing failure signs nobody out"
    );
}

/// #1817 review: a failure is handed only to the callers already waiting
/// when it was set. One that comes after it, while a waiter still keeps the
/// account's lock alive, asks the provider again, so the account refreshes
/// once the provider is back rather than never until the app restarts.
#[tokio::test]
async fn a_caller_after_a_failed_refresh_still_refreshes() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let secrets = MemorySecretStore::new();
    let cache = TokenCache::new();
    let roots = [server.root_cert_der().to_vec()];
    cache
        .save(&secrets, DB, 7, &sign_in(&server).await, 0)
        .expect("save");
    server.refuse_refreshes(Some("temporarily_unavailable"));
    let hold = server.hold_next_refresh();
    let p = provider(&server);
    let first_then_late = async {
        let first = cache
            .access_token(&secrets, DB, 7, &p, 10_000, &roots, T)
            .await;
        // The provider is back. This caller comes after the failure, while
        // the waiter (woken, not yet run) still holds the lock's entry.
        server.refuse_refreshes(None);
        let late = cache
            .access_token(&secrets, DB, 7, &p, 10_000, &roots, T)
            .await;
        (first, late)
    };
    let waiter = async {
        hold.reached().await;
        let waiter = cache.access_token(&secrets, DB, 7, &p, 10_000, &roots, T);
        let release = async {
            let_others_run().await;
            hold.release();
        };
        tokio::join!(waiter, release).0
    };
    let ((first, late), waiter) = tokio::join!(first_then_late, waiter);
    let failure = first.expect_err("a provider in trouble");
    assert_eq!(waiter, Err(failure), "the waiter takes the failure");
    assert!(late.is_ok(), "the late caller refreshes: {late:?}");
    assert_eq!(
        server.grants(),
        ["authorization_code", "refresh_token", "refresh_token"]
    );
}

/// #1817 review: a waiter takes the token the caller ahead saved even when
/// it has 5 minutes or less left (here the waiter's clock is later: a
/// provider's short `expires_in` looks the same), rather than refreshing in
/// turn.
#[tokio::test]
async fn a_waiter_takes_a_short_lived_token_saved_ahead_of_it() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let secrets = MemorySecretStore::new();
    let cache = TokenCache::new();
    let roots = [server.root_cert_der().to_vec()];
    cache
        .save(&secrets, DB, 7, &sign_in(&server).await, 0)
        .expect("save");
    let hold = server.hold_next_refresh();
    let p = provider(&server);
    // Saved at 10_000 with 3600 s: 200 s left at 13_400.
    let first = cache.access_token(&secrets, DB, 7, &p, 10_000, &roots, T);
    let waiter = async {
        hold.reached().await;
        let waiter = cache.access_token(&secrets, DB, 7, &p, 13_400, &roots, T);
        let release = async {
            let_others_run().await;
            hold.release();
        };
        tokio::join!(waiter, release).0
    };
    let (first, waiter) = tokio::join!(first, waiter);
    assert_eq!(waiter, Ok(first.expect("first caller")));
    assert_eq!(
        server.grants(),
        ["authorization_code", "refresh_token"],
        "one refresh, not one per waiter"
    );
}

/// #1639 review: refused twice, each time because another process had
/// replaced the token meanwhile. The stored token was never refused, so it
/// stays, and the answer is a passing failure, not a sign-out.
#[tokio::test]
async fn refused_twice_for_replaced_tokens_is_a_passing_failure() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    server.rotate_refresh_tokens();
    let secrets = MemorySecretStore::new();
    let cache = TokenCache::new();
    let roots = [server.root_cert_der().to_vec()];
    let tokens = sign_in(&server).await;
    let r1 = tokens.refresh_token.clone().expect("refresh token");
    cache.save(&secrets, DB, 7, &tokens, 0).expect("save");
    let p = provider(&server);
    // What the other process does while one of this one's refreshes is out:
    // rotates the token it holds, and stores the new one.
    let rotate_elsewhere = |old: String| {
        let (p, roots, secrets) = (&p, &roots, &secrets);
        async move {
            let newer = mailcrane_core::oauth::refresh(p, &old, roots, T)
                .await
                .expect("other refresh")
                .refresh_token
                .clone()
                .expect("rotated");
            secrets
                .put(
                    &SecretKey::oauth_refresh_token(7),
                    &Secret::from_string(newer.clone()),
                )
                .expect("put");
            newer
        }
    };
    let first_hold = server.hold_next_refresh();
    let refreshing = cache.access_token(&secrets, DB, 7, &p, 10_000, &roots, T);
    let elsewhere = async {
        first_hold.reached().await;
        let r2 = rotate_elsewhere(r1.clone()).await;
        let second_hold = server.hold_next_refresh();
        first_hold.release();
        second_hold.reached().await;
        let r3 = rotate_elsewhere(r2).await;
        second_hold.release();
        r3
    };
    let (result, r3) = tokio::join!(refreshing, elsewhere);
    assert_eq!(result, Err(OAuthError::Network));
    assert_eq!(
        stored(&secrets, 7),
        Some(r3),
        "the never-refused token stays"
    );
}

/// A secret store whose reads fail once the first `good_reads` are used.
struct ReadsFailAfter {
    inner: MemorySecretStore,
    good_reads: std::sync::atomic::AtomicUsize,
}

impl SecretStore for ReadsFailAfter {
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
        use std::sync::atomic::Ordering;
        let left = self.good_reads.load(Ordering::SeqCst);
        if left == 0 {
            return Err(mailcrane_core::secrets::SecretError::Unavailable);
        }
        self.good_reads.store(left - 1, Ordering::SeqCst);
        self.inner.get(key)
    }

    fn delete(&self, key: &SecretKey) -> Result<(), mailcrane_core::secrets::SecretError> {
        self.inner.delete(key)
    }
}

/// #1639 review: a refusal followed by a store that can't be read still asks
/// the user to sign in (as before), and deletes nothing it couldn't compare.
#[tokio::test]
async fn a_refusal_with_the_store_unreadable_still_asks_to_sign_in() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let secrets = ReadsFailAfter {
        inner: MemorySecretStore::new(),
        good_reads: std::sync::atomic::AtomicUsize::new(1),
    };
    let cache = TokenCache::new();
    let roots = [server.root_cert_der().to_vec()];
    cache
        .save(&secrets, DB, 7, &sign_in(&server).await, 0)
        .expect("save");
    server.refuse_refreshes(Some("invalid_grant"));
    assert_eq!(
        cache
            .access_token(&secrets, DB, 7, &provider(&server), 10_000, &roots, T)
            .await,
        Err(OAuthError::ReauthRequired)
    );
    assert_eq!(cache.cached(DB, 7, 0), None);
    assert_eq!(
        secrets.inner.keys().len(),
        1,
        "not compared, so not deleted"
    );
}

/// A store that never fails, run in the caller (not shared, #1816): a caller
/// cancelled with its refresh out lets the lock go at once.
fn unshared() -> ReadsFailAfter {
    ReadsFailAfter {
        inner: MemorySecretStore::new(),
        good_reads: std::sync::atomic::AtomicUsize::new(usize::MAX),
    }
}

/// How many refresh requests the provider answered.
fn refreshes(server: &FakeTokenEndpoint) -> usize {
    server
        .grants()
        .iter()
        .filter(|grant| *grant == "refresh_token")
        .count()
}

/// #1825 item 1: a waiter's wait is counted per holder, not for the whole
/// queue. A holds the lock for 2t and is cancelled; B then holds it for 2t
/// and succeeds. C, with 3t per holder, waited 4t in all and takes B's
/// token instead of failing with `Network` at 3t.
#[tokio::test]
async fn a_waiter_behind_two_holders_waits_for_each_in_turn() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let secrets = unshared();
    let cache = TokenCache::new();
    let roots = [server.root_cert_der().to_vec()];
    cache
        .save(&secrets, DB, 7, &sign_in(&server).await, 0)
        .expect("save");
    let p = provider(&server);
    let t = Duration::from_millis(500);
    let first_hold = server.hold_next_refresh();
    let mut a = Box::pin(cache.access_token(&secrets, DB, 7, &p, 10_000, &roots, T));
    tokio::select! {
        _ = &mut a => panic!("A's refresh is held"),
        () = first_hold.reached() => {}
    }
    let second_hold = server.hold_next_refresh();
    let b = cache.access_token(&secrets, DB, 7, &p, 10_000, &roots, T);
    let c = cache.access_token(&secrets, DB, 7, &p, 10_000, &roots, t);
    let script = async {
        // B and C queue behind A.
        tokio::time::sleep(t * 2).await;
        drop(a);
        // B took the lock and its refresh is out.
        second_hold.reached().await;
        tokio::time::sleep(t * 2).await;
        second_hold.release();
        first_hold.release();
    };
    let (b, c, ()) = tokio::join!(b, c, script);
    let b = b.expect("B refreshes");
    assert_eq!(c, Ok(b), "C takes B's token: it sent nothing");
    // A's request may or may not be answered once its caller is gone.
    assert!(refreshes(&server) <= 2, "{:?}", server.grants());
}

/// #1825 review: a sign-in the user is watching waits 3 × its timeout in
/// all, however many refreshes are queued ahead of it. A and B each hold
/// the lock for 2t: the sign-in answers `Network` at 3t, not after B at 4t.
#[tokio::test]
async fn a_sign_in_behind_two_holders_waits_three_timeouts_in_all() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let secrets = unshared();
    let cache = TokenCache::new();
    let roots = [server.root_cert_der().to_vec()];
    cache
        .save(&secrets, DB, 7, &sign_in(&server).await, 0)
        .expect("save");
    let again = sign_in(&server).await;
    let p = provider(&server);
    let t = Duration::from_millis(500);
    let first_hold = server.hold_next_refresh();
    let mut a = Box::pin(cache.access_token(&secrets, DB, 7, &p, 10_000, &roots, T));
    tokio::select! {
        _ = &mut a => panic!("A's refresh is held"),
        () = first_hold.reached() => {}
    }
    let second_hold = server.hold_next_refresh();
    let b = cache.access_token(&secrets, DB, 7, &p, 10_000, &roots, T);
    let signed_in = async {
        let started = std::time::Instant::now();
        let result = cache
            .save_signed_in(
                &secrets,
                DB,
                7,
                &again,
                10_000,
                t,
                Some(&p),
                &roots,
                &|| false,
            )
            .await;
        (result, started.elapsed())
    };
    let script = async {
        tokio::time::sleep(t * 2).await;
        drop(a);
        second_hold.reached().await;
        tokio::time::sleep(t * 2).await;
        second_hold.release();
        first_hold.release();
    };
    let (b, (signed_in, waited), ()) = tokio::join!(b, signed_in, script);
    assert!(b.is_ok(), "{b:?}");
    assert_eq!(signed_in, Err(OAuthError::Network));
    assert!(waited >= t * 3 && waited < t * 4, "{waited:?}");
}

/// #1825 item 1: a holder that never finishes still fails a waiter with
/// `Network` after 3 × its timeout, and a zero timeout tries once without
/// waiting rather than spinning.
#[tokio::test]
async fn a_waiter_behind_a_stuck_holder_gives_up_after_three_timeouts() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let secrets = MemorySecretStore::new();
    let cache = TokenCache::new();
    let roots = [server.root_cert_der().to_vec()];
    cache
        .save(&secrets, DB, 7, &sign_in(&server).await, 0)
        .expect("save");
    let p = provider(&server);
    let t = Duration::from_millis(300);
    let hold = server.hold_next_refresh();
    let stuck = cache.access_token(&secrets, DB, 7, &p, 10_000, &roots, T);
    let waiters = async {
        hold.reached().await;
        let started = std::time::Instant::now();
        let waiter = cache
            .access_token(&secrets, DB, 7, &p, 10_000, &roots, t)
            .await;
        let waited = started.elapsed();
        let at_once = tokio::time::timeout(
            T,
            cache.access_token(&secrets, DB, 7, &p, 10_000, &roots, Duration::ZERO),
        )
        .await
        .expect("a zero timeout doesn't wait");
        hold.release();
        (waiter, waited, at_once)
    };
    let (stuck, (waiter, waited, at_once)) = tokio::join!(stuck, waiters);
    assert!(stuck.is_ok(), "{stuck:?}");
    assert_eq!(waiter, Err(OAuthError::Network));
    assert!(waited >= t * 3, "gave up after {waited:?}");
    assert_eq!(at_once, Err(OAuthError::Network));
    assert_eq!(
        server.grants(),
        ["authorization_code", "refresh_token"],
        "only the stuck one's request"
    );
}

/// #1825 item 2: callers waiting behind a refusal the store couldn't be
/// read to check take the read's error (`StorageLocked` here, #1825 review),
/// rather than each sending the refused token again, even once the store
/// reads again; and nothing is deleted. The holder answers
/// `ReauthRequired`.
#[tokio::test]
async fn waiters_behind_a_refusal_with_the_store_unreadable_send_nothing() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let secrets = ReadsFailAfter {
        inner: MemorySecretStore::new(),
        good_reads: std::sync::atomic::AtomicUsize::new(1),
    };
    let cache = TokenCache::new();
    let roots = [server.root_cert_der().to_vec()];
    cache
        .save(&secrets, DB, 7, &sign_in(&server).await, 0)
        .expect("save");
    server.refuse_refreshes(Some("invalid_grant"));
    let hold = server.hold_next_refresh();
    let p = provider(&server);
    let first = async {
        let first = cache
            .access_token(&secrets, DB, 7, &p, 10_000, &roots, T)
            .await;
        // The store reads again before the waiters run: they still take
        // the read's error, and send nothing.
        secrets
            .good_reads
            .store(usize::MAX, std::sync::atomic::Ordering::SeqCst);
        first
    };
    let waiters = async {
        hold.reached().await;
        let second = cache.access_token(&secrets, DB, 7, &p, 10_000, &roots, T);
        let third = cache.access_token(&secrets, DB, 7, &p, 10_000, &roots, T);
        let release = async {
            let_others_run().await;
            hold.release();
        };
        let (second, third, ()) = tokio::join!(second, third, release);
        (second, third)
    };
    let (first, (second, third)) = tokio::join!(first, waiters);
    assert_eq!(first, Err(OAuthError::ReauthRequired));
    // Only locked: temporary for the waiters (#1825 review).
    assert_eq!(second, Err(OAuthError::StorageLocked));
    assert_eq!(third, Err(OAuthError::StorageLocked));
    assert_eq!(
        server.grants(),
        ["authorization_code", "refresh_token"],
        "one refresh request"
    );
    assert_eq!(
        secrets.inner.keys().len(),
        1,
        "not compared, so not deleted"
    );
}

/// #1825 item 2 with #1817: a caller that comes after that refusal, while a
/// waiter still keeps the lock's entry alive, asks the provider itself.
#[tokio::test]
async fn a_caller_after_a_refusal_with_the_store_unreadable_still_refreshes() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let secrets = ReadsFailAfter {
        inner: MemorySecretStore::new(),
        good_reads: std::sync::atomic::AtomicUsize::new(1),
    };
    let cache = TokenCache::new();
    let roots = [server.root_cert_der().to_vec()];
    cache
        .save(&secrets, DB, 7, &sign_in(&server).await, 0)
        .expect("save");
    server.refuse_refreshes(Some("invalid_grant"));
    let hold = server.hold_next_refresh();
    let p = provider(&server);
    let first_then_late = async {
        let first = cache
            .access_token(&secrets, DB, 7, &p, 10_000, &roots, T)
            .await;
        // The store reads again and the provider answers. The waiter is
        // woken, not yet run.
        secrets
            .good_reads
            .store(1, std::sync::atomic::Ordering::SeqCst);
        server.refuse_refreshes(None);
        let late = cache
            .access_token(&secrets, DB, 7, &p, 10_000, &roots, T)
            .await;
        (first, late)
    };
    let waiter = async {
        hold.reached().await;
        let waiter = cache.access_token(&secrets, DB, 7, &p, 10_000, &roots, T);
        let release = async {
            let_others_run().await;
            hold.release();
        };
        tokio::join!(waiter, release).0
    };
    let ((first, late), waiter) = tokio::join!(first_then_late, waiter);
    assert_eq!(first, Err(OAuthError::ReauthRequired));
    // The waiter takes the store's read error, as the holder couldn't
    // compare the token (#1825 review): it tries again later.
    assert_eq!(waiter, Err(OAuthError::StorageLocked));
    assert!(late.is_ok(), "the late caller refreshes: {late:?}");
    assert_eq!(
        server.grants(),
        ["authorization_code", "refresh_token", "refresh_token"]
    );
}

/// #1825 item 3: a holder whose refresh timed out after t leaves `Network`
/// only to waiters that wouldn't wait longer. One with t takes it without a
/// request; one with 3t asks the provider itself, and gets a token.
#[tokio::test]
async fn a_timed_out_refresh_is_shared_only_with_waiters_as_patient() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let secrets = MemorySecretStore::new();
    let cache = TokenCache::new();
    let roots = [server.root_cert_der().to_vec()];
    cache
        .save(&secrets, DB, 7, &sign_in(&server).await, 0)
        .expect("save");
    let p = provider(&server);
    let t = Duration::from_millis(300);
    // Held past the holder's timeout, then let go.
    let hold = server.hold_next_refresh();
    let holder = cache.access_token(&secrets, DB, 7, &p, 10_000, &roots, t);
    let waiters = async {
        hold.reached().await;
        let as_patient = cache.access_token(&secrets, DB, 7, &p, 10_000, &roots, t);
        let more_patient = cache.access_token(&secrets, DB, 7, &p, 10_000, &roots, t * 3);
        let (as_patient, more_patient) = tokio::join!(as_patient, more_patient);
        hold.release();
        (as_patient, more_patient)
    };
    let (holder, (as_patient, more_patient)) = tokio::join!(holder, waiters);
    assert_eq!(holder, Err(OAuthError::Network), "timed out");
    // A request from it would have had an answer at once.
    assert_eq!(as_patient, Err(OAuthError::Network), "took the failure");
    assert!(more_patient.is_ok(), "asked itself: {more_patient:?}");
}

/// #1825 item 3: `refresh_held`'s second pass, refused twice for tokens
/// replaced meanwhile, ends in a `Network` that no timeout caused. It goes
/// to a waiter with the same timeout, not to one with a longer one, which
/// refreshes with the stored token, never refused.
#[tokio::test]
async fn refused_twice_for_replaced_tokens_is_shared_only_with_waiters_as_patient() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    server.rotate_refresh_tokens();
    let secrets = MemorySecretStore::new();
    let cache = TokenCache::new();
    let roots = [server.root_cert_der().to_vec()];
    let tokens = sign_in(&server).await;
    let r1 = tokens.refresh_token.clone().expect("refresh token");
    cache.save(&secrets, DB, 7, &tokens, 0).expect("save");
    let p = provider(&server);
    let rotate_elsewhere = |old: String| {
        let (p, roots, secrets) = (&p, &roots, &secrets);
        async move {
            let newer = mailcrane_core::oauth::refresh(p, &old, roots, T)
                .await
                .expect("other refresh")
                .refresh_token
                .clone()
                .expect("rotated");
            secrets
                .put(
                    &SecretKey::oauth_refresh_token(7),
                    &Secret::from_string(newer.clone()),
                )
                .expect("put");
            newer
        }
    };
    let first_hold = server.hold_next_refresh();
    let refreshing = cache.access_token(&secrets, DB, 7, &p, 10_000, &roots, T);
    let elsewhere = async {
        first_hold.reached().await;
        let as_patient = cache.access_token(&secrets, DB, 7, &p, 10_000, &roots, T);
        let more_patient = cache.access_token(&secrets, DB, 7, &p, 10_000, &roots, T * 3);
        let script = async {
            // Both waiters queue behind the refresh out.
            let_others_run().await;
            let r2 = rotate_elsewhere(r1.clone()).await;
            let second_hold = server.hold_next_refresh();
            first_hold.release();
            second_hold.reached().await;
            let r3 = rotate_elsewhere(r2).await;
            second_hold.release();
            r3
        };
        tokio::join!(as_patient, more_patient, script)
    };
    let (result, (as_patient, more_patient, _r3)) = tokio::join!(refreshing, elsewhere);
    assert_eq!(result, Err(OAuthError::Network));
    assert_eq!(as_patient, Err(OAuthError::Network), "took the failure");
    assert!(more_patient.is_ok(), "asked itself: {more_patient:?}");
    assert_eq!(
        refreshes(&server),
        5,
        "two refused, two elsewhere, one by the more patient waiter: {:?}",
        server.grants()
    );
}

/// #1639: a caller cancelled with its refresh out doesn't hold the next one
/// up. Since #1816 that refresh goes on without it, so the next caller waits
/// for it and takes its token rather than sending the same refresh token
/// again (which a rotating provider would refuse). One that never answers
/// is #1816's `a_cancelled_callers_failed_refresh_lets_the_next_caller_try`.
#[tokio::test]
async fn a_cancelled_refresh_lets_the_next_caller_try() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let secrets = MemorySecretStore::new();
    let cache = TokenCache::new();
    let roots = [server.root_cert_der().to_vec()];
    cache
        .save(&secrets, DB, 7, &sign_in(&server).await, 0)
        .expect("save");
    let p = provider(&server);
    let hold = server.hold_next_refresh();
    {
        let first = cache.access_token(&secrets, DB, 7, &p, 10_000, &roots, T);
        tokio::select! {
            _ = first => panic!("the first refresh is held"),
            () = hold.reached() => {}
        }
        // `first` is dropped here, with its refresh out.
    }
    let next = cache.access_token(&secrets, DB, 7, &p, 10_000, &roots, T);
    let release = async {
        let_others_run().await;
        hold.release();
    };
    let (next, ()) = tokio::time::timeout(T, async { tokio::join!(next, release) })
        .await
        .expect("not held up by the cancelled one");
    assert!(next.is_ok());
    assert_eq!(
        server.grants(),
        ["authorization_code", "refresh_token"],
        "the next caller took the cancelled one's refresh"
    );
}

/// #1639 with #1508: a caller waiting for another's refresh when the account
/// is removed keeps nothing, and asks the provider nothing.
#[tokio::test]
async fn a_caller_waiting_through_a_removal_keeps_nothing() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    server.rotate_refresh_tokens();
    let secrets = MemorySecretStore::new();
    let cache = TokenCache::new();
    let roots = [server.root_cert_der().to_vec()];
    cache
        .save(&secrets, DB, 9, &sign_in(&server).await, 0)
        .expect("save");
    let hold = server.hold_next_refresh();
    let p = provider(&server);
    let first = cache.access_token(&secrets, DB, 9, &p, 10_000, &roots, T);
    let waiter_and_removal = async {
        hold.reached().await;
        let waiter = cache.access_token(&secrets, DB, 9, &p, 10_000, &roots, T);
        let removal = async {
            let_others_run().await;
            // What removing the account does: the tombstone, then the secrets.
            cache.remove_account(DB, 9);
            secrets
                .delete(&SecretKey::oauth_refresh_token(9))
                .expect("delete");
            hold.release();
        };
        tokio::join!(waiter, removal).0
    };
    let (first, waiter) = tokio::join!(first, waiter_and_removal);
    assert_eq!(first, Err(OAuthError::ReauthRequired));
    assert_eq!(waiter, Err(OAuthError::ReauthRequired));
    // The rest of the removal (#1881): once the row is gone it takes a token
    // a refresh left it, to revoke, and deletes the secrets once more.
    drop(cache.removal_succeeded(DB, 9, None));
    secrets
        .delete(&SecretKey::oauth_refresh_token(9))
        .expect("delete");
    assert!(secrets.keys().is_empty(), "no refresh token survives");
    assert_eq!(cache.cached(DB, 9, 10_000), None);
    assert_eq!(server.grants(), ["authorization_code", "refresh_token"]);
}

/// A secret store that, on its `arm_on`-th read, reads first and then lets
/// a sign-in run (`reached`), waiting for it to save (`saved`, or a short
/// while, as a sign-in that waits for the refresh doesn't save meanwhile)
/// before it answers with what it read: a sign-in landing between a refused
/// refresh's re-read and its delete.
struct SignInDuringRead {
    inner: MemorySecretStore,
    reads: std::sync::atomic::AtomicUsize,
    arm_on: usize,
    reached: std::sync::Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    saved: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
}

impl SecretStore for SignInDuringRead {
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
        use std::sync::atomic::Ordering;
        let read = self.inner.get(key);
        if self.reads.fetch_add(1, Ordering::SeqCst) + 1 == self.arm_on {
            if let Some(reached) = self.reached.lock().expect("lock").take() {
                let _ = reached.send(());
            }
            let saved = self.saved.lock().expect("lock");
            let _ = saved.recv_timeout(Duration::from_millis(500));
        }
        read
    }

    fn delete(&self, key: &SecretKey) -> Result<(), mailcrane_core::secrets::SecretError> {
        self.inner.delete(key)
    }
}

/// #1826: the user signs in again while a refresh with the old, revoked
/// token is being refused. The sign-in's save lands after the refresh read
/// the stored token again (still the old one) and before it deletes it:
/// the new token must survive, and its access token stay cached.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sign_in_saved_while_a_refusal_checks_the_stored_token_keeps_the_new_one() {
    use std::sync::Arc;
    let server = FakeTokenEndpoint::start().await.expect("server");
    let roots = [server.root_cert_der().to_vec()];
    let p = provider(&server);
    let old = sign_in(&server).await;
    // The user revoked access, then signs in again.
    server.revoke_all();
    let again = sign_in(&server).await;
    let r2 = again.refresh_token.clone().expect("refresh token");
    let (reached_tx, reached_rx) = tokio::sync::oneshot::channel();
    let (saved_tx, saved_rx) = std::sync::mpsc::channel();
    let secrets = Arc::new(SignInDuringRead {
        inner: MemorySecretStore::new(),
        reads: std::sync::atomic::AtomicUsize::new(0),
        // The refresh's first read is the token it sends; the second, after
        // the refusal, is the re-read.
        arm_on: 2,
        reached: std::sync::Mutex::new(Some(reached_tx)),
        saved: std::sync::Mutex::new(saved_rx),
    });
    let cache = Arc::new(TokenCache::new());
    cache.save(&*secrets, DB, 7, &old, 0).expect("save");
    let signing_in = {
        let (cache, secrets) = (cache.clone(), secrets.clone());
        tokio::spawn(async move {
            reached_rx.await.expect("re-read reached");
            let saved = cache
                .save_signed_in(&*secrets, DB, 7, &again, 10_000, T, None, &[], &|| false)
                .await;
            let _ = saved_tx.send(());
            saved
        })
    };
    let refreshed = cache
        .access_token(&*secrets, DB, 7, &p, 10_000, &roots, T)
        .await;
    let saved = signing_in.await.expect("sign-in task").expect("signed in");
    assert_eq!(refreshed, Err(OAuthError::ReauthRequired));
    assert_eq!(
        stored(&secrets.inner, 7),
        Some(r2),
        "the new refresh token survives the refusal of the old one"
    );
    assert_eq!(cache.cached(DB, 7, 10_000), Some(saved));
}

/// A secret store whose next write fails while `fail_next` is set.
struct PutFailsOnce {
    inner: MemorySecretStore,
    fail_next: std::sync::atomic::AtomicBool,
}

impl SecretStore for PutFailsOnce {
    // Not shared: work runs in the caller (#1816).
    fn shared(&self) -> Option<std::sync::Arc<dyn SecretStore>> {
        None
    }
    fn put(
        &self,
        key: &SecretKey,
        value: &Secret,
    ) -> Result<(), mailcrane_core::secrets::SecretError> {
        if self
            .fail_next
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            return Err(mailcrane_core::secrets::SecretError::Unavailable);
        }
        self.inner.put(key, value)
    }

    fn get(&self, key: &SecretKey) -> Result<Option<Secret>, mailcrane_core::secrets::SecretError> {
        self.inner.get(key)
    }

    fn delete(&self, key: &SecretKey) -> Result<(), mailcrane_core::secrets::SecretError> {
        self.inner.delete(key)
    }
}

/// #2413: a sign-in whose refresh token can't be written fails, and the
/// token, which nobody keeps, is revoked at the provider once, with its hint
/// (RFC 7009 §2.1): the grant doesn't stay live for an account that has none.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sign_in_whose_write_fails_revokes_its_refresh_token() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let roots = [server.root_cert_der().to_vec()];
    let p = provider(&server);
    let secrets = PutFailsOnce {
        inner: MemorySecretStore::new(),
        fail_next: std::sync::atomic::AtomicBool::new(true),
    };
    let cache = TokenCache::new();
    let tokens = sign_in(&server).await;
    let refresh = tokens.refresh_token.clone().expect("refresh token");
    assert_eq!(
        cache
            .save_signed_in(&secrets, DB, 8, &tokens, 0, T, Some(&p), &roots, &|| false)
            .await,
        Err(OAuthError::StorageLocked)
    );
    assert!(secrets.inner.keys().is_empty(), "nothing stored");
    assert_eq!(cache.cached(DB, 8, 60), None, "nothing cached");
    // Revoked on a thread of its own: waited for through the fake's record.
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    while !server.live_refresh_tokens().is_empty() && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(server.live_refresh_tokens(), Vec::<String>::new());
    assert_eq!(server.revoked(), [refresh], "once");
    assert_eq!(server.revoke_hints(), ["refresh_token"]);
}

/// #2413 review: a sign-in's dropped refresh token is counted as being
/// revoked before `in_use` is asked whether the grant is shared, so a new
/// sign-in that starts after the check waits for the revoke rather than
/// trading its code while it goes out. Whatever `in_use` says.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dropped_token_counts_as_revoking_before_in_use_is_asked() {
    for shared in [true, false] {
        let server = FakeTokenEndpoint::start().await.expect("server");
        let roots = [server.root_cert_der().to_vec()];
        let p = provider(&server);
        let secrets = PutFailsOnce {
            inner: MemorySecretStore::new(),
            fail_next: std::sync::atomic::AtomicBool::new(true),
        };
        let cache = TokenCache::new();
        let tokens = sign_in(&server).await;
        let asked = std::sync::Mutex::new(Vec::new());
        let in_use = || {
            asked
                .lock()
                .expect("lock")
                .push(mailcrane_core::oauth::revocations_under_way(&p));
            shared
        };
        assert_eq!(
            cache
                .save_signed_in(&secrets, DB, 8, &tokens, 0, T, Some(&p), &roots, &in_use)
                .await,
            Err(OAuthError::StorageLocked)
        );
        assert_eq!(*asked.lock().expect("lock"), [true], "shared: {shared}");
        assert!(
            mailcrane_core::oauth::revocations_settled(&p, Duration::from_secs(60)).await,
            "settled (shared: {shared})"
        );
        assert_eq!(
            server.revoked().len(),
            usize::from(!shared),
            "shared: {shared}"
        );
    }
}

/// Every event's fields, from the thread it's the default on.
#[derive(Default)]
struct Captured(std::sync::Mutex<String>);

struct Everything(std::sync::Arc<Captured>);

impl Everything {
    fn push(&self, text: &str) {
        if let Ok(mut all) = self.0 .0.lock() {
            all.push_str(text);
        }
    }
}

impl tracing::Subscriber for Everything {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        let mut text = String::new();
        span.record(&mut Fields(&mut text));
        self.push(&text);
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, values: &tracing::span::Record<'_>) {
        let mut text = String::new();
        values.record(&mut Fields(&mut text));
        self.push(&text);
    }
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        let mut text = String::new();
        event.record(&mut Fields(&mut text));
        text.push('\n');
        self.push(&text);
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

/// #2413: the same with no provider, or one without a revocation endpoint:
/// nothing is sent, and each says so once in the log, never with the token.
/// A refresh whose new token can't be written keeps it in memory (#1827) and
/// revokes nothing.
#[tokio::test]
async fn a_sign_in_whose_write_fails_sends_nothing_without_an_endpoint() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let roots = [server.root_cert_der().to_vec()];
    let mut no_endpoint = provider(&server);
    no_endpoint.revocation_endpoint = None;
    let secrets = PutFailsOnce {
        inner: MemorySecretStore::new(),
        fail_next: std::sync::atomic::AtomicBool::new(false),
    };
    let cache = TokenCache::new();
    let first = sign_in(&server).await;
    let second = sign_in(&server).await;
    let kept = sign_in(&server).await;
    cache.save(&secrets, DB, 11, &kept, 0).expect("save");
    server.rotate_refresh_tokens();
    let captured = std::sync::Arc::new(Captured::default());
    // This thread's only: the test runs on one thread, and nothing here
    // starts a revoking thread.
    let logging = tracing::subscriber::set_default(Everything(captured.clone()));
    tracing::callsite::rebuild_interest_cache();
    for (account, tokens, p) in [(9, &first, None), (10, &second, Some(&no_endpoint))] {
        secrets
            .fail_next
            .store(true, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(
            cache
                .save_signed_in(&secrets, DB, account, tokens, 0, T, p, &roots, &|| false)
                .await,
            Err(OAuthError::StorageLocked)
        );
        assert_eq!(cache.cached(DB, account, 60), None, "nothing cached");
    }
    secrets
        .fail_next
        .store(true, std::sync::atomic::Ordering::SeqCst);
    cache
        .access_token(&secrets, DB, 11, &provider(&server), 10_000, &roots, T)
        .await
        .expect("refreshed, its new token kept in memory");
    drop(logging);
    assert_eq!(
        stored(&secrets.inner, 11),
        kept.refresh_token.clone(),
        "the new one wasn't written"
    );
    assert!(server.revoked().is_empty(), "nothing sent");
    let log = captured.0.lock().expect("lock").clone();
    assert_eq!(
        log.matches("dropped refresh token not revoked: no provider")
            .count(),
        1,
        "{log}"
    );
    assert_eq!(
        log.matches("dropped refresh token not revoked: no endpoint")
            .count(),
        1,
        "{log}"
    );
    for tokens in [&first, &second, &kept] {
        let refresh = tokens.refresh_token.as_deref().expect("refresh token");
        assert!(!log.contains(refresh), "the log holds a refresh token");
    }
}

/// #1827: the provider rotates R1 to R2 (and takes R1 back), but writing R2
/// fails once. The access token is still kept, and the next refresh sends
/// R2, not the dead R1, so the account isn't signed out; R2 (or what it
/// rotated to) is written then.
#[tokio::test]
async fn a_rotated_token_whose_write_failed_once_doesnt_sign_the_account_out() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    server.rotate_refresh_tokens();
    let roots = [server.root_cert_der().to_vec()];
    let p = provider(&server);
    let secrets = PutFailsOnce {
        inner: MemorySecretStore::new(),
        fail_next: std::sync::atomic::AtomicBool::new(false),
    };
    let cache = TokenCache::new();
    let tokens = sign_in(&server).await;
    let r1 = tokens.refresh_token.clone().expect("refresh token");
    cache.save(&secrets, DB, 7, &tokens, 0).expect("save");
    secrets
        .fail_next
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let first = cache
        .access_token(&secrets, DB, 7, &p, 10_000, &roots, T)
        .await;
    assert_eq!(
        first.as_ref().ok(),
        cache.cached(DB, 7, 10_000).as_ref(),
        "the refreshed access token is kept: {first:?}"
    );
    assert!(first.is_ok());
    assert_eq!(
        stored(&secrets.inner, 7),
        Some(r1.clone()),
        "R2's write failed"
    );
    // An hour on, the access token needs refreshing again.
    let second = cache
        .access_token(&secrets, DB, 7, &p, 20_000, &roots, T)
        .await;
    assert!(second.is_ok(), "still signed in: {second:?}");
    let now_stored = stored(&secrets.inner, 7).expect("a refresh token is stored");
    assert_ne!(now_stored, r1, "the dead R1 is replaced");
    assert_eq!(
        server.grants(),
        ["authorization_code", "refresh_token", "refresh_token"],
        "no refused refresh"
    );
}

/// #1827 review: R2, kept in memory after its write failed, outlives a
/// removal that failed: the account stays, and its next refresh sends R2,
/// not the dead R1, so it isn't signed out.
#[tokio::test]
async fn a_failed_removal_keeps_a_rotated_token_whose_write_failed() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    server.rotate_refresh_tokens();
    let roots = [server.root_cert_der().to_vec()];
    let p = provider(&server);
    let secrets = PutFailsOnce {
        inner: MemorySecretStore::new(),
        fail_next: std::sync::atomic::AtomicBool::new(false),
    };
    let cache = TokenCache::new();
    cache
        .save(&secrets, DB, 7, &sign_in(&server).await, 0)
        .expect("save");
    secrets
        .fail_next
        .store(true, std::sync::atomic::Ordering::SeqCst);
    cache
        .access_token(&secrets, DB, 7, &p, 10_000, &roots, T)
        .await
        .expect("refreshed, R2 kept in memory");
    // The removal starts, then fails (its secrets couldn't be deleted).
    cache.remove_account(DB, 7);
    cache.removal_failed(DB, 7);
    let next = cache
        .access_token(&secrets, DB, 7, &p, 20_000, &roots, T)
        .await;
    assert!(next.is_ok(), "still signed in: {next:?}");
    assert_eq!(
        server.grants(),
        ["authorization_code", "refresh_token", "refresh_token"],
        "no refused refresh"
    );
}

/// #1872 review: R2 is kept in memory only (#1827) when a refresh with no
/// new refresh token finishes during a removal. R2 is still good, so a
/// removal that then fails keeps it, and the account stays signed in.
#[tokio::test]
async fn a_refresh_during_a_failed_removal_keeps_the_unsaved_token() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    server.rotate_refresh_tokens();
    let roots = [server.root_cert_der().to_vec()];
    let p = provider(&server);
    let secrets = PutFailsOnce {
        inner: MemorySecretStore::new(),
        fail_next: std::sync::atomic::AtomicBool::new(false),
    };
    let fail_next_put = || {
        secrets
            .fail_next
            .store(true, std::sync::atomic::Ordering::SeqCst)
    };
    let cache = TokenCache::new();
    cache
        .save(&secrets, DB, 7, &sign_in(&server).await, 0)
        .expect("save");
    fail_next_put();
    cache
        .access_token(&secrets, DB, 7, &p, 10_000, &roots, T)
        .await
        .expect("refreshed, R2 kept in memory");
    // The next refresh sends R2 and gets no new refresh token; writing R2
    // again fails too, and the removal starts while the provider holds it.
    server.stop_rotating_refresh_tokens();
    fail_next_put();
    let hold = server.hold_next_refresh();
    let refreshing = cache.access_token(&secrets, DB, 7, &p, 20_000, &roots, T);
    let removing = async {
        hold.reached().await;
        cache.remove_account(DB, 7);
        hold.release();
    };
    let (during, ()) = tokio::join!(refreshing, removing);
    assert_eq!(during, Err(OAuthError::ReauthRequired));
    // The removal fails (its secrets couldn't be deleted).
    cache.removal_failed(DB, 7);
    let next = cache
        .access_token(&secrets, DB, 7, &p, 30_000, &roots, T)
        .await;
    assert!(next.is_ok(), "still signed in: {next:?}");
}

/// #1816 test A: the caller is cancelled once the provider has answered a
/// rotating refresh, before it read the answer. The answer is still saved:
/// the store holds the rotated token, and the next caller gets a token with
/// no second refresh (a second one would send the taken-back R1 and get
/// `invalid_grant`, signing the account out).
#[tokio::test]
async fn a_caller_cancelled_after_the_provider_answered_keeps_the_rotated_token() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    server.rotate_refresh_tokens();
    let secrets = MemorySecretStore::new();
    let cache = TokenCache::new();
    let roots = [server.root_cert_der().to_vec()];
    let tokens = sign_in(&server).await;
    let r1 = tokens.refresh_token.clone().expect("refresh token");
    cache.save(&secrets, DB, 7, &tokens, 0).expect("save");
    let p = provider(&server);
    let hold = server.hold_next_refresh();
    {
        let first = cache.access_token(&secrets, DB, 7, &p, 10_000, &roots, T);
        tokio::pin!(first);
        tokio::select! {
            _ = &mut first => panic!("the first refresh is held"),
            () = hold.reached() => {}
        }
        // The provider answers (R1 is taken back, R2 issued) while the
        // caller isn't polled: its timeout fires before it reads the answer.
        // (Not polled at all, so the test doesn't depend on timing.)
        hold.release();
        let_others_run().await;
        // `first` is dropped here, before it returned.
    }
    let next = tokio::time::timeout(
        T,
        cache.access_token(&secrets, DB, 7, &p, 10_000, &roots, T),
    )
    .await
    .expect("not held up");
    assert!(next.is_ok(), "still signed in: {next:?}");
    let kept = stored(&secrets, 7).expect("a refresh token is kept");
    assert_ne!(kept, r1, "the rotated R2 is stored");
    assert_eq!(
        server.grants(),
        ["authorization_code", "refresh_token"],
        "one refresh: the next caller took the answer, no invalid_grant"
    );
}

/// #1816 test B: a caller cancelled before its request is sent (here while
/// it waits for another caller's refresh) leaves everything as it was, and
/// a later caller refreshes normally.
#[tokio::test]
async fn a_caller_cancelled_before_its_request_changes_nothing() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    server.rotate_refresh_tokens();
    let secrets = MemorySecretStore::new();
    let cache = TokenCache::new();
    let roots = [server.root_cert_der().to_vec()];
    cache
        .save(&secrets, DB, 7, &sign_in(&server).await, 0)
        .expect("save");
    let p = provider(&server);
    let hold = server.hold_next_refresh();
    let first = cache.access_token(&secrets, DB, 7, &p, 10_000, &roots, T);
    let cancel_a_waiter = async {
        hold.reached().await;
        {
            let waiter = cache.access_token(&secrets, DB, 7, &p, 10_000, &roots, T);
            tokio::pin!(waiter);
            tokio::select! {
                _ = &mut waiter => panic!("the waiter waits for the first"),
                () = let_others_run() => {}
            }
            // Dropped here, waiting, before it sent anything.
        }
        hold.release();
    };
    let (first, ()) = tokio::join!(first, cancel_a_waiter);
    let first = first.expect("the first caller refreshes");
    let after_first = stored(&secrets, 7).expect("kept");
    assert_eq!(
        server.grants(),
        ["authorization_code", "refresh_token"],
        "the cancelled waiter sent nothing"
    );
    assert_eq!(cache.cached(DB, 7, 10_000), Some(first.clone()));
    // Much later, past the token's expiry: a normal refresh with what's stored.
    let later = cache
        .access_token(&secrets, DB, 7, &p, 100_000, &roots, T)
        .await
        .expect("a later caller refreshes");
    assert_ne!(later, first);
    assert_ne!(stored(&secrets, 7), Some(after_first), "rotated again");
    assert_eq!(
        server.grants(),
        ["authorization_code", "refresh_token", "refresh_token"]
    );
}

/// #1816: a refresh whose caller was cancelled and that then fails (here it
/// times out) frees the account: its waiters take its answer, not a hang,
/// and a caller after it asks the provider again.
#[tokio::test]
async fn a_cancelled_callers_failed_refresh_lets_the_next_caller_try() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    let secrets = MemorySecretStore::new();
    let cache = TokenCache::new();
    let roots = [server.root_cert_der().to_vec()];
    cache
        .save(&secrets, DB, 7, &sign_in(&server).await, 0)
        .expect("save");
    let p = provider(&server);
    let short = Duration::from_millis(300);
    // Never released: the provider doesn't answer this one.
    let hold = server.hold_next_refresh();
    {
        let first = cache.access_token(&secrets, DB, 7, &p, 10_000, &roots, short);
        tokio::select! {
            _ = first => panic!("the first refresh is held"),
            () = hold.reached() => {}
        }
        // `first` is dropped here, with its refresh out.
    }
    let waiter = tokio::time::timeout(
        T,
        cache.access_token(&secrets, DB, 7, &p, 10_000, &roots, short),
    )
    .await
    .expect("not held for ever");
    assert_eq!(
        waiter,
        Err(OAuthError::Network),
        "the spawned refresh's answer"
    );
    assert!(stored(&secrets, 7).is_some(), "a timeout signs nobody out");
    let next = tokio::time::timeout(
        T,
        cache.access_token(&secrets, DB, 7, &p, 10_000, &roots, T),
    )
    .await
    .expect("not held up");
    assert!(next.is_ok(), "the next caller refreshes: {next:?}");
    hold.release();
}

/// #1816 with #1508: an account removed while a cancelled caller's refresh
/// is out keeps nothing: the spawned refresh checks the removal as it saves.
#[tokio::test]
async fn a_cancelled_callers_refresh_keeps_nothing_after_removal() {
    let server = FakeTokenEndpoint::start().await.expect("server");
    server.rotate_refresh_tokens();
    let secrets = MemorySecretStore::new();
    let cache = TokenCache::new();
    let roots = [server.root_cert_der().to_vec()];
    cache
        .save(&secrets, DB, 9, &sign_in(&server).await, 0)
        .expect("save");
    let p = provider(&server);
    let hold = server.hold_next_refresh();
    {
        let first = cache.access_token(&secrets, DB, 9, &p, 10_000, &roots, T);
        tokio::select! {
            _ = first => panic!("the first refresh is held"),
            () = hold.reached() => {}
        }
        // `first` is dropped here, with its refresh out.
    }
    // What removing the account does: the tombstone, then the secrets.
    cache.remove_account(DB, 9);
    secrets
        .delete(&SecretKey::oauth_refresh_token(9))
        .expect("delete");
    hold.release();
    let next = tokio::time::timeout(
        T,
        cache.access_token(&secrets, DB, 9, &p, 10_000, &roots, T),
    )
    .await
    .expect("not held up");
    assert_eq!(next, Err(OAuthError::ReauthRequired));
    // The rest of the removal (#1881): once the row is gone it takes a token
    // a refresh left it, to revoke, and deletes the secrets once more.
    drop(cache.removal_succeeded(DB, 9, None));
    secrets
        .delete(&SecretKey::oauth_refresh_token(9))
        .expect("delete");
    assert!(secrets.keys().is_empty(), "no refresh token survives");
    assert_eq!(cache.cached(DB, 9, 10_000), None);
    assert_eq!(server.grants(), ["authorization_code", "refresh_token"]);
}

/// #1816 review: the app runs each call on a runtime of its own and drops
/// it when the call returns. A refresh whose caller was cancelled must
/// still finish and save its rotated token after that runtime is gone.
#[test]
fn a_refresh_outlives_its_callers_runtime() {
    let server_rt = tokio::runtime::Runtime::new().expect("runtime");
    let server = server_rt
        .block_on(FakeTokenEndpoint::start())
        .expect("server");
    server.rotate_refresh_tokens();
    let secrets = MemorySecretStore::new();
    let cache = TokenCache::new();
    let roots = [server.root_cert_der().to_vec()];
    let tokens = server_rt.block_on(sign_in(&server));
    let r1 = tokens.refresh_token.clone().expect("refresh token");
    cache.save(&secrets, DB, 7, &tokens, 0).expect("save");
    let p = provider(&server);
    let hold = server.hold_next_refresh();
    let call_rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    call_rt.block_on(async {
        let first = cache.access_token(&secrets, DB, 7, &p, 10_000, &roots, T);
        tokio::select! {
            _ = first => panic!("the first refresh is held"),
            () = hold.reached() => {}
        }
        // `first` is cancelled here, with its refresh out.
    });
    drop(call_rt);
    hold.release();
    let next = server_rt.block_on(async {
        tokio::time::timeout(
            T,
            cache.access_token(&secrets, DB, 7, &p, 10_000, &roots, T),
        )
        .await
    });
    assert!(matches!(next, Ok(Ok(_))), "still signed in: {next:?}");
    let kept = stored(&secrets, 7).expect("a refresh token");
    assert!(kept != r1, "the rotated token is kept");
    assert_eq!(server.grants(), ["authorization_code", "refresh_token"]);
}
