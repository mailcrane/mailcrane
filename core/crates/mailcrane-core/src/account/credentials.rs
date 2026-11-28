//! How an account signs in, for every connection: the password from
//! secure storage, or for an OAuth account (M3-02) an access token from the
//! refresh token in secure storage.
//!
//! Building a login is synchronous; call [`refresh_if_needed`] first on an
//! async path, so an OAuth account has a fresh token in the cache.

use std::time::Duration;

use mailcrane_store::{AccountId, Store};

use crate::oauth::{providers, token_cache, AccessToken, OAuthError, OAuthProvider};
use crate::secrets::{SecretKey, SecretStore};

/// What to sign in with. `Debug` never shows the password or token, and
/// both are wiped from memory when dropped (#521).
#[derive(Clone, PartialEq, Eq)]
pub enum Credential {
    Password(zeroize::Zeroizing<String>),
    OAuth(AccessToken),
}

impl std::fmt::Debug for Credential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Password(_) => "Credential::Password(…)",
            Self::OAuth(_) => "Credential::OAuth(…)",
        })
    }
}

/// Why there's nothing to sign in with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CredentialError {
    /// No password stored, or the account isn't there.
    #[error("no credentials")]
    Missing,
    /// The store or secure storage failed.
    #[error("storage error")]
    Storage,
    /// An OAuth account whose refresh token no longer works, or that has
    /// no fresh access token: the user must sign in again.
    #[error("sign in again")]
    ReauthRequired,
    /// The provider refused the refresh for another reason than
    /// `invalid_grant` (a bad answer, `invalid_client`, an unknown
    /// provider…): the refresh token is kept, but retrying won't help, so
    /// it's permanent, not a connection problem (#740 review).
    #[error("refresh refused")]
    Refused,
}

/// The accounts (by database scope) whose last refresh the provider refused
/// ([`CredentialError::Refused`]): a later "no access token" is then
/// permanent, not "offline" (#740 review). Cleared by a refresh that works or
/// ends in sign in again.
static REFUSED: std::sync::Mutex<Vec<(String, i64)>> = std::sync::Mutex::new(Vec::new());

fn note_refused(scope: &str, account: AccountId, refused: bool) {
    let mut set = REFUSED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    set.retain(|(s, a)| !(s == scope && *a == account.0));
    if refused {
        set.push((scope.to_owned(), account.0));
    }
}

/// Whether the account's last token refresh was refused by the provider (not
/// `invalid_grant`, and not merely unreachable).
pub fn refresh_refused(store: &Store, account: AccountId) -> bool {
    REFUSED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .any(|(s, a)| s == store.cache_scope() && *a == account.0)
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}

/// The account's credential: its password, or its cached OAuth access token
/// (`ReauthRequired` if there is none; run [`refresh_if_needed`] first).
pub fn credential(
    store: &Store,
    secrets: &dyn SecretStore,
    account: AccountId,
) -> Result<Credential, CredentialError> {
    let provider = store
        .oauth_provider(account)
        .map_err(|_| CredentialError::Storage)?;
    if provider.is_some() {
        return token_cache()
            .cached(store.cache_scope(), account.0, now())
            .map(Credential::OAuth)
            .ok_or(CredentialError::ReauthRequired);
    }
    let password = secrets
        .get(&SecretKey::account_password(account.0))
        .map_err(|_| CredentialError::Storage)?
        .ok_or(CredentialError::Missing)?;
    let password = std::str::from_utf8(password.expose()).map_err(|_| CredentialError::Missing)?;
    Ok(Credential::Password(zeroize::Zeroizing::new(
        password.to_owned(),
    )))
}

/// Whether the account must sign in again (#663): it signs in with OAuth and
/// no refresh token is left, because none was kept or the provider refused
/// it and it was deleted ([`TokenCache::access_token`]). A password account
/// never does. Merely having no cached access token (offline at start, say)
/// is not this.
pub fn needs_sign_in(
    store: &Store,
    secrets: &dyn SecretStore,
    account: AccountId,
) -> Result<bool, CredentialError> {
    if store
        .oauth_provider(account)
        .map_err(|_| CredentialError::Storage)?
        .is_none()
    {
        return Ok(false);
    }
    Ok(secrets
        .get(&SecretKey::oauth_refresh_token(account.0))
        .map_err(|_| CredentialError::Storage)?
        .is_none())
}

/// The OAuth provider the account signs in with, or `None` for a password.
/// `ReauthRequired` for a provider Mailcrane no longer knows.
pub fn oauth_provider_of(
    store: &Store,
    account: AccountId,
) -> Result<Option<OAuthProvider>, CredentialError> {
    match store
        .oauth_provider(account)
        .map_err(|_| CredentialError::Storage)?
    {
        None => Ok(None),
        Some(id) => providers::by_id(&id)
            .map(Some)
            .ok_or(CredentialError::ReauthRequired),
    }
}

/// For an OAuth account, makes sure the cache holds an access token good
/// for at least 5 more minutes, refreshing it with the stored refresh token
/// if needed. Does nothing for a password account.
pub async fn refresh_if_needed(
    store: &Store,
    secrets: &dyn SecretStore,
    account: AccountId,
    extra_roots: &[Vec<u8>],
    timeout: Duration,
) -> Result<(), CredentialError> {
    let Some(provider) = oauth_provider_of(store, account)? else {
        return Ok(());
    };
    refresh_token(
        secrets,
        store.cache_scope(),
        account,
        &provider,
        extra_roots,
        timeout,
    )
    .await
}

/// [`refresh_if_needed`] once the provider is known, without the store, so
/// a future that must be `Send` can await it. `scope` is the store's
/// `cache_scope` (or `Store::scope_of` its path).
pub async fn refresh_token(
    secrets: &dyn SecretStore,
    scope: &str,
    account: AccountId,
    provider: &OAuthProvider,
    extra_roots: &[Vec<u8>],
    timeout: Duration,
) -> Result<(), CredentialError> {
    let result = token_cache()
        .access_token(
            secrets,
            scope,
            account.0,
            provider,
            now(),
            extra_roots,
            timeout,
        )
        .await
        .map(|_| ())
        .map_err(|e| match e {
            OAuthError::Storage => CredentialError::Storage,
            // Couldn't reach the provider now, or it answered with something
            // that isn't a token reply (an outage): a cached token may still
            // work, and the connection will say if not. Only a clear refusal
            // is permanent (#740 review).
            OAuthError::Network | OAuthError::Tls | OAuthError::Malformed => {
                CredentialError::Missing
            }
            // `invalid_grant` (the refresh token is deleted) or none at all.
            OAuthError::ReauthRequired => CredentialError::ReauthRequired,
            _ => CredentialError::Refused,
        });
    match &result {
        Ok(()) | Err(CredentialError::ReauthRequired) => note_refused(scope, account, false),
        Err(CredentialError::Refused) => note_refused(scope, account, true),
        // Nothing learnt about the provider's answer.
        Err(CredentialError::Missing | CredentialError::Storage) => {}
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #521: the password never shows in `Debug` output.
    #[test]
    fn a_credential_never_shows_its_password_in_debug() {
        let credential = Credential::Password(zeroize::Zeroizing::new("hunter2-example".into()));
        let shown = format!("{credential:?}");
        assert_eq!(shown, "Credential::Password(…)");
        assert!(!shown.contains("hunter2"));
    }
}
