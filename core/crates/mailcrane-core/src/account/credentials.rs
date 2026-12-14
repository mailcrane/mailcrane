//! How an account signs in, for every connection: the password from
//! secure storage, or for an OAuth account (M3-02) an access token from the
//! refresh token in secure storage.
//!
//! Building a login is synchronous; call [`refresh_if_needed`] first on an
//! async path, so an OAuth account has a fresh token in the cache.

use std::time::Duration;

use mailcrane_store::{AccountId, Store};

use crate::oauth::{providers, token_cache, AccessToken, OAuthError, OAuthProvider};
use crate::secrets::{SecretError, SecretKey, SecretStore};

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
    /// Secure storage can't be read just now ([`SecretError::Unavailable`],
    /// e.g. the device is locked before its first unlock): it passes by
    /// itself, so callers treat it as temporary, never as a missing or
    /// refused credential (#1601).
    #[error("secure storage is unavailable")]
    Unavailable,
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

/// A secret-store read failure: `Unavailable` stays temporary (#1601);
/// anything else (`Invalidated`, `Other`) is a storage failure.
fn secret_error(error: SecretError) -> CredentialError {
    match error {
        SecretError::Unavailable => CredentialError::Unavailable,
        SecretError::Invalidated | SecretError::Other { .. } => CredentialError::Storage,
    }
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
        .map_err(secret_error)?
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
        .map_err(secret_error)?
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
    refresh_with_provider(store, secrets, account, &provider, extra_roots, timeout).await
}

/// [`refresh_if_needed`] once the provider is known.
async fn refresh_with_provider(
    store: &Store,
    secrets: &dyn SecretStore,
    account: AccountId,
    provider: &OAuthProvider,
    extra_roots: &[Vec<u8>],
    timeout: Duration,
) -> Result<(), CredentialError> {
    let result = refresh_token_then(
        secrets,
        store.cache_scope(),
        account,
        provider,
        extra_roots,
        timeout,
        removed_check(store, account),
    )
    .await;
    if forget_if_removed(store, secrets, account) {
        return Err(CredentialError::ReauthRequired);
    }
    result
}

/// After a refresh: if the account was removed while it was out (#1416),
/// deletes the refresh token it may have written and forgets its access
/// token, and says so. `TokenCache::save` already keeps nothing for an
/// account removed in this process (#1508); this also covers a row deleted
/// some other way. A read error changes nothing.
pub fn forget_if_removed(store: &Store, secrets: &dyn SecretStore, account: AccountId) -> bool {
    if !matches!(store.oauth_provider(account), Ok(None)) {
        return false;
    }
    if secrets
        .delete(&SecretKey::oauth_refresh_token(account.0))
        .is_err()
    {
        tracing::warn!(
            account = account.0,
            "couldn't delete a removed account's token"
        );
    }
    token_cache().forget(store.cache_scope(), account.0);
    true
}

/// [`forget_if_removed`], for a refresh that saves after its caller is
/// cancelled (#1816 review): see [`removed_check_at`]. An in-memory store
/// (tests) has no path to open again, so no check.
fn removed_check(store: &Store, account: AccountId) -> Option<crate::oauth::AfterSave> {
    removed_check_at(store.path()?, account)
}

/// [`forget_if_removed`] on the database at `db_path`, opened again on the
/// refresh's thread after its save (#1816 review). The path is made
/// absolute now, so a later change of working directory can't point it
/// elsewhere, and only a database file that is there is opened: a missing
/// one (moved, deleted) is never created empty, where every account would
/// look removed. One that isn't there or doesn't open changes nothing, as a
/// read error does.
pub fn removed_check_at(db_path: &str, account: AccountId) -> Option<crate::oauth::AfterSave> {
    let path = std::path::absolute(db_path).ok()?;
    Some(Box::new(move |secrets: &dyn SecretStore| {
        path.is_file()
            && Store::open(&path).is_ok_and(|store| forget_if_removed(&store, secrets, account))
    }))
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
    refresh_token_then(
        secrets,
        scope,
        account,
        provider,
        extra_roots,
        timeout,
        None,
    )
    .await
}

/// [`refresh_token`], with a check a refresh that outlives its caller runs
/// after its save ([`crate::oauth::AfterSave`]), such as
/// [`removed_check_at`]: the caller's own check after the await never runs
/// once it is cancelled.
pub async fn refresh_token_then(
    secrets: &dyn SecretStore,
    scope: &str,
    account: AccountId,
    provider: &OAuthProvider,
    extra_roots: &[Vec<u8>],
    timeout: Duration,
    after_save: Option<crate::oauth::AfterSave>,
) -> Result<(), CredentialError> {
    let result = token_cache()
        .access_token_then(
            secrets,
            scope,
            account.0,
            provider,
            now(),
            extra_roots,
            timeout,
            after_save,
        )
        .await
        .map(|_| ())
        .map_err(|e| match e {
            OAuthError::Storage => CredentialError::Storage,
            // Locked for now (#1601): temporary, never a refusal.
            OAuthError::StorageLocked => CredentialError::Unavailable,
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
        Err(CredentialError::Missing | CredentialError::Storage | CredentialError::Unavailable) => {
        }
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

    /// #1416: a refresh that finishes after the account's row is gone (with a rotated refresh token in its answer)
    /// leaves no refresh token and no cached access token, even with no tombstone (a row deleted some other way).
    #[tokio::test]
    async fn a_refresh_that_finishes_after_the_row_is_gone_keeps_nothing() {
        row_gone_while_refreshing(false).await;
    }

    /// #1816 review: the same when the caller is cancelled while its refresh
    /// is out: the refresh, which still saves on a thread of its own, runs
    /// the check its caller can't.
    #[tokio::test]
    async fn a_cancelled_callers_refresh_keeps_nothing_once_the_row_is_gone() {
        row_gone_while_refreshing(true).await;
    }

    /// The account's row is deleted with no tombstone while a refresh with
    /// a rotated token is out; `cancel` drops the caller as it waits, with a
    /// secret store that shares itself, so the refresh runs on its thread.
    async fn row_gone_while_refreshing(cancel: bool) {
        use crate::secrets::{Secret, SecretError};
        use mailcrane_store::{NewAccount, Security};
        use mailcrane_testkit::FakeTokenEndpoint;
        use std::collections::HashMap;
        use std::sync::Mutex;
        const T: Duration = Duration::from_secs(60);
        /// This crate's own trait: the testkit's store implements the testkit's copy of it.
        /// Shared with its handles; `share` says whether it gives them out.
        #[derive(Default)]
        struct MemorySecretStore(std::sync::Arc<Mutex<HashMap<String, Vec<u8>>>>, bool);
        impl MemorySecretStore {
            fn keys(&self) -> Vec<String> {
                self.0.lock().expect("lock").keys().cloned().collect()
            }
        }
        impl SecretStore for MemorySecretStore {
            // Shared only when asked: otherwise work runs in the caller (#1816).
            fn shared(&self) -> Option<std::sync::Arc<dyn SecretStore>> {
                self.1
                    .then(|| std::sync::Arc::new(Self(self.0.clone(), true)) as _)
            }
            fn put(&self, key: &SecretKey, value: &Secret) -> Result<(), SecretError> {
                self.0
                    .lock()
                    .expect("lock")
                    .insert(key.as_str().to_owned(), value.expose().to_vec());
                Ok(())
            }
            fn get(&self, key: &SecretKey) -> Result<Option<Secret>, SecretError> {
                Ok(self
                    .0
                    .lock()
                    .expect("lock")
                    .get(key.as_str())
                    .map(|v| Secret::new(v.clone())))
            }
            fn delete(&self, key: &SecretKey) -> Result<(), SecretError> {
                self.0.lock().expect("lock").remove(key.as_str());
                Ok(())
            }
        }
        let server = FakeTokenEndpoint::start().await.expect("server");
        server.rotate_refresh_tokens();
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("mail.db").to_string_lossy().into_owned();
        let store = Store::open(&path).expect("store");
        let account = store
            .insert_account(&NewAccount {
                display_name: "Ann".into(),
                email: "ann@example.org".into(),
                imap_host: "imap.example.org".into(),
                imap_port: 993,
                imap_security: Security::Tls,
                smtp_host: "smtp.example.org".into(),
                smtp_port: 465,
                smtp_security: Security::Tls,
                username: "ann@example.org".into(),
            })
            .expect("account");
        assert!(store
            .set_oauth_provider(account, Some("google"))
            .expect("oauth"));
        let provider = OAuthProvider {
            id: "test".into(),
            authorization_endpoint: url::Url::parse("https://auth.example.org/authorize")
                .expect("url"),
            token_endpoint: url::Url::parse(&server.token_url()).expect("url"),
            client_id: "client-1".into(),
            scopes: vec!["mail".into()],
            redirect_uri: "app.mailcrane:/oauth2redirect".into(),
            extra_auth_params: vec![],
            revocation_endpoint: None,
        };
        let roots = [server.root_cert_der().to_vec()];
        // Signed in: a refresh token, no access token cached yet.
        let (request, pending) = crate::oauth::begin(&provider, None).expect("begin");
        let challenge = request
            .url
            .query_pairs()
            .find(|(k, _)| k == "code_challenge")
            .map(|(_, v)| v.into_owned())
            .expect("challenge");
        let code = server.authorize(&challenge, "app.mailcrane:/oauth2redirect", "client-1");
        let redirect = format!(
            "app.mailcrane:/oauth2redirect?code={code}&state={}",
            request.state
        );
        let tokens = crate::oauth::complete(&pending, &redirect, &roots, T)
            .await
            .expect("tokens");
        let secrets = MemorySecretStore(std::sync::Arc::default(), cancel);
        secrets
            .put(
                &SecretKey::oauth_refresh_token(account.0),
                &Secret::from_string(tokens.refresh_token.clone().expect("refresh")),
            )
            .expect("put");

        let hold = server.hold_next_refresh();
        // The row goes (and the stored secret with it) while the refresh is out.
        let remove = || {
            secrets
                .delete(&SecretKey::oauth_refresh_token(account.0))
                .expect("delete");
            Store::open(&path)
                .expect("store")
                .delete_account(account)
                .expect("removed");
        };
        let result = if cancel {
            {
                let refreshing =
                    refresh_with_provider(&store, &secrets, account, &provider, &roots, T);
                tokio::select! {
                    _ = refreshing => panic!("the refresh is held"),
                    () = hold.reached() => {}
                }
                // `refreshing` is dropped here, with its refresh out.
            }
            remove();
            hold.release();
            // The next caller waits for that refresh's flight: once it
            // is free, the refresh saved and checked.
            tokio::time::timeout(
                T,
                refresh_token(&secrets, store.cache_scope(), account, &provider, &roots, T),
            )
            .await
            .expect("not held up")
        } else {
            let refreshing = refresh_with_provider(&store, &secrets, account, &provider, &roots, T);
            let removing = async {
                hold.reached().await;
                remove();
                hold.release();
            };
            tokio::join!(refreshing, removing).0
        };
        assert_eq!(result, Err(CredentialError::ReauthRequired));
        assert!(secrets.keys().is_empty(), "no refresh token survives");
        assert_eq!(
            token_cache().cached(store.cache_scope(), account.0, now()),
            None
        );
    }
}
