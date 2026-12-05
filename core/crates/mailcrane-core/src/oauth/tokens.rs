//! Keeping tokens: refresh tokens only in the platform's secure storage
//! (`SecretKey::oauth_refresh_token`), access tokens only in memory with
//! their expiry, refreshed 5 minutes early.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::Duration;

use super::flow::{refresh, Tokens};
use super::{OAuthError, OAuthProvider};
use crate::secrets::{Secret, SecretKey, SecretStore};

/// Refresh this long before the access token expires.
const EARLY_SECS: i64 = 5 * 60;
/// Assumed lifetime when the provider doesn't say (RFC 6749 §5.1 makes
/// `expires_in` optional): short, so it's refreshed soon.
const DEFAULT_LIFETIME_SECS: u64 = 10 * 60;

/// An access token for one request. `Debug` hides it, and it's wiped from
/// memory when dropped (#521).
#[derive(Clone, PartialEq, Eq)]
pub struct AccessToken(zeroize::Zeroizing<String>);

impl AccessToken {
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

impl std::fmt::Debug for AccessToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AccessToken(…)")
    }
}

/// Access tokens by database and account, in memory only (gone when the
/// process ends). `scope` is the database's `Store::cache_scope`: account
/// IDs start at 1 in every database, so two databases (tests running side
/// by side, profiles) must never share an entry (#434).
#[derive(Default)]
pub struct TokenCache {
    inner: Mutex<Inner>,
}

/// What the cache's one lock guards: the tokens and the accounts removed in
/// this process, so that checking for a removal and keeping a token are one
/// step (#1508).
#[derive(Default)]
struct Inner {
    tokens: HashMap<(String, i64), (AccessToken, i64)>,
    /// Accounts removed while this process runs (tombstones). Account IDs
    /// are AUTOINCREMENT and never reused (migration 0026), so one never
    /// blocks a later account. A few bytes per removed account.
    removed: HashSet<(String, i64)>,
}

impl std::fmt::Debug for TokenCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TokenCache(…)")
    }
}

impl TokenCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Keeps the result of a sign-in or refresh: the access token here, a
    /// new refresh token (if any) in `secrets`. For an account removed
    /// meanwhile ([`TokenCache::remove_account`]) nothing is kept: the
    /// refresh token just written is deleted again, and the result is
    /// `ReauthRequired` (#1508).
    pub fn save(
        &self,
        secrets: &dyn SecretStore,
        scope: &str,
        account: i64,
        tokens: &Tokens,
        now: i64,
    ) -> Result<AccessToken, OAuthError> {
        if let Some(refresh) = &tokens.refresh_token {
            secrets
                .put(
                    &SecretKey::oauth_refresh_token(account),
                    &Secret::from_string(refresh.clone()),
                )
                .map_err(|_| OAuthError::Storage)?;
        }
        let lifetime = tokens.expires_in.unwrap_or(DEFAULT_LIFETIME_SECS);
        let expires_at = now.saturating_add(i64::try_from(lifetime).unwrap_or(i64::MAX));
        let token = AccessToken(zeroize::Zeroizing::new(tokens.access_token.clone()));
        let key = (scope.to_owned(), account);
        // The secret is written first, then the removal is checked, under
        // the lock `remove_account` takes before the removal deletes the
        // secrets (#1508). Whichever of the two takes the lock second sees
        // the other's work: a removal that came first is seen here, and the
        // secret just written is deleted again; a save that came first left a
        // secret that the removal deletes after it.
        let mut inner = self.lock();
        if inner.removed.contains(&key) {
            drop(inner);
            // Only when this save wrote a token: without one, the stored
            // token is the removal's to delete, and stays if the removal
            // fails. A rotated token was written over the stored one, so
            // a removal that then fails leaves the account to sign in
            // again (#1623 review; Google doesn't rotate).
            if tokens.refresh_token.is_some()
                && secrets
                    .delete(&SecretKey::oauth_refresh_token(account))
                    .is_err()
            {
                tracing::warn!(account, "couldn't delete a removed account's token");
            }
            return Err(OAuthError::ReauthRequired);
        }
        inner.tokens.insert(key, (token.clone(), expires_at));
        Ok(token)
    }

    /// The account is being removed (#1508): from now on nothing is kept for
    /// it in this process ([`TokenCache::save`]), and its cached access token
    /// is dropped. Call it **before** deleting the account's secrets, so a
    /// refresh that finishes after the removal can't put its token back.
    /// Only this database's account (`scope`, #434).
    pub fn remove_account(&self, scope: &str, account: i64) {
        let key = (scope.to_owned(), account);
        let mut inner = self.lock();
        inner.tokens.remove(&key);
        inner.removed.insert(key);
    }

    /// Takes back [`TokenCache::remove_account`] when the removal failed and
    /// the account is still there, so its tokens are kept again.
    pub fn removal_failed(&self, scope: &str, account: i64) {
        self.lock().removed.remove(&(scope.to_owned(), account));
    }

    /// A usable access token for `account`: the cached one if it's good for
    /// more than 5 minutes, otherwise a fresh one from the refresh token in
    /// `secrets`. `ReauthRequired` if there is no refresh token or the
    /// provider no longer accepts it (the stored one is then deleted), or the
    /// account was removed while the refresh was out ([`TokenCache::save`]).
    #[allow(clippy::too_many_arguments)]
    pub async fn access_token(
        &self,
        secrets: &dyn SecretStore,
        scope: &str,
        account: i64,
        provider: &OAuthProvider,
        now: i64,
        extra_roots: &[Vec<u8>],
        timeout: Duration,
    ) -> Result<AccessToken, OAuthError> {
        if let Some((token, expires_at)) = self.lock().tokens.get(&(scope.to_owned(), account)) {
            if expires_at.saturating_sub(EARLY_SECS) > now {
                return Ok(token.clone());
            }
        }
        let stored = secrets
            .get(&SecretKey::oauth_refresh_token(account))
            .map_err(|_| OAuthError::Storage)?
            .ok_or(OAuthError::ReauthRequired)?;
        let refresh_token = std::str::from_utf8(stored.expose())
            .map_err(|_| OAuthError::ReauthRequired)?
            .to_owned();
        match refresh(provider, &refresh_token, extra_roots, timeout).await {
            Ok(tokens) => self.save(secrets, scope, account, &tokens, now),
            Err(OAuthError::ReauthRequired) => {
                self.forget(scope, account);
                let _ = secrets.delete(&SecretKey::oauth_refresh_token(account));
                Err(OAuthError::ReauthRequired)
            }
            Err(e) => Err(e),
        }
    }

    /// The cached access token for `account` if it hasn't expired, without
    /// refreshing: for the synchronous paths that build a login once
    /// [`TokenCache::access_token`] has run.
    pub fn cached(&self, scope: &str, account: i64, now: i64) -> Option<AccessToken> {
        self.lock()
            .tokens
            .get(&(scope.to_owned(), account))
            .filter(|(_, expires_at)| *expires_at > now)
            .map(|(token, _)| token.clone())
    }

    /// Drops the cached access token (after the server rejected it, or the
    /// account was removed).
    pub fn forget(&self, scope: &str, account: i64) {
        self.lock().tokens.remove(&(scope.to_owned(), account));
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }
}
