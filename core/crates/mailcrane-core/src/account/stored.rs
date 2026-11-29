//! Logging in to a stored account and refreshing its folder list (#520).
//!
//! Platform-neutral: every app (Android through the FFI, a desktop app in
//! Rust) uses these instead of its own copy. Secrets come in through the
//! app's [`SecretStore`]; nothing here calls a platform API.

use std::time::Duration;

use mailcrane_imap::{save_folder_list, ImapAuth, ImapConfig, ImapSecurity, Secret, Session};
use mailcrane_store::{AccountId, FolderId, FolderRole, Security, Store, StoreError};

use crate::account::credentials::{
    credential, needs_sign_in, refresh_if_needed, refresh_refused, Credential, CredentialError,
};
use crate::events::{CoreEvent, EventListener, SyncErrorKind};
use crate::secrets::SecretStore;
use crate::sync::{log_failure, ImapLogin, SyncError};
use mailcrane_store::{SignInMethod, SignInScope};

/// How long refreshing an OAuth access token may take (M3-02).
pub const OAUTH_TIMEOUT: Duration = Duration::from_secs(20);

/// The account's IMAP server and credentials, from the store and
/// `secrets`. Doesn't refresh an OAuth token: [`connect`] does that first,
/// and callers outside an async runtime call [`refresh_if_needed`]
/// themselves. Never for a local-only account (#289): an unreadable
/// local-only marker is a storage failure, so nothing connects either way.
/// `extra_root_cert` is for tests only.
pub fn imap_login(
    store: &Store,
    secrets: &dyn SecretStore,
    account: AccountId,
    extra_root_cert: Option<&[u8]>,
) -> Result<ImapLogin, SyncErrorKind> {
    let row = remote_account(store, account)?;
    let auth = match credential(store, secrets, account) {
        // Moved, not copied: the emptied original is wiped on drop (#521).
        Ok(Credential::Password(mut p)) => ImapAuth::Password(Secret::new(std::mem::take(&mut *p))),
        Ok(Credential::OAuth(token)) => ImapAuth::XOAuth2(Secret::new(token.as_str())),
        Err(CredentialError::Storage) => return Err(SyncErrorKind::Storage),
        // An OAuth account with no access token: sign in again only if its
        // refresh token is gone (#663); otherwise it just couldn't be
        // refreshed (offline), so the network is to blame.
        Err(CredentialError::ReauthRequired) => {
            return Err(match needs_sign_in(store, secrets, account) {
                Ok(true) => SyncErrorKind::SignInAgain,
                // Refused by the provider: permanent (#740 review).
                Ok(false) if refresh_refused(store, account) => SyncErrorKind::Auth,
                Ok(false) => SyncErrorKind::Network,
                Err(_) => SyncErrorKind::Storage,
            });
        }
        Err(CredentialError::Missing | CredentialError::Refused) => {
            return Err(SyncErrorKind::Auth)
        }
    };
    let security = match row.details.imap_security {
        Security::Tls => ImapSecurity::ImplicitTls,
        Security::Starttls => ImapSecurity::StartTls,
    };
    let mut config = ImapConfig::new(row.details.imap_host, row.details.imap_port, security);
    if let Some(der) = extra_root_cert {
        config = config.with_extra_root_cert(der.to_vec());
    }
    Ok(ImapLogin {
        config,
        username: row.details.username,
        auth,
    })
}

/// The account's row, if it exists and is not local-only (#289): `NotFound`
/// otherwise, and `Storage` if the store (or the local-only marker) can't
/// be read. Checked before any secret is read or connection made.
pub fn remote_account(
    store: &Store,
    account: AccountId,
) -> Result<mailcrane_store::Account, SyncErrorKind> {
    let row = store
        .get_account(account)
        .map_err(|_| SyncErrorKind::Storage)?
        .ok_or(SyncErrorKind::NotFound)?;
    if store
        .is_local_account(account)
        .map_err(|_| SyncErrorKind::Storage)?
    {
        return Err(SyncErrorKind::NotFound);
    }
    Ok(row)
}

/// Logs in to the account's IMAP server. A missing or local-only account is
/// refused first, before any secret is read (#289). An account the server
/// signed out isn't tried again until it signs in again (#766): many servers
/// lock an account after a few failed logins. An OAuth account (M3-02) then
/// gets a fresh access token; if the token server can't be reached, the
/// cached token is tried. A rejection of the credentials is recorded.
pub async fn connect(
    store: &Store,
    secrets: &dyn SecretStore,
    account: AccountId,
    extra_root_cert: Option<&[u8]>,
) -> Result<Session, SyncErrorKind> {
    remote_account(store, account)?;
    if store
        .needs_sign_in_for(account, SignInScope::Receiving)
        .map_err(|_| SyncErrorKind::Storage)?
    {
        return Err(SyncErrorKind::SignInAgain);
    }
    let result = log_in(store, secrets, account, extra_root_cert).await;
    if matches!(result, Err(SyncErrorKind::SignInAgain)) {
        record_sign_out(store, account, SignInScope::Receiving);
    }
    result
}

/// Records that the server signed `account` out for `scope` (#766). Best
/// effort: the error is reported either way.
pub fn record_sign_out(store: &Store, account: AccountId, scope: SignInScope) {
    let method = match store.oauth_provider(account) {
        Ok(Some(_)) => SignInMethod::OAuth,
        _ => SignInMethod::Password,
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0);
    if store
        .set_sign_in_needed(account, scope, method, now)
        .is_err()
    {
        tracing::warn!(account = account.0, "couldn't record the sign-out");
    }
}

/// [`connect`]'s login, once the account may be tried.
async fn log_in(
    store: &Store,
    secrets: &dyn SecretStore,
    account: AccountId,
    extra_root_cert: Option<&[u8]>,
) -> Result<Session, SyncErrorKind> {
    match refresh_if_needed(store, secrets, account, &[], OAUTH_TIMEOUT).await {
        // The provider refused the refresh token (and it was deleted): no
        // login is tried, and the app asks the user to sign in again (#663).
        // Sign in again only if the refresh token is really gone (#740
        // review): an unknown provider, say, is a permanent login error.
        Err(CredentialError::ReauthRequired) => {
            return Err(match needs_sign_in(store, secrets, account) {
                Ok(true) => SyncErrorKind::SignInAgain,
                Ok(false) => SyncErrorKind::Auth,
                Err(_) => SyncErrorKind::Storage,
            })
        }
        // The provider refused the refresh (not invalid_grant): permanent,
        // so live updates stop instead of retrying (#740 review).
        Err(CredentialError::Refused) => return Err(SyncErrorKind::Auth),
        Err(CredentialError::Storage) => return Err(SyncErrorKind::Storage),
        // Not reachable now: try the cached token.
        Err(CredentialError::Missing) | Ok(()) => {}
    }
    let login = imap_login(store, secrets, account, extra_root_cert)?;
    Session::connect_auth(&login.config, &login.username, &login.auth)
        .await
        .map_err(|e| {
            let e = SyncError::from(e);
            log_failure("connect", &e, None);
            e.kind()
        })
}

/// Lists the account's folders on `session` and saves them, keeping each
/// folder's sync state. Sends `FolderChanged` for each folder gone from the
/// server (#323), so the apps re-read the list and leave it if it was open.
/// On failure the saved folders are unchanged. The caller logs out, and
/// finds the inbox with [`inbox_of`].
pub async fn refresh_folders(
    store: &Store,
    session: &mut Session,
    account: AccountId,
    listener: &dyn EventListener,
) -> Result<(), SyncError> {
    let listed = session.list_folders().await;
    let command = session.last_command();
    let folders = listed.map_err(|e| {
        let e = SyncError::from(e);
        log_failure("list folders", &e, command);
        e
    })?;
    let saved = save_folder_list(store, account, &folders).map_err(|e| {
        let e = SyncError::from(e);
        log_failure("save folders", &e, None);
        e
    })?;
    for folder in saved.removed {
        listener.on_event(CoreEvent::FolderChanged { folder_id: folder });
    }
    Ok(())
}

/// The account's inbox: the folder with the inbox role, otherwise the one
/// named `INBOX` in any case (RFC 9051 §5.1).
pub fn inbox_of(store: &Store, account: AccountId) -> Result<Option<FolderId>, StoreError> {
    let folders = store.list_folders(account)?;
    let by_role = folders
        .iter()
        .find(|f| f.details.role == Some(FolderRole::Inbox));
    let by_name = || {
        folders
            .iter()
            .find(|f| f.details.remote_name.eq_ignore_ascii_case("INBOX"))
    };
    Ok(by_role.or_else(by_name).map(|f| f.id))
}

#[cfg(test)]
#[path = "stored_tests.rs"]
mod tests;
