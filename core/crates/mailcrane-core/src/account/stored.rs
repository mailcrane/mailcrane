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
use mailcrane_store::{SignInEpoch, SignInMethod, SignInScope};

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
        // Secure storage locked for now (#1601): temporary, so sync retries
        // as for no network, never a sign-out or a storage failure.
        Err(CredentialError::Unavailable) => return Err(SyncErrorKind::Network),
        // An OAuth account with no access token: sign in again only if its
        // refresh token is gone (#663); otherwise it just couldn't be
        // refreshed (offline), so the network is to blame.
        Err(CredentialError::ReauthRequired) => {
            return Err(match needs_sign_in(store, secrets, account) {
                Ok(true) => SyncErrorKind::SignInAgain,
                // Refused by the provider: permanent (#740 review).
                Ok(false) if refresh_refused(store, account) => SyncErrorKind::Auth,
                Ok(false) => SyncErrorKind::Network,
                Err(CredentialError::Unavailable) => SyncErrorKind::Network,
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
    // Before the credential is read (#1820).
    let epoch = store.sign_in_epoch(account);
    let result = log_in(store, secrets, account, extra_root_cert).await;
    if matches!(result, Err(SyncErrorKind::SignInAgain))
        && !record_sign_out_since(store, account, SignInScope::Receiving, epoch)
    {
        return Err(REPLACED_CREDENTIAL);
    }
    result
}

/// What a rejection of a credential the user has replaced since reports
/// instead of [`SyncErrorKind::SignInAgain`] (#1820, #1872 review): a
/// passing failure, as the next try sends the new credential, so the app
/// shows no sign-in prompt for an account that is signed in.
pub const REPLACED_CREDENTIAL: SyncErrorKind = SyncErrorKind::Network;

/// Records that the server signed `account` out for `scope` (#766). Best
/// effort: the error is reported either way.
pub fn record_sign_out(store: &Store, account: AccountId, scope: SignInScope) {
    let _ = record_sign_out_with(store, account, |method, now| {
        store.set_sign_in_needed(account, scope, method, now)
    });
}

/// [`record_sign_out`] for a credential read under `epoch`
/// ([`Store::sign_in_epoch`]): nothing is recorded if the account signed in
/// again since, so a request still out with the old credential can't sign
/// it out again (#1820). Returns `false` only when nothing was recorded
/// because of that (or the account is gone): the caller then reports
/// [`REPLACED_CREDENTIAL`], not a sign-in prompt (#1872 review). A failed
/// write returns `true`: the rejection is reported either way.
pub fn record_sign_out_since(
    store: &Store,
    account: AccountId,
    scope: SignInScope,
    epoch: SignInEpoch,
) -> bool {
    let recorded = record_sign_out_with(store, account, |method, now| {
        store.set_sign_in_needed_since(account, scope, method, now, epoch)
    });
    !matches!(recorded, Ok(false))
}

/// [`record_sign_out`]'s method and time, recorded by `record`.
fn record_sign_out_with(
    store: &Store,
    account: AccountId,
    record: impl FnOnce(SignInMethod, i64) -> Result<bool, StoreError>,
) -> Result<bool, StoreError> {
    let method = match store.oauth_provider(account) {
        Ok(Some(_)) => SignInMethod::OAuth,
        _ => SignInMethod::Password,
    };
    let recorded = record(method, unix_now());
    if recorded.is_err() {
        tracing::warn!(account = account.0, "couldn't record the sign-out");
    }
    recorded
}

/// Records that the server rejected `account`'s credentials on a send
/// (`SendError::SignInAgain`). A JMAP account sends and receives with one
/// password, so it is signed out for both, as a 401 on its sync is
/// (#1814 review); other accounts only for sending (#766).
///
/// `epoch` is [`Store::sign_in_epoch`] taken before the send read its
/// credential: nothing is recorded if the account signed in again since,
/// as for a sync's rejection (#1873, #1820). Returns `false` then (or when
/// the account is gone), so the caller reports
/// [`crate::compose::settle_sign_out`]'s error, not a sign-in prompt.
pub fn record_send_sign_out(store: &Store, account: AccountId, epoch: SignInEpoch) -> bool {
    let recorded = record_sign_out_since(store, account, SignInScope::Sending, epoch);
    if matches!(
        store.account_protocol(account),
        Ok(Some(mailcrane_store::Protocol::Jmap { .. }))
    ) {
        record_sign_out_since(store, account, SignInScope::Receiving, epoch);
    }
    recorded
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
        // A URL stored with a user name, password, query or fragment, which
        // setup now refuses (#2560, #2570 review), is checked as sync reaches
        // it, so the account can still take a new password.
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
        let checked =
            crate::account::jmap::check_stored_jmap_account(&config, password, &jmap_options)
                .await?;
        // A password can be replaced by an API token, or back (#1194). The
        // kind changes right after the secret, before the sign-in banner
        // goes, both under the swap lock, so no request pairs the new secret
        // with the old kind (#1194 self-review). If the kind can't be
        // written, the old secret is put back, so the account still signs
        // in as before.
        let was_token = store
            .jmap_signs_in_with_token(account)
            .map_err(|_| AddAccountError::SaveFailed)?;
        if was_token == checked.signs_in_with_token {
            return keep_new_password(store, secrets, account, password);
        }
        let key = crate::secrets::SecretKey::account_password(account.0);
        return crate::account::jmap::swap_secret_and_kind(|| {
            // Read under the lock, so a swap that finished meanwhile is what
            // gets put back. An old secret that can't be read (a restore to
            // a new phone, a wiped key) is no reason to refuse its
            // replacement; if the kind then can't be written, the new secret
            // stays rather than nothing (#1194 review).
            let old = secrets.get(&key).ok();
            keep_new_secret(store, secrets, account, password, || {
                store
                    .set_jmap_signs_in_with_token(account, checked.signs_in_with_token)
                    .map_err(|_| {
                        restore_secret(
                            store,
                            secrets,
                            account,
                            &key,
                            old.as_ref().map(Option::as_ref),
                        );
                        AddAccountError::SaveFailed
                    })
            })
        });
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

/// Puts `old` back as `account`'s secret, or none if it had none, after a
/// failed Update password; deleted again if the account was removed
/// meanwhile, so a removed account keeps no secret (#1416, #1194
/// self-review).
fn restore_secret(
    store: &Store,
    secrets: &dyn SecretStore,
    account: AccountId,
    key: &crate::secrets::SecretKey,
    // `None`: the old secret couldn't be read, so the new one stays.
    old: Option<Option<&crate::secrets::Secret>>,
) {
    let restored = match old {
        Some(Some(old)) => secrets.put(key, old),
        Some(None) => secrets.delete(key),
        None => Ok(()),
    };
    if restored.is_err() {
        tracing::warn!(account = account.0, "couldn't put the old password back");
    }
    if !matches!(store.get_account(account), Ok(Some(_))) && secrets.delete(key).is_err() {
        tracing::warn!(
            account = account.0,
            "couldn't delete a removed account's password"
        );
    }
}

/// Saves the checked password and lets every scope log in again.
fn keep_new_password(
    store: &Store,
    secrets: &dyn SecretStore,
    account: AccountId,
    password: &crate::secrets::Secret,
) -> Result<(), crate::account::setup::AddAccountError> {
    keep_new_secret(store, secrets, account, password, || Ok(()))
}

/// [`keep_new_password`], with `also` run after the secret is written and
/// before the account's sign-in banner is cleared; `also` undoes the write
/// itself if it fails.
fn keep_new_secret(
    store: &Store,
    secrets: &dyn SecretStore,
    account: AccountId,
    password: &crate::secrets::Secret,
    also: impl FnOnce() -> Result<(), crate::account::setup::AddAccountError>,
) -> Result<(), crate::account::setup::AddAccountError> {
    put_checked_password(store, secrets, account, password)?;
    also()?;
    store
        .clear_sign_in_needed(account)
        .map_err(|_| crate::account::setup::AddAccountError::SaveFailed)?;
    note_bare_rejection(store.cache_scope(), account, None);
    Ok(())
}

/// Writes a password a check accepted, after reading the account again
/// (#1416): an account removed during the check, or while the password is
/// written, keeps no password. Shared by [`update_password`] and
/// [`update_servers`].
fn put_checked_password(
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
    Ok(())
}

/// Moves password account `account` to new IMAP and SMTP servers (#1460),
/// once both accept a login, like setup checks them. A refusal changes
/// nothing.
///
/// A host change (incoming or outgoing) needs `password` typed again: the
/// stored password is only ever sent to the hosts it was saved for, so
/// someone holding an unlocked phone can't redirect it to a server of their
/// own. With only a port or security change and no `password`, the stored
/// one is used. A typed password replaces the stored one once saved.
///
/// OAuth, JMAP, local-only and missing accounts are refused before any
/// secret is read or connection made. An unchanged config with no password
/// is `Ok` with no connection. A new incoming host is a new mailbox: see
/// [`Store::update_account_servers`], whose folder resets this returns, to
/// report with [`report_server_move`]. The FFI's `SyncEngine` runs the same
/// three steps itself, saving while it holds the account's sync lock.
pub async fn update_servers(
    store: &Store,
    secrets: &dyn SecretStore,
    account: AccountId,
    imap: crate::account::setup::ServerConfig,
    smtp: crate::account::setup::ServerConfig,
    password: Option<&crate::secrets::Secret>,
    options: &crate::account::setup::SetupOptions,
) -> Result<FolderResets, crate::account::setup::AddAccountError> {
    let Some(planned) = plan_server_move(store, secrets, account, imap, smtp, password)? else {
        return Ok(Vec::new());
    };
    check_server_move(&planned, options).await?;
    save_server_move(store, secrets, &planned)
}

pub use mailcrane_store::FolderResets;

/// Tells `listener` about the folders a server move reset, as a
/// `UIDVALIDITY` reset is reported (#517): each folder changed, and each
/// dropped action failed.
pub fn report_server_move(
    listener: &dyn crate::events::EventListener,
    account: AccountId,
    resets: FolderResets,
) {
    for (folder, dropped) in resets {
        crate::actions::report_folder_reset(listener, account, folder, dropped);
    }
}

/// Logs in to the new servers of `planned` as setup does (#1460). Nothing is
/// saved.
pub async fn check_server_move(
    planned: &ServerMove,
    options: &crate::account::setup::SetupOptions,
) -> Result<(), crate::account::setup::AddAccountError> {
    crate::account::setup::check_account(&planned.config, &planned.password, options).await
}

/// A server change [`update_servers`] checks and then saves (#1460): from
/// [`plan_server_move`], to [`check_server_move`] and [`save_server_move`].
pub struct ServerMove {
    account: AccountId,
    /// The stored account the check starts from. The save is refused if the
    /// row no longer holds its servers.
    old: mailcrane_store::NewAccount,
    /// `old` with the new servers.
    new: mailcrane_store::NewAccount,
    /// What is checked: the new servers, the stored username.
    config: crate::account::setup::ManualAccountConfig,
    /// The password the check logs in with: typed, or the stored one.
    password: crate::secrets::Secret,
    /// Whether `password` was typed, so it is saved too.
    typed: bool,
    /// The incoming host changed: a new mailbox.
    new_incoming_server: bool,
}

/// Everything [`update_servers`] decides before connecting: `None` if nothing
/// changed. Reads a secret only for an eligible account whose hosts stay.
pub fn plan_server_move(
    store: &Store,
    secrets: &dyn SecretStore,
    account: AccountId,
    imap: crate::account::setup::ServerConfig,
    smtp: crate::account::setup::ServerConfig,
    password: Option<&crate::secrets::Secret>,
) -> Result<Option<ServerMove>, crate::account::setup::AddAccountError> {
    use crate::account::setup::{self as setup, AddAccountError, Field, FieldError, FieldProblem};
    let refused = |_| AddAccountError::SaveFailed;
    // An OAuth account's servers are its provider's: pointing it elsewhere
    // would send the provider's token there.
    if store.oauth_provider(account).map_err(refused)?.is_some() {
        return Err(AddAccountError::SaveFailed);
    }
    let old = store
        .get_account(account)
        .map_err(refused)?
        .ok_or(AddAccountError::SaveFailed)?
        .details;
    if store.is_local_account(account).map_err(refused)? {
        return Err(AddAccountError::SaveFailed);
    }
    // A JMAP account has a session URL instead.
    if !matches!(
        store.account_protocol(account).map_err(refused)?,
        Some(mailcrane_store::Protocol::Imap)
    ) {
        return Err(AddAccountError::SaveFailed);
    }
    let config = setup::ManualAccountConfig {
        email: old.email.clone(),
        // Only the servers and the login are checked: a name stored before
        // setup refused bidi overrides (#1775) mustn't stop a server change.
        // The saved row keeps its name (`new` copies it from `old`).
        display_name: String::new(),
        imap,
        smtp,
        username: old.username.clone(),
    };
    setup::validate(&config).map_err(AddAccountError::Invalid)?;
    let (imap_port, smtp_port) = setup::ports(&config)?;
    let new = mailcrane_store::NewAccount {
        imap_host: config.imap.host.clone(),
        imap_port,
        imap_security: setup::store_security(config.imap.security),
        smtp_host: config.smtp.host.clone(),
        smtp_port,
        smtp_security: setup::store_security(config.smtp.security),
        ..old.clone()
    };
    if new == old && password.is_none() {
        return Ok(None);
    }
    let new_incoming_server = !setup::same_server(&old.imap_host, &new.imap_host);
    let new_host = new_incoming_server || !setup::same_server(&old.smtp_host, &new.smtp_host);
    // Only for a new mailbox (the username stays): an account added twice
    // before the check existed can still change a port (#1747 review).
    if new_incoming_server {
        setup::ensure_not_added_except(
            store,
            setup::IncomingServer::Imap(&new.imap_host),
            &new.username,
            &new.email,
            Some(account),
        )?;
    }
    let password_needed = || {
        AddAccountError::Invalid(vec![FieldError {
            field: Field::Password,
            problem: FieldProblem::Empty,
        }])
    };
    let (password, typed) = match password {
        Some(typed) => (crate::secrets::Secret::new(typed.expose().to_vec()), true),
        // Never sent to a host it wasn't saved for.
        None if new_host => return Err(password_needed()),
        // Missing or unreadable (a wiped keystore): asked for, never an
        // empty login.
        None => match secrets.get(&crate::secrets::SecretKey::account_password(account.0)) {
            Ok(Some(stored)) => (stored, false),
            Ok(None) | Err(_) => return Err(password_needed()),
        },
    };
    Ok(Some(ServerMove {
        account,
        old,
        new,
        config,
        password,
        typed,
        new_incoming_server,
    }))
}

/// Saves a checked [`ServerMove`]: only if the account is still there with
/// the servers the check started from (a removal or a second save during
/// the check writes nothing, #1416). A typed password is written first and
/// put back if the servers can't be. Returns the folders a new incoming
/// server reset.
pub fn save_server_move(
    store: &Store,
    secrets: &dyn SecretStore,
    planned: &ServerMove,
) -> Result<FolderResets, crate::account::setup::AddAccountError> {
    use crate::account::setup::AddAccountError;
    let account = planned.account;
    let unchanged =
        || matches!(store.get_account(account), Ok(Some(a)) if a.details == planned.old);
    if !unchanged() {
        return Err(AddAccountError::SaveFailed);
    }
    let key = crate::secrets::SecretKey::account_password(account.0);
    let replaced = if planned.typed {
        // Kept to put back; unreadable means it couldn't be put back.
        let before = secrets.get(&key).map_err(|_| AddAccountError::SaveFailed)?;
        // Signed out while the typed password sits beside the old servers
        // (#1747 review): a body fetch takes no writer lock, and its login
        // would send it there. A save that stops half way stays signed out.
        let signed_out = sign_out_for_the_move(store, account)?;
        if let Err(e) = put_checked_password(store, secrets, account, &planned.password) {
            put_back_sign_ins(store, account, &signed_out);
            return Err(e);
        }
        Some((before, signed_out))
    } else {
        None
    };
    let saved = store.update_account_servers(
        account,
        &planned.old,
        &planned.new,
        planned.new_incoming_server,
    );
    let Ok(Some(resets)) = saved else {
        if let Some((before, signed_out)) = replaced {
            // Not put back, the old servers keep the password checked
            // against the new ones: the account stays signed out, so it is
            // never sent to them, and the user is asked for theirs.
            if put_back_password(store, secrets, account, before) {
                put_back_sign_ins(store, account, &signed_out);
            }
        }
        return Err(AddAccountError::SaveFailed);
    };
    // Saved: a sign-out is over. Not reported as a failure, which would say
    // nothing changed.
    if store.clear_sign_in_needed(account).is_err() {
        tracing::warn!(account = account.0, "couldn't clear the sign-out");
    }
    note_bare_rejection(store.cache_scope(), account, None);
    Ok(resets)
}

/// The scopes [`save_server_move`] signs out while it writes a typed password.
const MOVE_SCOPES: [SignInScope; 3] = [
    SignInScope::Receiving,
    SignInScope::Sending,
    SignInScope::Rules,
];

/// Signs `account` out of every scope for [`save_server_move`], returning
/// the sign-outs it had before. Refused if that can't be recorded, or the
/// account is gone: nothing was written.
fn sign_out_for_the_move(
    store: &Store,
    account: AccountId,
) -> Result<Vec<mailcrane_store::SignInNeeded>, crate::account::setup::AddAccountError> {
    use crate::account::setup::AddAccountError;
    let before = store
        .sign_in_needed(account)
        .map_err(|_| AddAccountError::SaveFailed)?;
    for scope in MOVE_SCOPES {
        let recorded = store.set_sign_in_needed(account, scope, SignInMethod::Password, unix_now());
        if !matches!(recorded, Ok(true)) {
            put_back_sign_ins(store, account, &before);
            return Err(AddAccountError::SaveFailed);
        }
    }
    Ok(before)
}

/// Puts back the sign-outs `account` had before [`sign_out_for_the_move`].
/// Best effort: if it fails, the account stays signed out, which sends no
/// password anywhere.
fn put_back_sign_ins(store: &Store, account: AccountId, before: &[mailcrane_store::SignInNeeded]) {
    // Not a sign-in: the password is the one that was there (#1872 review).
    let restored = store.clear_sign_in_needed_unchanged(account).is_ok()
        && before.iter().all(|s| {
            store
                .set_sign_in_needed(account, s.scope, s.method, s.since)
                .is_ok()
        });
    if !restored {
        tracing::warn!(account = account.0, "couldn't put the sign-outs back");
    }
}

/// Puts back the password a failed [`save_server_move`] replaced: the old
/// one, or none if there was none or the account is gone. Returns whether
/// it was put back.
fn put_back_password(
    store: &Store,
    secrets: &dyn SecretStore,
    account: AccountId,
    before: Option<crate::secrets::Secret>,
) -> bool {
    let key = crate::secrets::SecretKey::account_password(account.0);
    let still_there = matches!(store.get_account(account), Ok(Some(_)));
    let restored = match before {
        Some(old) if still_there => secrets.put(&key, &old),
        _ => secrets.delete(&key),
    };
    if restored.is_err() {
        tracing::warn!(account = account.0, "couldn't put the old password back");
    }
    restored.is_ok()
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
                Err(CredentialError::Unavailable) => SyncErrorKind::Network,
                Err(_) => SyncErrorKind::Storage,
            })
        }
        // The provider refused the refresh (not invalid_grant): permanent,
        // so live updates stop instead of retrying (#740 review).
        Err(CredentialError::Refused) => return Err(SyncErrorKind::Auth),
        Err(CredentialError::Storage) => return Err(SyncErrorKind::Storage),
        // Locked for now (#1601): temporary, as for no network.
        Err(CredentialError::Unavailable) => return Err(SyncErrorKind::Network),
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
/// what it changed: a `FolderChanged` for each removed folder and each one
/// marked not selectable (#2480), and the moves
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
    for folder in saved.removed.into_iter().chain(saved.marked) {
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

#[cfg(test)]
#[path = "stored_servers_tests.rs"]
mod servers_tests;
