//! Logging in to a stored account and refreshing its folder list (#520).
//!
//! Platform-neutral: every app (Android through the FFI, a desktop app in
//! Rust) uses these instead of its own copy. Secrets come in through the
//! app's [`SecretStore`]; nothing here calls a platform API.

use std::time::Duration;

use mailcrane_imap::{
    save_folder_list, FolderList, ImapAuth, ImapConfig, ImapError, ImapSecurity, Secret, Session,
};
use mailcrane_store::{AccountId, FolderId, Security, Store, StoreError};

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
    // Signed out (#766): no login at all, whichever path asks (#867 review).
    if store
        .needs_sign_in_for(account, SignInScope::Receiving)
        .map_err(|_| SyncErrorKind::Storage)?
    {
        return Err(SyncErrorKind::SignInAgain);
    }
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

/// Saves a new password for password account `account` once it logs in to
/// the account's own stored servers, then lets every scope log in again
/// (#766, #867 review). The server and username are the stored ones; only the
/// password changes. Refused like setup refuses (wrong password, server
/// unreachable), keeping the old secret.
pub async fn update_password(
    store: &Store,
    secrets: &dyn SecretStore,
    account: AccountId,
    password: &crate::secrets::Secret,
    options: &crate::account::setup::SetupOptions,
) -> Result<(), crate::account::setup::AddAccountError> {
    use crate::account::setup::{self as setup, AddAccountError};
    if store
        .oauth_provider(account)
        .map_err(|_| AddAccountError::SaveFailed)?
        .is_some()
    {
        // An OAuth account signs in again through its provider.
        return Err(AddAccountError::SaveFailed);
    }
    let d = store
        .get_account(account)
        .map_err(|_| AddAccountError::SaveFailed)?
        .ok_or(AddAccountError::SaveFailed)?
        .details;
    let protocol = store
        .account_protocol(account)
        .map_err(|_| AddAccountError::SaveFailed)?
        .ok_or(AddAccountError::SaveFailed)?;
    // A JMAP account has no IMAP or SMTP server: its new password is checked
    // against its saved session URL instead (#766 part 3).
    if let mailcrane_store::Protocol::Jmap { session_url } = protocol {
        let config = crate::account::jmap::JmapAccountConfig {
            email: d.email,
            // Only the login is checked: a name stored before setup refused
            // bidi overrides (#1775) mustn't stop a new password.
            display_name: String::new(),
            server: session_url,
            username: d.username,
        };
        let jmap_options = crate::account::jmap::JmapSetupOptions {
            timeout: options.timeout,
            extra_roots: options.extra_root_certs.clone(),
        };
        crate::account::jmap::check_jmap_account(&config, password, &jmap_options).await?;
        return keep_new_password(store, secrets, account, password);
    }
    let security = |s: mailcrane_store::Security| match s {
        mailcrane_store::Security::Tls => setup::Security::Tls,
        mailcrane_store::Security::Starttls => setup::Security::StartTls,
    };
    let config = setup::ManualAccountConfig {
        email: d.email,
        // As above: the login is checked, not the stored name (#1775).
        display_name: String::new(),
        imap: setup::ServerConfig {
            host: d.imap_host,
            port: u32::from(d.imap_port),
            security: security(d.imap_security),
        },
        smtp: setup::ServerConfig {
            host: d.smtp_host,
            port: u32::from(d.smtp_port),
            security: security(d.smtp_security),
        },
        username: d.username,
    };
    setup::check_account(&config, password, options).await?;
    keep_new_password(store, secrets, account, password)
}

/// Saves the checked password and lets every scope log in again.
fn keep_new_password(
    store: &Store,
    secrets: &dyn SecretStore,
    account: AccountId,
    password: &crate::secrets::Secret,
) -> Result<(), crate::account::setup::AddAccountError> {
    use crate::account::setup::AddAccountError;
    let still_there = || matches!(store.get_account(account), Ok(Some(_)));
    // Removed during the check (as #740 guards signing in again, #1416):
    // keep nothing, or the password outlives the account (IDs are never
    // reused). A read error counts as removed.
    if !still_there() {
        return Err(AddAccountError::SaveFailed);
    }
    let key = crate::secrets::SecretKey::account_password(account.0);
    secrets
        .put(&key, password)
        .map_err(|_| AddAccountError::SaveFailed)?;
    // Removed while the password was written (the removal deletes the
    // secrets before the row, so it may have missed this one): delete it
    // again. The removal's second pass covers the other order (#1416).
    if !still_there() {
        if secrets.delete(&key).is_err() {
            tracing::warn!(
                account = account.0,
                "couldn't delete a removed account's password"
            );
        }
        return Err(AddAccountError::SaveFailed);
    }
    store
        .clear_sign_in_needed(account)
        .map_err(|_| AddAccountError::SaveFailed)?;
    note_bare_rejection(store.cache_scope(), account, None);
    Ok(())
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
        // Removed while the refresh was out (#1508, #1416): gone, as before
        // the login (#1452), not an authentication failure.
        Err(CredentialError::ReauthRequired) if matches!(store.get_account(account), Ok(None)) => {
            return Err(SyncErrorKind::NotFound)
        }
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
    match Session::connect_auth(&login.config, &login.username, &login.auth).await {
        Ok(session) => {
            note_bare_rejection(store.cache_scope(), account, None);
            Ok(session)
        }
        Err(e) => {
            let bare = matches!(e, mailcrane_imap::ImapError::AuthRejected);
            let e = SyncError::from(e);
            log_failure("connect", &e, None);
            if bare && note_bare_rejection(store.cache_scope(), account, Some(unix_now())) {
                return Err(SyncErrorKind::SignInAgain);
            }
            Err(e.kind())
        }
    }
}

/// How far apart two bare `NO`s to a login must be before they count as the
/// server rejecting the credentials (#766): one alone, or two in a quick
/// retry, may be a hiccup.
const BARE_REJECTIONS_APART_SECS: i64 = 120;

/// The longest a run of bare `NO`s lasts: a second one later than this after
/// the first starts a new run instead (#867 review: a NO at night and
/// another in the morning prove nothing).
const BARE_REJECTIONS_WITHIN_SECS: i64 = 30 * 60;

/// The first of a run of bare `NO`s to a login, per database and account,
/// with no successful login since. Kept in memory: after a restart the run
/// starts again, which only delays the sign-out.
static BARE_REJECTIONS: std::sync::Mutex<Vec<(String, i64, i64)>> =
    std::sync::Mutex::new(Vec::new());

/// Notes a bare `NO` at `now` (or, with `None`, a login that worked).
/// Returns whether it is the second of a run, at least
/// [`BARE_REJECTIONS_APART_SECS`] after the first: then it counts as a
/// rejection of the credentials and the run starts over.
fn note_bare_rejection(scope: &str, account: AccountId, now: Option<i64>) -> bool {
    let mut runs = BARE_REJECTIONS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    bare_rejection_in(&mut runs, scope, account, now)
}

/// [`note_bare_rejection`] on `runs`, for tests.
fn bare_rejection_in(
    runs: &mut Vec<(String, i64, i64)>,
    scope: &str,
    account: AccountId,
    now: Option<i64>,
) -> bool {
    let at = runs
        .iter()
        .position(|(s, a, _)| s == scope && *a == account.0);
    match (now, at) {
        (None, Some(i)) => {
            runs.swap_remove(i);
            false
        }
        (None, None) => false,
        (Some(now), None) => {
            runs.push((scope.to_owned(), account.0, now));
            false
        }
        (Some(now), Some(i)) => {
            let first = runs.get(i).map_or(now, |r| r.2);
            let apart = now.saturating_sub(first);
            if apart > BARE_REJECTIONS_WITHIN_SECS {
                // Too long ago: this one starts a new run.
                if let Some(run) = runs.get_mut(i) {
                    run.2 = now;
                }
                false
            } else if apart >= BARE_REJECTIONS_APART_SECS {
                runs.swap_remove(i);
                true
            } else {
                false
            }
        }
    }
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod bare_tests {
    use super::*;

    #[test]
    fn two_bare_rejections_two_minutes_apart_count_and_a_login_resets_them() {
        // #766: one bare NO, or two in a quick retry, prove nothing; two at least 2 minutes apart
        // with no login between do.
        let mut runs = Vec::new();
        let a = AccountId(1);
        assert!(!bare_rejection_in(&mut runs, "db", a, Some(1_000)));
        assert!(
            !bare_rejection_in(&mut runs, "db", a, Some(1_060)),
            "too soon"
        );
        assert!(
            bare_rejection_in(&mut runs, "db", a, Some(1_120)),
            "two minutes after the first"
        );
        // The run starts over.
        assert!(!bare_rejection_in(&mut runs, "db", a, Some(2_000)));
        // A login that works in between resets it.
        assert!(!bare_rejection_in(&mut runs, "db", a, None));
        assert!(!bare_rejection_in(&mut runs, "db", a, Some(2_200)));
        // Another account, or another database, is its own run.
        assert!(!bare_rejection_in(
            &mut runs,
            "db",
            AccountId(2),
            Some(2_400)
        ));
        assert!(!bare_rejection_in(&mut runs, "other", a, Some(2_400)));
        assert!(bare_rejection_in(&mut runs, "db", a, Some(2_400)));
        // #867 review: a second one long after the first starts a new run.
        assert!(!bare_rejection_in(&mut runs, "db", a, Some(10_000)));
        assert!(
            !bare_rejection_in(&mut runs, "db", a, Some(10_000 + 31 * 60)),
            "a new run"
        );
        assert!(bare_rejection_in(
            &mut runs,
            "db",
            a,
            Some(10_000 + 31 * 60 + 120)
        ));
    }
}

/// Lists the account's folders on `session` and saves them, keeping each
/// folder's sync state. Sends `FolderChanged` for each folder gone from the
/// server (#323), so the apps re-read the list and leave it if it was open,
/// then reports the moves queued into those folders, undone (#1430).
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
    save_listed_folders(store, account, &folders, listener).map_err(|e| {
        let e = SyncError::from(e);
        log_failure("save folders", &e, None);
        e
    })?;
    Ok(())
}

/// Lists the account's folders again on `session` and saves the list
/// ([`save_listed_folders`]: the folders gone from the server are removed,
/// with a `FolderChanged` for each). `Ok(false)` when the server's `LIST`
/// failed (logged): nothing is saved or removed then. `Err` only for a local
/// database failure, which is never taken for a server answer (#1447
/// review).
pub async fn relist_folders(
    store: &Store,
    session: &mut Session,
    account: AccountId,
    listener: &dyn EventListener,
) -> Result<bool, SyncError> {
    let listed = session.list_folders().await;
    let command = session.last_command();
    let folders = match listed {
        Ok(folders) => folders,
        Err(ImapError::Store(e)) => return Err(SyncError::Store(e)),
        Err(e) => {
            log_failure("list folders", &SyncError::from(e), command);
            return Ok(false);
        }
    };
    save_listed_folders(store, account, &folders, listener).map_err(|e| {
        let e = SyncError::from(e);
        log_failure("save folders", &e, None);
        e
    })?;
    Ok(true)
}

/// After the server refused to `SELECT` `folder` (a `NO`,
/// [`ImapError::CommandFailed`]): lists the account's folders again
/// ([`relist_folders`]) and says whether `folder` is gone now (#1447). Only a
/// successful `LIST` that no longer holds it removes it: a `NO` alone proves
/// nothing (ACLs, Gmail's `[Gmail]`, a temporary `[UNAVAILABLE]`), and a
/// failed `LIST` keeps it and answers `false`. `Err` only for a local
/// database failure.
pub async fn gone_after_refused_select(
    store: &Store,
    session: &mut Session,
    account: AccountId,
    listener: &dyn EventListener,
    folder: FolderId,
) -> Result<bool, SyncError> {
    if !relist_folders(store, session, account, listener).await? {
        return Ok(false);
    }
    Ok(store.get_folder(folder)?.is_none())
}

/// Saves a complete `LIST` with [`save_folder_list`] and tells `listener`
/// what it changed: a `FolderChanged` for each removed folder, and the moves
/// queued into them that were undone (#1430). Every path that saves a
/// folder list goes through here, so none undoes a move silently (#1567
/// review). Returns the listed folders' ids, in order.
pub(crate) fn save_listed_folders(
    store: &Store,
    account: AccountId,
    folders: &FolderList,
    listener: &dyn EventListener,
) -> Result<Vec<FolderId>, ImapError> {
    let saved = save_folder_list(store, account, folders)?;
    for folder in saved.removed {
        listener.on_event(CoreEvent::FolderChanged { folder_id: folder });
    }
    crate::actions::report_moves_dropped(listener, account, saved.dropped);
    Ok(saved.ids)
}

/// The account's inbox: the folder with the inbox role, otherwise the one
/// named `INBOX` in any case (RFC 9051 §5.1).
pub fn inbox_of(store: &Store, account: AccountId) -> Result<Option<FolderId>, StoreError> {
    Ok(crate::folder_match::inbox(&store.list_folders(account)?).map(|f| f.id))
}

#[cfg(test)]
#[path = "stored_tests.rs"]
mod tests;
