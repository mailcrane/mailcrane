//! Adding an account by hand (M1-03), as the apps see it.
//!
//! These types mirror `mailcrane_core::account::setup`. There is deliberately
//! no plain-text security option here either.

use mailcrane_core::account::setup as core;
use mailcrane_core::secrets::{Secret, SecretStore};

use mailcrane_store::Store;

use crate::secrets;

/// How a connection is protected. There is no plain-text option.
///
/// Not called `Security` (Apple's framework) or `Protocol` (an Objective-C
/// runtime class), so the Swift bindings don't clash with system names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ConnectionSecurity {
    /// TLS from the first byte.
    Tls,
    /// Upgrade with STARTTLS; fails if the server does not offer it.
    StartTls,
}

/// Which server a setting or an error belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum MailServer {
    Imap,
    Smtp,
}

/// One server's address and security.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ServerConfig {
    pub host: String,
    /// Checked to be 1–65535 by the core.
    pub port: u32,
    pub security: ConnectionSecurity,
}

/// Everything the user types to add an account, except the password.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ManualAccountConfig {
    pub email: String,
    pub display_name: String,
    pub imap: ServerConfig,
    pub smtp: ServerConfig,
    pub username: String,
}

/// A form field that can be wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum Field {
    Email,
    DisplayName,
    ImapHost,
    ImapPort,
    SmtpHost,
    SmtpPort,
    Username,
    Password,
}

/// What is wrong with a field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FieldProblem {
    Empty,
    ContainsSpace,
    HasScheme,
    InvalidCharacters,
    PortOutOfRange,
    MalformedEmail,
}

/// One field-specific error, for showing under that field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct FieldError {
    pub field: Field,
    pub problem: FieldProblem,
}

/// Why the account was not added. In every case nothing was saved.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum AddAccountError {
    #[error("some fields are invalid")]
    Invalid { errors: Vec<FieldError> },
    #[error("cannot connect to the server")]
    CannotConnect { server: MailServer },
    #[error("TLS failure")]
    TlsFailure { server: MailServer },
    #[error("the server does not offer STARTTLS")]
    StartTlsNotOffered { server: MailServer },
    #[error("the server refused the login")]
    AuthFailed { server: MailServer },
    #[error("the server timed out")]
    Timeout { server: MailServer },
    /// The server wants an app password for Mailcrane, not the account's
    /// own password (SMTP `534`, #814).
    #[error("the server needs an app password")]
    AppPasswordRequired { server: MailServer },
    /// A JMAP server wants an API token, not the password (#1194).
    #[error("the server wants an API token")]
    TokenRequired { server: MailServer },
    /// The server doesn't allow logging in this way (`LOGINDISABLED`): a
    /// server policy, not a wrong password (#766).
    #[error("the server doesn't allow login")]
    LoginDisabled { server: MailServer },
    /// The server won't let this account in; the provider has to fix it
    /// (#766).
    #[error("the server refused this account")]
    AccountRefused { server: MailServer },
    #[error("the account could not be saved")]
    SaveFailed,
    /// The same account is already in the app (#346). Nothing was saved.
    #[error("this account is already added")]
    AlreadyAdded,
    /// The app has not called `install_secret_store` yet. A bug in the app,
    /// not something the user can fix.
    #[error("the core is not ready")]
    NotReady,
}

impl From<ConnectionSecurity> for core::Security {
    fn from(value: ConnectionSecurity) -> Self {
        match value {
            ConnectionSecurity::Tls => core::Security::Tls,
            ConnectionSecurity::StartTls => core::Security::StartTls,
        }
    }
}

impl From<MailServer> for core::Protocol {
    fn from(value: MailServer) -> Self {
        match value {
            MailServer::Imap => core::Protocol::Imap,
            MailServer::Smtp => core::Protocol::Smtp,
        }
    }
}

impl From<core::Protocol> for MailServer {
    fn from(value: core::Protocol) -> Self {
        match value {
            core::Protocol::Imap => MailServer::Imap,
            core::Protocol::Smtp => MailServer::Smtp,
        }
    }
}

impl From<ServerConfig> for core::ServerConfig {
    fn from(value: ServerConfig) -> Self {
        Self {
            host: value.host,
            port: value.port,
            security: value.security.into(),
        }
    }
}

impl From<ManualAccountConfig> for core::ManualAccountConfig {
    fn from(value: ManualAccountConfig) -> Self {
        Self {
            email: value.email,
            display_name: value.display_name,
            imap: value.imap.into(),
            smtp: value.smtp.into(),
            username: value.username,
        }
    }
}

impl From<core::FieldError> for FieldError {
    fn from(value: core::FieldError) -> Self {
        let field = match value.field {
            core::Field::Email => Field::Email,
            core::Field::DisplayName => Field::DisplayName,
            core::Field::ImapHost => Field::ImapHost,
            core::Field::ImapPort => Field::ImapPort,
            core::Field::SmtpHost => Field::SmtpHost,
            core::Field::SmtpPort => Field::SmtpPort,
            core::Field::Username => Field::Username,
            core::Field::Password => Field::Password,
        };
        let problem = match value.problem {
            core::FieldProblem::Empty => FieldProblem::Empty,
            core::FieldProblem::ContainsSpace => FieldProblem::ContainsSpace,
            core::FieldProblem::HasScheme => FieldProblem::HasScheme,
            core::FieldProblem::InvalidCharacters => FieldProblem::InvalidCharacters,
            core::FieldProblem::PortOutOfRange => FieldProblem::PortOutOfRange,
            core::FieldProblem::MalformedEmail => FieldProblem::MalformedEmail,
        };
        Self { field, problem }
    }
}

impl From<core::AddAccountError> for AddAccountError {
    fn from(value: core::AddAccountError) -> Self {
        use core::AddAccountError as E;
        match value {
            E::Invalid(errors) => Self::Invalid {
                errors: errors.into_iter().map(Into::into).collect(),
            },
            E::CannotConnect { server } => Self::CannotConnect {
                server: server.into(),
            },
            E::TlsFailure { server } => Self::TlsFailure {
                server: server.into(),
            },
            E::StartTlsNotOffered { server } => Self::StartTlsNotOffered {
                server: server.into(),
            },
            E::AuthFailed { server } => Self::AuthFailed {
                server: server.into(),
            },
            E::AppPasswordRequired { server } => Self::AppPasswordRequired {
                server: server.into(),
            },
            E::TokenRequired { server } => Self::TokenRequired {
                server: server.into(),
            },
            E::LoginDisabled { server } => Self::LoginDisabled {
                server: server.into(),
            },
            E::AccountRefused { server } => Self::AccountRefused {
                server: server.into(),
            },
            E::Timeout { server } => Self::Timeout {
                server: server.into(),
            },
            E::SaveFailed => Self::SaveFailed,
            E::AlreadyAdded => Self::AlreadyAdded,
        }
    }
}

/// The usual port for a protocol and security choice: IMAP 993/143, SMTP
/// 465/587. The apps fill the port field with this when security changes.
#[uniffi::export]
pub fn default_port(server: MailServer, security: ConnectionSecurity) -> u16 {
    core::default_port(server.into(), security.into())
}

/// What is wrong with the sender name `name`, or nothing when it can be saved
/// (#1839): the core's check, with no account and no network, so Sign in with
/// Google can refuse a bad name before it opens the browser. The same rule
/// the save makes, so the two can't drift.
#[uniffi::export]
pub fn check_sender_name(name: String) -> Option<FieldProblem> {
    core::sender_name_problem(&name).map(|_| FieldProblem::InvalidCharacters)
}

/// Checks the form without contacting any server. An empty list means every
/// field is fine. The password is checked by `add_account_manual`.
#[uniffi::export]
pub fn validate_manual_account(config: ManualAccountConfig) -> Vec<FieldError> {
    match core::validate(&config.into()) {
        Ok(()) => Vec::new(),
        Err(errors) => errors.into_iter().map(Into::into).collect(),
    }
}

/// Validates the details, logs in to the IMAP server and checks SMTP
/// authentication (each within 30 seconds), and only then saves the account
/// to the database at `db_path` and the password to the app's secure storage.
/// Returns the new account's id. On any failure nothing is saved.
///
/// `db_path` is the same database file the app gives `SyncEngine`.
#[uniffi::export(async_runtime = "tokio")]
pub async fn add_account_manual(
    db_path: String,
    config: ManualAccountConfig,
    password: String,
) -> Result<i64, AddAccountError> {
    crate::worker::on_worker_thread(move || async move {
        // Fail before contacting a server if the app isn't set up.
        let secrets = secrets::secret_store_at(&db_path).map_err(|_| AddAccountError::NotReady)?;
        add_with(
            &db_path,
            secrets.as_ref(),
            config,
            password,
            &core::SetupOptions::default(),
        )
        .await
    })
    .await
    .unwrap_or(Err(AddAccountError::NotReady))
}

/// How a manual setup ended (#885): the new account's id, or why not, with
/// the IMAP server's `[ALERT]` words beside the error (never inside it, so
/// `AddAccountError` stays free of server text). `server_message` is
/// sanitised by the core: show it as plain text, labelled as the server's,
/// and decide nothing on it. `Debug` never prints it.
#[derive(Clone, PartialEq, Eq, uniffi::Record)]
pub struct AddAccountOutcome {
    pub account_id: Option<i64>,
    pub error: Option<AddAccountError>,
    pub server_message: Option<String>,
}

impl std::fmt::Debug for AddAccountOutcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AddAccountOutcome")
            .field("account_id", &self.account_id)
            .field("error", &self.error)
            .field("server_message", &self.server_message.as_ref().map(|_| "…"))
            .finish()
    }
}

impl AddAccountOutcome {
    fn from_result(result: Result<i64, (AddAccountError, Option<String>)>) -> Self {
        match result {
            Ok(id) => Self {
                account_id: Some(id),
                error: None,
                server_message: None,
            },
            Err((error, server_message)) => Self {
                account_id: None,
                error: Some(error),
                server_message,
            },
        }
    }
}

/// [`add_account_manual`], keeping the IMAP server's `[ALERT]` words when the
/// login is refused (#885), for the setup screen to show beside the error.
#[uniffi::export(async_runtime = "tokio")]
pub async fn add_account_manual_reporting(
    db_path: String,
    config: ManualAccountConfig,
    password: String,
) -> AddAccountOutcome {
    let result = crate::worker::on_worker_thread(move || async move {
        let secrets =
            secrets::secret_store_at(&db_path).map_err(|_| (AddAccountError::NotReady, None))?;
        add_with_reporting(
            &db_path,
            secrets.as_ref(),
            config,
            password,
            &core::SetupOptions::default(),
        )
        .await
    })
    .await
    .unwrap_or(Err((AddAccountError::NotReady, None)));
    AddAccountOutcome::from_result(result)
}

/// What the user typed for a JMAP account (M3-04).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct JmapAccountSetup {
    pub email: String,
    pub display_name: String,
    /// A domain, or the JMAP session URL.
    pub server: String,
    pub username: String,
}

impl From<JmapAccountSetup> for mailcrane_core::account::jmap::JmapAccountConfig {
    fn from(c: JmapAccountSetup) -> Self {
        Self {
            email: c.email,
            display_name: c.display_name,
            server: c.server,
            username: c.username,
        }
    }
}

/// Finds the JMAP session for the account (RFC 8620 §2.2) and logs in to
/// check the details, then saves the account to the database at `db_path`
/// and the password to secure storage. Returns the new account's id. On any
/// failure nothing is saved. Errors use the same types as manual IMAP
/// setup; `server` is always the incoming server.
#[uniffi::export(async_runtime = "tokio")]
pub async fn add_account_jmap(
    db_path: String,
    setup: JmapAccountSetup,
    password: String,
) -> Result<i64, AddAccountError> {
    crate::worker::on_worker_thread(move || async move {
        let secrets = secrets::secret_store_at(&db_path).map_err(|_| AddAccountError::NotReady)?;
        add_jmap_with(
            &db_path,
            secrets.as_ref(),
            setup,
            password,
            &mailcrane_core::account::jmap::JmapSetupOptions::default(),
        )
        .await
    })
    .await
    .unwrap_or(Err(AddAccountError::NotReady))
}

async fn add_jmap_with(
    db_path: &str,
    secrets: &dyn SecretStore,
    setup: JmapAccountSetup,
    password: String,
    options: &mailcrane_core::account::jmap::JmapSetupOptions,
) -> Result<i64, AddAccountError> {
    use mailcrane_core::account::jmap;
    let config: jmap::JmapAccountConfig = setup.into();
    let password = Secret::from_string(password);
    let checked = jmap::check_jmap_account(&config, &password, options).await?;
    let store = Store::open(db_path).map_err(|_| AddAccountError::SaveFailed)?;
    let id = jmap::save_jmap_account(&store, secrets, &config, &checked, &password)?;
    Ok(id.0)
}

/// Adds a Google account (M3-02) after "Sign in with Google": logs in to
/// Gmail's IMAP and SMTP with the sign-in's access token (XOAUTH2), saves
/// the account, and keeps the refresh token in secure storage. Returns the
/// new account's id; on any failure nothing is saved. `sign_in_id` is what
/// `oauth_complete` returned.
#[uniffi::export(async_runtime = "tokio")]
pub async fn add_account_google(
    db_path: String,
    sign_in_id: String,
    email: String,
    display_name: String,
) -> Result<i64, AddAccountError> {
    crate::worker::on_worker_thread(move || async move {
        let secrets = secrets::secret_store_at(&db_path).map_err(|_| AddAccountError::NotReady)?;
        add_google_with(
            &db_path,
            secrets.as_ref(),
            &sign_in_id,
            &email,
            &display_name,
            &core::SetupOptions::default(),
        )
        .await
    })
    .await
    .unwrap_or(Err(AddAccountError::NotReady))
}

pub(crate) async fn add_google_with(
    db_path: &str,
    secrets: &dyn SecretStore,
    sign_in_id: &str,
    email: &str,
    display_name: &str,
    options: &core::SetupOptions,
) -> Result<i64, AddAccountError> {
    use mailcrane_core::oauth::providers::google;
    let config = google::account_config(email, display_name);
    add_oauth_with(db_path, secrets, sign_in_id, &config, google::ID, options).await
}

/// Adds an account for a finished OAuth sign-in with `config`'s servers.
async fn add_oauth_with(
    db_path: &str,
    secrets: &dyn SecretStore,
    sign_in_id: &str,
    config: &core::ManualAccountConfig,
    provider: &str,
    options: &core::SetupOptions,
) -> Result<i64, AddAccountError> {
    let how = Revocation::default();
    add_oauth_revoking(
        db_path, secrets, sign_in_id, config, provider, options, &how,
    )
    .await
}

/// [`add_oauth_with`], revoking as `how` says the new refresh token of an
/// account removed while it was attached (#2393), or of one whose attach
/// failed (#2413): that account is removed as [`remove_account_revoking`]
/// does it, so nothing of it stays stored or live.
async fn add_oauth_revoking(
    db_path: &str,
    secrets: &dyn SecretStore,
    sign_in_id: &str,
    config: &core::ManualAccountConfig,
    provider: &str,
    options: &core::SetupOptions,
    how: &Revocation,
) -> Result<i64, AddAccountError> {
    let using = crate::oauth::using(sign_in_id);
    let added = add_oauth_using(db_path, secrets, &using, config, provider, options, how).await;
    drop(using);
    // Sign-ins no account kept in time (#2428), once this one has left
    // `finished` (#2482 review): while it waits, it may hold their grant,
    // so a sweep before would keep them all.
    drop(crate::oauth::revoke_expired(how, &|p| {
        stored_account_at(db_path, p, None)
    }));
    added
}

/// [`add_oauth_revoking`], counted as `using` its sign-in.
async fn add_oauth_using(
    db_path: &str,
    secrets: &dyn SecretStore,
    using: &crate::oauth::Using,
    config: &core::ManualAccountConfig,
    provider: &str,
    options: &core::SetupOptions,
    how: &Revocation,
) -> Result<i64, AddAccountError> {
    let sign_in_id = using.sign_in_id();
    let stored_at = |p: &str| stored_account_at(db_path, p, None);
    // A sign-in that expired or was never finished: sign in again.
    let token =
        crate::oauth::finished_access_token(sign_in_id).ok_or(AddAccountError::AuthFailed {
            server: MailServer::Imap,
        })?;
    let checked = check_and_save_oauth(db_path, &token, config, provider, options).await;
    drop(token);
    let (store, id) = match checked {
        Ok(saved) => saved,
        Err(e) => {
            // Refused for good: no account will keep this sign-in (#2414).
            if let Some(revoke) = refusal_drops_sign_in(&e) {
                drop(crate::oauth::discard_finished(
                    using, revoke, how, &stored_at,
                ));
            }
            return Err(e);
        }
    };
    // Another account at this provider may be the same user's, under an
    // address `ensure_not_added` can't match (a dot or googlemail.com
    // variant): revoking this sign-in's token would end its grant too
    // (#2413 review).
    let in_use = || stored_account_at(db_path, provider, Some(id.0));
    // Removed while the token was written (#2393), or the write failed
    // (#2413): `attach_with` revokes it, unless the grant may be in use.
    let attached = crate::oauth::attach_with(
        secrets,
        &Store::scope_of(db_path),
        sign_in_id,
        id.0,
        provider,
        how,
        &in_use,
    )
    .await;
    if attached.is_err() {
        // Through the removal path, not a bare row delete (#2413): it
        // tombstones the id, deletes what the attach may have stored (a
        // keychain that wrote and then failed, or a token kept for a removal
        // under way) and revokes it, unless the grant may be in use (#2413
        // review): then it is deleted here and left live. The token a
        // failed write dropped was already handled by the attach.
        // `NotFound`: another removal deleted the row and revokes what it
        // found. Not waited for.
        drop(store);
        // Counted as under way before the shared check, and until the
        // removal has counted its own revoke (#2413 review): a sign-in that
        // starts after the check waits for it instead of trading its code
        // meanwhile.
        let known = (how.provider)(provider);
        let checking = known.as_ref().map(mailcrane_core::oauth::Revoking::start);
        let shared = in_use() || known.as_ref().is_some_and(crate::oauth::sign_in_waiting);
        // The real `how`, whatever `shared` says: the removal quiets it itself
        // and, when only a sign-in shares the grant, keeps what it found for
        // a later sweep (#2525).
        let removed = remove_account_hinted(db_path, secrets, id.0, how, shared);
        drop(checking);
        match removed {
            Ok(handle) => drop(handle),
            Err(RemoveAccountFailure::NotFound) => {}
            // Its secrets couldn't be deleted (the keychain that failed the
            // write, still failing): the row goes anyway, as before #2413, so
            // the user isn't left with a broken account that blocks adding
            // it again (#346). What the keychain may still hold no account
            // reads. The attach already revoked that token unless the grant
            // may be in use (or no provider is known): then it stays live,
            // and stored under this dead id (#2437).
            Err(_) => {
                tracing::warn!(account = id.0, "failed add's removal failed; row deleted");
                if let Ok(store) = Store::open(db_path) {
                    let _ = store.delete_account(id);
                }
            }
        }
        return Err(AddAccountError::SaveFailed);
    }
    Ok(id.0)
}

/// The checks of a new OAuth account and its save, for
/// [`add_oauth_revoking`]: the store and the new account's id.
async fn check_and_save_oauth(
    db_path: &str,
    token: &str,
    config: &core::ManualAccountConfig,
    provider: &str,
    options: &core::SetupOptions,
) -> Result<(Store, mailcrane_store::AccountId), AddAccountError> {
    // A duplicate (#346) is refused before Google's servers are contacted.
    // The store is dropped before the await: it isn't `Sync`.
    {
        let store = Store::open(db_path).map_err(|_| AddAccountError::SaveFailed)?;
        core::ensure_not_added(
            &store,
            core::IncomingServer::Imap(config.imap.host.trim()),
            config.username.trim(),
            config.email.trim(),
        )?;
    }
    core::check_oauth_account(config, token, options).await?;
    let store = Store::open(db_path).map_err(|_| AddAccountError::SaveFailed)?;
    let id = core::save_oauth_account(&store, config, provider)?;
    Ok((store, id))
}

/// What a refusal before the attach does with the finished sign-in (#2414,
/// #2428): `None` keeps it, so the user can try again without the browser
/// (the servers couldn't be reached), the user can fix what was refused (a
/// display name or address, `Invalid`), or the database couldn't be read or
/// written (`SaveFailed`, #2482 review); `Some(revoke)` drops it, revoking
/// its refresh token when `revoke`, unless the grant may be in use: an OAuth
/// account stored at the provider, such as the one a duplicate matched,
/// keeps it unrevoked (#2425). A duplicate that signs in with a password
/// holds no grant, so its sign-in is revoked.
fn refusal_drops_sign_in(e: &AddAccountError) -> Option<bool> {
    use AddAccountError as E;
    match e {
        E::AuthFailed { .. }
        | E::AppPasswordRequired { .. }
        | E::TokenRequired { .. }
        | E::LoginDisabled { .. }
        | E::AccountRefused { .. }
        | E::AlreadyAdded => Some(true),
        E::Invalid { .. }
        | E::SaveFailed
        | E::CannotConnect { .. }
        | E::TlsFailure { .. }
        | E::StartTlsNotOffered { .. }
        | E::Timeout { .. }
        | E::NotReady => None,
    }
}

/// Signs an OAuth account in again (#663) once its provider stopped
/// accepting it (a refresh token that expired or was revoked). Checks that a
/// finished sign-in ([`crate::oauth::oauth_complete`]) logs in to this
/// account's own servers as its own user, so another Google account can't be
/// attached to it, then keeps the new tokens for the same account id. Its
/// settings, signature, rules and mail stay as they are.
#[uniffi::export(async_runtime = "tokio")]
pub async fn sign_in_again(
    db_path: String,
    sign_in_id: String,
    account_id: i64,
) -> Result<(), AddAccountError> {
    crate::worker::on_worker_thread(move || async move {
        let secrets = secrets::secret_store_at(&db_path).map_err(|_| AddAccountError::NotReady)?;
        sign_in_again_with(
            &db_path,
            secrets.as_ref(),
            &sign_in_id,
            account_id,
            &core::SetupOptions::default(),
        )
        .await
    })
    .await
    .unwrap_or(Err(AddAccountError::NotReady))
}

pub(crate) async fn sign_in_again_with(
    db_path: &str,
    secrets: &dyn SecretStore,
    sign_in_id: &str,
    account_id: i64,
    options: &core::SetupOptions,
) -> Result<(), AddAccountError> {
    let how = Revocation::default();
    sign_in_again_revoking(db_path, secrets, sign_in_id, account_id, options, &how).await
}

/// [`sign_in_again_with`], revoking as `how` says the new refresh token of
/// an account removed while it was attached (#2393), or of a refused sign-in
/// whose account is gone (#2414). While the account is stored, its own
/// stored token holds the same grant: a refused sign-in is then dropped
/// unrevoked (#2425, #2428), or Google would end that one too.
pub(crate) async fn sign_in_again_revoking(
    db_path: &str,
    secrets: &dyn SecretStore,
    sign_in_id: &str,
    account_id: i64,
    options: &core::SetupOptions,
    how: &Revocation,
) -> Result<(), AddAccountError> {
    let using = crate::oauth::using(sign_in_id);
    let signed_in = sign_in_again_using(db_path, secrets, &using, account_id, options, how).await;
    drop(using);
    // Once this sign-in has left `finished`, as an add does (#2482 review).
    drop(crate::oauth::revoke_expired(how, &|p| {
        stored_account_at(db_path, p, None)
    }));
    signed_in
}

/// [`sign_in_again_revoking`], counted as `using` its sign-in.
async fn sign_in_again_using(
    db_path: &str,
    secrets: &dyn SecretStore,
    using: &crate::oauth::Using,
    account_id: i64,
    options: &core::SetupOptions,
    how: &Revocation,
) -> Result<(), AddAccountError> {
    let sign_in_id = using.sign_in_id();
    let stored_at = |p: &str| stored_account_at(db_path, p, None);
    // Refused for good: no account will keep this sign-in (#2414).
    let drop_sign_in = |revoke: bool| {
        drop(crate::oauth::discard_finished(
            using, revoke, how, &stored_at,
        ));
    };
    // A sign-in that expired or was never finished: sign in again.
    let token =
        crate::oauth::finished_access_token(sign_in_id).ok_or(AddAccountError::AuthFailed {
            server: MailServer::Imap,
        })?;
    // No refresh token: it would need signing in again within the hour.
    // Nothing to revoke.
    if !crate::oauth::finished_has_refresh_token(sign_in_id) {
        drop_sign_in(false);
        return Err(AddAccountError::SaveFailed);
    }
    // The account's own servers and user. The store is dropped before the
    // await: it isn't `Sync`. A store that can't be read keeps the sign-in
    // for another try.
    let config = {
        let store = Store::open(db_path).map_err(|_| AddAccountError::SaveFailed)?;
        let account = mailcrane_store::AccountId(account_id);
        let Some(account_row) = store
            .get_account(account)
            .map_err(|_| AddAccountError::SaveFailed)?
        else {
            // Gone: nobody will keep this sign-in.
            drop_sign_in(true);
            return Err(AddAccountError::SaveFailed);
        };
        // Only an account that signs in with OAuth: a password account has
        // nothing to attach tokens to, and holds no grant: the sign-in is
        // revoked unless another account at the provider may use it.
        if store
            .oauth_provider(account)
            .map_err(|_| AddAccountError::SaveFailed)?
            .is_none()
        {
            drop_sign_in(true);
            return Err(AddAccountError::SaveFailed);
        }
        let d = account_row.details;
        let security = |s: mailcrane_store::Security| match s {
            mailcrane_store::Security::Tls => core::Security::Tls,
            mailcrane_store::Security::Starttls => core::Security::StartTls,
        };
        core::ManualAccountConfig {
            email: d.email,
            // Only the login is checked: a name stored before setup refused
            // bidi overrides (#1775) mustn't stop signing in again.
            display_name: String::new(),
            imap: core::ServerConfig {
                host: d.imap_host,
                port: u32::from(d.imap_port),
                security: security(d.imap_security),
            },
            smtp: core::ServerConfig {
                host: d.smtp_host,
                port: u32::from(d.smtp_port),
                security: security(d.smtp_security),
            },
            username: d.username,
        }
    };
    let checked = core::check_oauth_account(&config, &token, options).await;
    drop(token);
    if let Err(e) = checked {
        let e = AddAccountError::from(e);
        // The account is still stored: dropped, never revoked.
        if refusal_drops_sign_in(&e).is_some() {
            drop_sign_in(false);
        }
        return Err(e);
    }
    // Removed during the check (#740 review): attach nothing, or its secret
    // would be left behind, and the sign-in no account keeps is revoked.
    let provider_id = {
        let store = Store::open(db_path).map_err(|_| AddAccountError::SaveFailed)?;
        let account = mailcrane_store::AccountId(account_id);
        let Some(provider_id) = store
            .oauth_provider(account)
            .map_err(|_| AddAccountError::SaveFailed)?
        else {
            drop_sign_in(true);
            return Err(AddAccountError::SaveFailed);
        };
        provider_id
    };
    let scope = Store::scope_of(db_path);
    // While the account is still stored, its own stored token holds the same
    // grant: a new token dropped by a failed write isn't revoked (#2425),
    // or Google would end that one too. Only one whose account went (its
    // removal finished meanwhile, #2393) is, when no other account may use it.
    let in_use = || stored_account_at(db_path, &provider_id, None);
    let attached = crate::oauth::attach_with(
        secrets,
        &scope,
        sign_in_id,
        account_id,
        &provider_id,
        how,
        &in_use,
    )
    .await
    .map_err(|_| AddAccountError::SaveFailed)?;
    // Removed between that check and the attach (#1416): the refresh token
    // just stored goes again, and is revoked (#2393): no removal saw it if
    // the row went some other way. The one revoked is the one this sign-in
    // attached, never one read back from the store (#2420): a removal may
    // have deleted it, or another write replaced it, since. A removal that
    // read it revokes it twice, a no-op (RFC 7009 §2.2). A read error keeps
    // it: a removal in this process left a tombstone that `attach_with`
    // already honoured (#1508), and the removal deletes the secrets once
    // more after the row (#1416).
    let gone = Store::open(db_path)
        .and_then(|store| store.oauth_provider(mailcrane_store::AccountId(account_id)))
        .is_ok_and(|provider| provider.is_none());
    if gone {
        let key = mailcrane_core::secrets::SecretKey::oauth_refresh_token(account_id);
        if secrets.delete(&key).is_err() {
            tracing::warn!(
                account = account_id,
                "couldn't delete a removed account's token"
            );
        }
        mailcrane_core::oauth::token_cache().forget(&scope, account_id);
        let provider = (how.provider)(&provider_id).filter(|p| p.revocation_endpoint.is_some());
        if let Some(provider) = provider {
            // As a removal does (#2437): counted as under way before the
            // check, and nothing revoked while another account or sign-in at
            // this provider may hold the grant.
            let revoking = mailcrane_core::oauth::Revoking::start(&provider);
            if stored_account_at(db_path, &provider_id, Some(account_id))
                || crate::oauth::sign_in_waiting(&provider)
            {
                tracing::info!(
                    account = account_id,
                    "removed account's token not revoked: grant may be in use"
                );
            } else {
                // Moved into the secret, not copied.
                let tokens = attached
                    .map(|mut t| Secret::from_string(std::mem::take(&mut *t)))
                    .into_iter()
                    .collect();
                drop(revoke_later(
                    Some(account_id),
                    provider,
                    tokens,
                    how,
                    Some(revoking),
                ));
            }
        }
        return Err(AddAccountError::SaveFailed);
    }
    // Signed in again: every scope may log in again (#766). Best effort: the
    // tokens are kept either way, and the next sign-in clears it (#867 review).
    let cleared = Store::open(db_path)
        .and_then(|store| store.clear_sign_in_needed(mailcrane_store::AccountId(account_id)));
    if cleared.is_err() {
        tracing::warn!(account = account_id, "couldn't clear the sign-out");
    }
    Ok(())
}

/// Saves a new password for a password account the server signed out
/// (#766), once it logs in to the account's own stored servers; then sync and
/// sending resume. The server and username stay as stored. A refusal keeps
/// the old password.
#[uniffi::export(async_runtime = "tokio")]
pub async fn update_password(
    db_path: String,
    account_id: i64,
    password: String,
) -> Result<(), AddAccountError> {
    crate::worker::on_worker_thread(move || async move {
        let secrets = secrets::secret_store_at(&db_path).map_err(|_| AddAccountError::NotReady)?;
        update_password_with(
            &db_path,
            secrets.as_ref(),
            account_id,
            password,
            &core::SetupOptions::default(),
        )
        .await
    })
    .await
    .unwrap_or(Err(AddAccountError::NotReady))
}

pub(crate) async fn update_password_with(
    db_path: &str,
    secrets: &dyn SecretStore,
    account_id: i64,
    password: String,
    options: &core::SetupOptions,
) -> Result<(), AddAccountError> {
    let password = Secret::from_string(password);
    let store = Store::open(db_path).map_err(|_| AddAccountError::SaveFailed)?;
    mailcrane_core::account::stored::update_password(
        &store,
        secrets,
        mailcrane_store::AccountId(account_id),
        &password,
        options,
    )
    .await
    .map_err(Into::into)
}

async fn add_with(
    db_path: &str,
    secrets: &dyn SecretStore,
    config: ManualAccountConfig,
    password: String,
    options: &core::SetupOptions,
) -> Result<i64, AddAccountError> {
    add_with_reporting(db_path, secrets, config, password, options)
        .await
        .map_err(|(error, _)| error)
}

/// [`add_with`], with the server's sanitised `[ALERT]` words beside a refusal.
async fn add_with_reporting(
    db_path: &str,
    secrets: &dyn SecretStore,
    config: ManualAccountConfig,
    password: String,
    options: &core::SetupOptions,
) -> Result<i64, (AddAccountError, Option<String>)> {
    let plain = |e: AddAccountError| (e, None);
    let config: core::ManualAccountConfig = config.into();
    let password = Secret::from_string(password);
    // A duplicate is refused before any server is contacted (#346). The
    // store is dropped before the await: it isn't `Sync`.
    {
        let store = Store::open(db_path).map_err(|_| plain(AddAccountError::SaveFailed))?;
        core::ensure_not_added(
            &store,
            core::IncomingServer::Imap(config.imap.host.trim()),
            config.username.trim(),
            config.email.trim(),
        )
        .map_err(|e| plain(e.into()))?;
    }
    core::check_account_reporting(&config, &password, options)
        .await
        .map_err(|refusal| (refusal.error.into(), refusal.server_message))?;
    // Opened only after the checks, so the future holds no `Store` (which is
    // not `Sync`) across an await.
    let store = Store::open(db_path).map_err(|_| plain(AddAccountError::SaveFailed))?;
    let id =
        core::save_account(&store, secrets, &config, &password).map_err(|e| plain(e.into()))?;
    Ok(id.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #1839: Sign in with Google asks this before the browser opens; it is
    /// the check the manual form and the save make, so the answers match.
    #[test]
    fn check_sender_name_refuses_what_a_save_refuses() {
        for bad in ["Ann \u{202E}moc", "Ann\u{200F}", "Ann\nBob"] {
            assert_eq!(
                check_sender_name(bad.into()),
                Some(FieldProblem::InvalidCharacters),
                "{bad:?}"
            );
            let mut form = config();
            form.display_name = bad.into();
            assert!(
                validate_manual_account(form)
                    .iter()
                    .any(|e| e.field == Field::DisplayName),
                "{bad:?}"
            );
        }
        for good in [
            "",
            "Ann",
            "\u{200B}",
            "\u{3164}",
            "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}",
            "\u{0645}\u{06CC}\u{200C}\u{062E}\u{0648}\u{0627}\u{0647}\u{0645}",
            "\u{200F}\u{05D3}",
        ] {
            assert_eq!(check_sender_name(good.into()), None, "{good:?}");
            let mut form = config();
            form.display_name = good.into();
            assert!(
                validate_manual_account(form)
                    .iter()
                    .all(|e| e.field != Field::DisplayName),
                "{good:?}"
            );
        }
    }

    /// Only a hang guard: a busy machine (a Gradle build, disk or memory
    /// pressure) can stall the fake servers for seconds, and a short limit
    /// would fail the test for that alone (#409, as in #362).
    const HANG_GUARD: std::time::Duration = std::time::Duration::from_secs(60);

    fn config() -> ManualAccountConfig {
        ManualAccountConfig {
            email: "alice@example.org".into(),
            display_name: String::new(),
            imap: ServerConfig {
                host: "imap.example.org".into(),
                port: 993,
                security: ConnectionSecurity::Tls,
            },
            smtp: ServerConfig {
                host: "smtp.example.org".into(),
                port: 587,
                security: ConnectionSecurity::StartTls,
            },
            username: "alice@example.org".into(),
        }
    }

    #[test]
    fn default_ports_cross_the_boundary() {
        assert_eq!(default_port(MailServer::Imap, ConnectionSecurity::Tls), 993);
        assert_eq!(
            default_port(MailServer::Imap, ConnectionSecurity::StartTls),
            143
        );
        assert_eq!(default_port(MailServer::Smtp, ConnectionSecurity::Tls), 465);
        assert_eq!(
            default_port(MailServer::Smtp, ConnectionSecurity::StartTls),
            587
        );
    }

    #[test]
    fn validation_errors_cross_the_boundary() {
        assert!(validate_manual_account(config()).is_empty());
        let mut bad = config();
        bad.imap.host = "imaps://imap.example.org".into();
        bad.smtp.port = 0;
        assert_eq!(
            validate_manual_account(bad),
            vec![
                FieldError {
                    field: Field::ImapHost,
                    problem: FieldProblem::HasScheme
                },
                FieldError {
                    field: Field::SmtpPort,
                    problem: FieldProblem::PortOutOfRange
                },
            ]
        );
    }

    #[test]
    fn core_errors_map_one_to_one() {
        assert_eq!(
            AddAccountError::from(core::AddAccountError::StartTlsNotOffered {
                server: core::Protocol::Smtp
            }),
            AddAccountError::StartTlsNotOffered {
                server: MailServer::Smtp
            }
        );
        assert_eq!(
            AddAccountError::from(core::AddAccountError::SaveFailed),
            AddAccountError::SaveFailed
        );
    }

    #[tokio::test]
    async fn adds_a_jmap_account_end_to_end() {
        use mailcrane_testkit::FakeJmap;
        let server = FakeJmap::builder()
            .user("ana@example.org", "app-password")
            .start()
            .await
            .expect("fake jmap");
        let secrets = mailcrane_testkit::MemorySecretStore::new();
        let dir = tempfile::tempdir().expect("temp dir");
        let db_path = dir.path().join("mailcrane.sqlite");
        let db_path = db_path.to_str().expect("utf-8 path");
        let options = mailcrane_core::account::jmap::JmapSetupOptions {
            timeout: HANG_GUARD,
            extra_roots: vec![server.root_cert_der().to_vec()],
        };
        let setup = JmapAccountSetup {
            email: "ana@example.org".into(),
            display_name: "Ana".into(),
            server: server.base_url(),
            username: "ana@example.org".into(),
        };

        let wrong = add_jmap_with(db_path, &secrets, setup.clone(), "nope".into(), &options).await;
        assert_eq!(
            wrong,
            Err(AddAccountError::AuthFailed {
                server: MailServer::Imap
            })
        );
        let empty = add_jmap_with(
            db_path,
            &secrets,
            JmapAccountSetup {
                server: String::new(),
                ..setup.clone()
            },
            "x".into(),
            &options,
        )
        .await;
        assert!(matches!(empty, Err(AddAccountError::Invalid { .. })));

        let id = add_jmap_with(db_path, &secrets, setup, "app-password".into(), &options)
            .await
            .expect("account added");
        let store = Store::open(db_path).expect("open");
        assert_eq!(
            store.list_accounts().expect("list").len(),
            1,
            "failed attempts saved nothing"
        );
        assert!(matches!(
            store.account_protocol(mailcrane_store::AccountId(id)),
            Ok(Some(mailcrane_store::Protocol::Jmap { .. }))
        ));
        assert_eq!(secrets.keys(), vec![format!("account/{id}/password")]);
    }

    /// Signs in through the fake token endpoint; returns the sign-in id and
    /// its access token.
    async fn signed_in(server: &mailcrane_testkit::FakeTokenEndpoint) -> (String, String) {
        let provider = crate::oauth::OAuthProviderConfig {
            id: "google".into(),
            authorization_endpoint: "https://auth.example.org/authorize".into(),
            token_endpoint: server.token_url(),
            client_id: "client-1".into(),
            scopes: vec!["https://mail.google.com/".into()],
            redirect_uri: "app.mailcrane:/oauth2redirect".into(),
            extra_auth_params: vec![],
        };
        let start =
            crate::oauth::oauth_begin(provider, Some("ann@gmail.com".into())).expect("begin");
        let url = url::Url::parse(&start.url).expect("url");
        let q: std::collections::HashMap<String, String> = url.query_pairs().into_owned().collect();
        let code = server.authorize(
            &q["code_challenge"],
            "app.mailcrane:/oauth2redirect",
            "client-1",
        );
        let redirect = format!(
            "app.mailcrane:/oauth2redirect?code={code}&state={}",
            q["state"]
        );
        let id = crate::oauth::complete_with(redirect, vec![server.root_cert_der().to_vec()])
            .await
            .expect("signed in");
        let token = crate::oauth::finished_access_token(&id)
            .expect("token")
            .to_string();
        (id, token)
    }

    #[tokio::test]
    async fn adds_an_oauth_account_end_to_end() {
        // M3-02: Sign in with Google, then both servers with XOAUTH2.
        use mailcrane_core::secrets::SecretKey;
        use mailcrane_testkit::{FakeImap, FakeSmtp, FakeTokenEndpoint};
        let tokens = FakeTokenEndpoint::start().await.expect("token endpoint");
        let (sign_in, token) = signed_in(&tokens).await;
        let imap = FakeImap::builder()
            .user("ann@gmail.com", "unused")
            .xoauth2_token(token.clone())
            .start()
            .await
            .expect("fake imap");
        let smtp = FakeSmtp::builder().start().await.expect("fake smtp");
        let secrets = mailcrane_testkit::MemorySecretStore::new();
        let dir = tempfile::tempdir().expect("temp dir");
        let db_path = dir.path().join("mailcrane.sqlite");
        let db_path = db_path.to_str().expect("utf-8 path");
        let mut config =
            mailcrane_core::oauth::providers::google::account_config("ann@gmail.com", "Ann");
        config.imap.host = "localhost".into();
        config.imap.port = u32::from(imap.addr().port());
        config.smtp.host = "localhost".into();
        config.smtp.port = u32::from(smtp.addr().port());
        let options = core::SetupOptions {
            timeout: HANG_GUARD,
            extra_root_certs: vec![imap.root_cert_der().to_vec(), smtp.root_cert_der().to_vec()],
        };

        // A sign-in that doesn't exist: nothing happens.
        assert_eq!(
            add_oauth_with(
                db_path,
                &secrets,
                "signin-nope",
                &config,
                "google",
                &options
            )
            .await,
            Err(AddAccountError::AuthFailed {
                server: MailServer::Imap
            })
        );

        let id = add_oauth_with(db_path, &secrets, &sign_in, &config, "google", &options)
            .await
            .expect("account added");
        let store = Store::open(db_path).expect("open");
        let account = mailcrane_store::AccountId(id);
        assert_eq!(
            store.oauth_provider(account).expect("read").as_deref(),
            Some("google")
        );
        // The refresh token is in secure storage; there is no password.
        assert_eq!(
            secrets.keys(),
            vec![SecretKey::oauth_refresh_token(id).as_str().to_owned()]
        );
        // Sync logs in with the cached access token.
        let credential =
            mailcrane_core::account::credentials::credential(&store, &secrets, account)
                .expect("credential");
        match credential {
            mailcrane_core::account::credentials::Credential::OAuth(t) => {
                assert_eq!(t.as_str(), token)
            }
            other => panic!("expected a token, got {other:?}"),
        }
        // The sign-in is used up.
        assert!(crate::oauth::finished_access_token(&sign_in).is_none());
    }

    #[tokio::test]
    async fn a_refused_token_saves_nothing() {
        use mailcrane_testkit::{FakeImap, FakeSmtp, FakeTokenEndpoint};
        let tokens = FakeTokenEndpoint::start().await.expect("token endpoint");
        let (sign_in, _) = signed_in(&tokens).await;
        let imap = FakeImap::builder()
            .user("ann@gmail.com", "unused")
            .xoauth2_token("some-other-token")
            .start()
            .await
            .expect("fake imap");
        let smtp = FakeSmtp::builder().start().await.expect("fake smtp");
        let secrets = mailcrane_testkit::MemorySecretStore::new();
        let dir = tempfile::tempdir().expect("temp dir");
        let db_path = dir.path().join("mailcrane.sqlite");
        let db_path = db_path.to_str().expect("utf-8 path");
        let mut config =
            mailcrane_core::oauth::providers::google::account_config("ann@gmail.com", "");
        config.imap.host = "localhost".into();
        config.imap.port = u32::from(imap.addr().port());
        config.smtp.host = "localhost".into();
        config.smtp.port = u32::from(smtp.addr().port());
        let options = core::SetupOptions {
            timeout: HANG_GUARD,
            extra_root_certs: vec![imap.root_cert_der().to_vec(), smtp.root_cert_der().to_vec()],
        };
        assert_eq!(
            add_oauth_with(db_path, &secrets, &sign_in, &config, "google", &options).await,
            Err(AddAccountError::AuthFailed {
                server: MailServer::Imap
            })
        );
        assert!(Store::open(db_path)
            .expect("open")
            .list_accounts()
            .expect("list")
            .is_empty());
        assert!(secrets.keys().is_empty());
    }

    #[tokio::test]
    async fn signing_in_again_keeps_the_same_account_and_only_with_its_own_login() {
        // #663: the provider refused the refresh token (deleted, as `access_token` does on
        // invalid_grant). Signing in again attaches new tokens to the same account id, keeping its
        // settings, and only after the new token logs in to that account's own server.
        use mailcrane_core::account::credentials::needs_sign_in;
        use mailcrane_core::secrets::SecretKey;
        use mailcrane_testkit::{FakeImap, FakeSmtp, FakeTokenEndpoint};
        let tokens = FakeTokenEndpoint::start().await.expect("token endpoint");
        let smtp = FakeSmtp::builder().start().await.expect("fake smtp");
        let secrets = mailcrane_testkit::MemorySecretStore::new();
        let dir = tempfile::tempdir().expect("temp dir");
        let db_path = dir.path().join("mailcrane.sqlite");
        let db_path = db_path.to_str().expect("utf-8 path");
        // An IMAP server that takes only `token`, and options trusting it.
        let imap_for = |token: String| async move {
            FakeImap::builder()
                .user("ann@gmail.com", "unused")
                .xoauth2_token(token)
                .start()
                .await
                .expect("fake imap")
        };
        let options = |imap: &FakeImap| core::SetupOptions {
            timeout: HANG_GUARD,
            extra_root_certs: vec![imap.root_cert_der().to_vec(), smtp.root_cert_der().to_vec()],
        };
        let point_at = |imap: &FakeImap| {
            rusqlite::Connection::open(db_path)
                .expect("open")
                .execute(
                    "UPDATE accounts SET imap_port = ?1",
                    [i64::from(imap.addr().port())],
                )
                .expect("port");
        };

        let (first, token) = signed_in(&tokens).await;
        let imap = imap_for(token).await;
        let mut config =
            mailcrane_core::oauth::providers::google::account_config("ann@gmail.com", "Ann");
        config.imap.host = "localhost".into();
        config.imap.port = u32::from(imap.addr().port());
        config.smtp.host = "localhost".into();
        config.smtp.port = u32::from(smtp.addr().port());
        let id = add_oauth_with(
            db_path,
            &secrets,
            &first,
            &config,
            "google",
            &options(&imap),
        )
        .await
        .expect("account added");
        let account = mailcrane_store::AccountId(id);
        Store::open(db_path)
            .expect("open")
            .set_signature(
                account,
                &mailcrane_store::SignatureSetting {
                    text: "Ann's signature".into(),
                    enabled: true,
                },
            )
            .expect("signature");
        secrets
            .delete(&SecretKey::oauth_refresh_token(id))
            .expect("revoked");
        let store = Store::open(db_path).expect("open");
        assert!(needs_sign_in(&store, &secrets, account).expect("read"));

        // A sign-in whose token this account's server refuses (another Google account) attaches
        // nothing.
        let (other, _) = signed_in(&tokens).await;
        let refusing = imap_for("someone-elses-token".into()).await;
        point_at(&refusing);
        assert_eq!(
            sign_in_again_with(db_path, &secrets, &other, id, &options(&refusing)).await,
            Err(AddAccountError::AuthFailed {
                server: MailServer::Imap
            })
        );
        assert!(needs_sign_in(&store, &secrets, account).expect("read"));

        // A name stored before setup refused bidi overrides (#1775) doesn't stop it: only the
        // login is checked.
        store
            .set_account_display_name(account, "Ann \u{202E}moc")
            .expect("old name");
        // The right account: new tokens, the same id, its settings kept.
        let (again, token) = signed_in(&tokens).await;
        let imap = imap_for(token).await;
        point_at(&imap);
        sign_in_again_with(db_path, &secrets, &again, id, &options(&imap))
            .await
            .expect("signed in again");
        assert!(!needs_sign_in(&store, &secrets, account).expect("read"));
        assert_eq!(
            secrets.keys(),
            vec![SecretKey::oauth_refresh_token(id).as_str().to_owned()]
        );
        let accounts = store.list_accounts().expect("list");
        assert_eq!(accounts.len(), 1);
        assert_eq!(accounts.first().map(|a| a.id), Some(account));
        assert_eq!(
            store
                .get_signature(account)
                .expect("read")
                .map(|s| s.text)
                .as_deref(),
            Some("Ann's signature")
        );
        // A password account has nothing to sign in again to.
        store.set_oauth_provider(account, None).expect("provider");
        let (late, _) = signed_in(&tokens).await;
        assert_eq!(
            sign_in_again_with(db_path, &secrets, &late, id, &options(&imap)).await,
            Err(AddAccountError::SaveFailed)
        );
    }

    #[tokio::test]
    async fn a_sign_in_for_another_address_leaves_the_accounts_secrets_as_they_were() {
        // #1453: with `oauth_attach` gone, signing in again is the only way to put a finished sign-in on an
        // existing account. A sign-in made for b@example.net can't log in to a@example.org's server, so it is
        // refused, and a's stored refresh token is the one it had before.
        use mailcrane_core::secrets::{Secret, SecretKey, SecretStore};
        use mailcrane_testkit::{FakeImap, FakeSmtp, FakeTokenEndpoint, MemorySecretStore};
        let tokens = FakeTokenEndpoint::start().await.expect("token endpoint");
        let smtp = FakeSmtp::builder().start().await.expect("fake smtp");
        // a's server takes only a's own token.
        let imap = FakeImap::builder()
            .user("a@example.org", "unused")
            .xoauth2_token("a-token")
            .start()
            .await
            .expect("fake imap");
        let dir = tempfile::tempdir().expect("temp dir");
        let db_path = dir.path().join("mail.db").to_string_lossy().into_owned();
        let id = {
            let store = Store::open(&db_path).expect("store");
            let id = store
                .insert_account(&mailcrane_store::NewAccount {
                    display_name: "A".into(),
                    email: "a@example.org".into(),
                    imap_host: "localhost".into(),
                    imap_port: imap.addr().port(),
                    imap_security: mailcrane_store::Security::Tls,
                    smtp_host: "localhost".into(),
                    smtp_port: smtp.addr().port(),
                    smtp_security: mailcrane_store::Security::Tls,
                    username: "a@example.org".into(),
                })
                .expect("account");
            assert!(store.set_oauth_provider(id, Some("google")).expect("oauth"));
            id.0
        };
        let secrets = MemorySecretStore::new();
        let key = SecretKey::oauth_refresh_token(id);
        secrets
            .put(&key, &Secret::from_string("a-refresh".into()))
            .expect("put");
        // Every key, and the one value an account has.
        let snapshot = |s: &MemorySecretStore| {
            let value = s.get(&key).expect("read").map(|v| v.expose().to_owned());
            (s.keys(), value)
        };
        let before = snapshot(&secrets);

        // b's sign-in: its token is b's, which a's server refuses.
        let (b_sign_in, b_token) = signed_in(&tokens).await;
        assert_ne!(b_token, "a-token");
        let options = core::SetupOptions {
            timeout: HANG_GUARD,
            extra_root_certs: vec![imap.root_cert_der().to_vec(), smtp.root_cert_der().to_vec()],
        };
        assert_eq!(
            sign_in_again_with(&db_path, &secrets, &b_sign_in, id, &options).await,
            Err(AddAccountError::AuthFailed {
                server: MailServer::Imap
            })
        );
        assert_eq!(snapshot(&secrets), before);
        assert_eq!(
            before,
            (vec![key.as_str().to_owned()], Some(b"a-refresh".to_vec()))
        );
        assert_eq!(
            mailcrane_core::oauth::token_cache().cached(&Store::scope_of(&db_path), id, 60),
            None,
            "b's access token isn't cached for a"
        );
    }

    #[tokio::test]
    async fn a_duplicate_is_refused_before_any_server_is_contacted() {
        // #346: the account is already in the database; its servers don't
        // exist, so reaching them would fail with CannotConnect instead.
        let secrets = mailcrane_testkit::MemorySecretStore::new();
        let dir = tempfile::tempdir().expect("temp dir");
        let db = dir.path().join("mail.db").to_string_lossy().into_owned();
        let core_config: core::ManualAccountConfig = config().into();
        let store = Store::open(&db).expect("store");
        core::save_account(
            &store,
            &secrets,
            &core_config,
            &Secret::from_string("pw".into()),
        )
        .expect("first");
        drop(store);
        let got = add_with(
            &db,
            &secrets,
            config(),
            "pw".into(),
            &core::SetupOptions::default(),
        )
        .await;
        assert_eq!(got, Err(AddAccountError::AlreadyAdded));
    }

    #[tokio::test]
    async fn a_signed_out_password_account_signs_in_again_with_a_checked_password() {
        // #867 review: a password account had no way to clear its sign-out. update_password checks the
        // new password against the account's own stored servers, then saves it and clears the state,
        // and mail that waited is due at once. A wrong one keeps the old secret and the state.
        use mailcrane_core::secrets::SecretKey;
        use mailcrane_testkit::{FakeImap, FakeSmtp};
        let imap = FakeImap::builder()
            .user("alice@example.org", "s3cret-value")
            .start()
            .await
            .expect("fake imap");
        let smtp = FakeSmtp::builder().start().await.expect("fake smtp");
        let secrets = mailcrane_testkit::MemorySecretStore::new();
        let dir = tempfile::tempdir().expect("temp dir");
        let db_path = dir.path().join("mailcrane.sqlite");
        let db_path = db_path.to_str().expect("utf-8 path");
        let mut config = config();
        config.imap = ServerConfig {
            host: "localhost".into(),
            port: u32::from(imap.starttls_addr().port()),
            security: ConnectionSecurity::StartTls,
        };
        config.smtp = ServerConfig {
            host: "localhost".into(),
            port: u32::from(smtp.addr().port()),
            security: ConnectionSecurity::Tls,
        };
        let options = core::SetupOptions {
            timeout: HANG_GUARD,
            extra_root_certs: vec![imap.root_cert_der().to_vec(), smtp.root_cert_der().to_vec()],
        };
        let id = add_with(db_path, &secrets, config, "s3cret-value".into(), &options)
            .await
            .expect("account added");
        let account = mailcrane_store::AccountId(id);
        let store = Store::open(db_path).expect("store");
        store
            .set_sign_in_needed(
                account,
                mailcrane_store::SignInScope::Receiving,
                mailcrane_store::SignInMethod::Password,
                1,
            )
            .expect("signed out");

        assert_eq!(
            update_password_with(db_path, &secrets, id, "wrong".into(), &options).await,
            Err(AddAccountError::AuthFailed {
                server: MailServer::Imap
            })
        );
        assert!(
            !store.sign_in_needed(account).expect("read").is_empty(),
            "still signed out"
        );

        update_password_with(db_path, &secrets, id, "s3cret-value".into(), &options)
            .await
            .expect("signed in again");
        assert!(store.sign_in_needed(account).expect("read").is_empty());
        let saved = secrets
            .get(&SecretKey::account_password(id))
            .expect("read")
            .expect("saved");
        assert_eq!(saved.expose(), b"s3cret-value");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn update_servers_moves_a_password_account_through_the_ffi() {
        // #1460: a port and security change with no password typed is
        // checked with the stored one and saved; a host change with no
        // password is refused before any connection, and changes nothing.
        use crate::sync::{CoreEvent, CoreEventListener, SyncEngine};
        use mailcrane_core::secrets::SecretKey;
        struct Quiet;
        impl CoreEventListener for Quiet {
            fn on_event(&self, _event: CoreEvent) {}
        }
        use mailcrane_testkit::{FakeImap, FakeSmtp};
        let imap = FakeImap::builder()
            .user("alice@example.org", "s3cret-value")
            .start()
            .await
            .expect("fake imap");
        let smtp = FakeSmtp::builder().start().await.expect("fake smtp");
        let secrets = mailcrane_testkit::MemorySecretStore::new();
        let dir = tempfile::tempdir().expect("temp dir");
        let db_path = dir.path().join("mailcrane.sqlite");
        let db_path = db_path.to_str().expect("utf-8 path");
        let mut config = config();
        config.imap = ServerConfig {
            host: "localhost".into(),
            port: u32::from(imap.starttls_addr().port()),
            security: ConnectionSecurity::StartTls,
        };
        config.smtp = ServerConfig {
            host: "localhost".into(),
            port: u32::from(smtp.addr().port()),
            security: ConnectionSecurity::Tls,
        };
        let options = core::SetupOptions {
            timeout: HANG_GUARD,
            extra_root_certs: vec![imap.root_cert_der().to_vec(), smtp.root_cert_der().to_vec()],
        };
        let smtp_config = config.smtp.clone();
        let id = add_with(db_path, &secrets, config, "s3cret-value".into(), &options)
            .await
            .expect("account added");
        let account = mailcrane_store::AccountId(id);
        let store = Store::open(db_path).expect("store");
        let engine = SyncEngine::new(db_path.to_owned(), std::sync::Arc::new(Quiet));
        // The fake servers run on this runtime's other worker meanwhile.
        let update = |imap, smtp| {
            tokio::task::block_in_place(|| {
                engine.update_account_servers_using(&secrets, id, imap, smtp, None, &options)
            })
        };
        let tls = ServerConfig {
            host: "localhost".into(),
            port: u32::from(imap.addr().port()),
            security: ConnectionSecurity::Tls,
        };

        update(tls.clone(), smtp_config.clone()).expect("moved to IMAP over TLS");
        let row = store.get_account(account).expect("read").expect("row");
        assert_eq!(
            (row.details.imap_port, row.details.imap_security),
            (imap.addr().port(), mailcrane_store::Security::Tls)
        );
        let saved = secrets
            .get(&SecretKey::account_password(id))
            .expect("read")
            .expect("kept");
        assert_eq!(saved.expose(), b"s3cret-value");

        let logins = imap.connections_accepted();
        let elsewhere = ServerConfig {
            host: "127.0.0.1".into(),
            ..tls.clone()
        };
        assert_eq!(
            update(elsewhere, smtp_config),
            Err(AddAccountError::Invalid {
                errors: vec![FieldError {
                    field: Field::Password,
                    problem: FieldProblem::Empty,
                }]
            })
        );
        assert_eq!(imap.connections_accepted(), logins, "no connection");
        let row = store.get_account(account).expect("read").expect("row");
        assert_eq!(row.details.imap_host, "localhost");
    }

    #[tokio::test]
    async fn a_refused_setup_reports_the_servers_alert_beside_the_error() {
        // #885: the outcome carries the error and the sanitised [ALERT] words apart;
        // Debug never prints the words.
        use mailcrane_testkit::{FakeImap, FakeSmtp, Fault};
        let imap = FakeImap::builder()
            .user("alice@example.org", "s3cret-value")
            .fault(Fault::RejectLoginWithAlert("Use an app password".into()))
            .start()
            .await
            .expect("fake imap");
        let smtp = FakeSmtp::builder().start().await.expect("fake smtp");
        let secrets = mailcrane_testkit::MemorySecretStore::new();
        let dir = tempfile::tempdir().expect("temp dir");
        let db_path = dir.path().join("mailcrane.sqlite");
        let db_path = db_path.to_str().expect("utf-8 path");
        let mut config = config();
        config.imap = ServerConfig {
            host: "localhost".into(),
            port: u32::from(imap.starttls_addr().port()),
            security: ConnectionSecurity::StartTls,
        };
        config.smtp = ServerConfig {
            host: "localhost".into(),
            port: u32::from(smtp.addr().port()),
            security: ConnectionSecurity::Tls,
        };
        let options = core::SetupOptions {
            timeout: HANG_GUARD,
            extra_root_certs: vec![imap.root_cert_der().to_vec(), smtp.root_cert_der().to_vec()],
        };
        let outcome = AddAccountOutcome::from_result(
            add_with_reporting(db_path, &secrets, config, "s3cret-value".into(), &options).await,
        );
        assert_eq!(outcome.account_id, None);
        assert_eq!(
            outcome.error,
            Some(AddAccountError::AuthFailed {
                server: MailServer::Imap
            })
        );
        assert_eq!(
            outcome.server_message.as_deref(),
            Some("Use an app password")
        );
        assert!(!format!("{outcome:?}").contains("app password"));
    }

    #[tokio::test]
    async fn adds_an_account_end_to_end() {
        use mailcrane_testkit::{FakeImap, FakeSmtp};
        let imap = FakeImap::builder()
            .user("alice@example.org", "s3cret-value")
            .start()
            .await
            .expect("fake imap");
        let smtp = FakeSmtp::builder().start().await.expect("fake smtp");
        let secrets = mailcrane_testkit::MemorySecretStore::new();
        let dir = tempfile::tempdir().expect("temp dir");
        let db_path = dir.path().join("mailcrane.sqlite");
        let db_path = db_path.to_str().expect("utf-8 path");

        let mut config = config();
        config.imap = ServerConfig {
            host: "localhost".into(),
            port: u32::from(imap.starttls_addr().port()),
            security: ConnectionSecurity::StartTls,
        };
        config.smtp = ServerConfig {
            host: "localhost".into(),
            port: u32::from(smtp.addr().port()),
            security: ConnectionSecurity::Tls,
        };
        let options = core::SetupOptions {
            timeout: HANG_GUARD,
            extra_root_certs: vec![imap.root_cert_der().to_vec(), smtp.root_cert_der().to_vec()],
        };

        let wrong = add_with(db_path, &secrets, config.clone(), "wrong".into(), &options).await;
        assert_eq!(
            wrong,
            Err(AddAccountError::AuthFailed {
                server: MailServer::Imap
            })
        );

        let id = add_with(db_path, &secrets, config, "s3cret-value".into(), &options)
            .await
            .expect("account added");
        let accounts = Store::open(db_path)
            .expect("open")
            .list_accounts()
            .expect("list");
        assert_eq!(accounts.len(), 1, "the failed attempt saved nothing");
        assert_eq!(accounts[0].id.0, id);
        assert_eq!(secrets.keys(), vec![format!("account/{id}/password")]);
    }
}

/// Why an account couldn't be removed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum RemoveAccountFailure {
    /// No such account.
    #[error("account not found")]
    NotFound,
    /// The secure storage or the database failed; nothing was removed from
    /// the database.
    #[error("storage failure")]
    Storage,
}

/// Removes an account (M4-01): its password and tokens from secure storage
/// first, then everything stored for it (folders, messages, drafts, outbox,
/// rules…, by the database's cascades), with the secret store given. Only
/// [`crate::sync::SyncEngine::remove_account`] calls it outside tests: the
/// engine stops the account's live updates and closes its connections
/// around it (#1452). A free export left that to the app, which never did.
pub(crate) fn remove_account_with(
    db_path: &str,
    secrets: &dyn SecretStore,
    account_id: i64,
) -> Result<(), RemoveAccountFailure> {
    let how = Revocation::default();
    remove_account_revoking(db_path, secrets, account_id, &how)?;
    // Sign-ins no account kept in time (#2428): with the row gone, this
    // account no longer counts as holding their grant. Here, not in
    // `remove_account_revoking`, whose `how` is quiet when the grant is
    // shared: a sweep that knows no provider would drop them unrevoked.
    drop(crate::oauth::revoke_expired(&how, &|p| {
        stored_account_at(db_path, p, None)
    }));
    Ok(())
}

/// The provider for a stored `accounts.oauth_provider` id, if known.
type ProviderById = Box<dyn Fn(&str) -> Option<mailcrane_core::oauth::OAuthProvider>>;

/// How removing an account revokes its OAuth refresh token (#1508).
pub(crate) struct Revocation {
    /// The provider for a stored `accounts.oauth_provider` id.
    pub(crate) provider: ProviderById,
    /// A test server's certificate.
    pub(crate) extra_roots: Vec<Vec<u8>>,
    pub(crate) timeout: std::time::Duration,
}

impl Default for Revocation {
    /// The providers Mailcrane knows, 5 seconds. Tests never reach a real
    /// provider (AGENTS.md §7): their accounts are stored as `google`, so
    /// under `cfg(test)` no provider is known here, and the tests that check
    /// revocation pass a fake one.
    fn default() -> Self {
        #[cfg(not(test))]
        let provider = mailcrane_core::oauth::providers::by_id;
        #[cfg(test)]
        let provider = |_: &str| None;
        Self {
            provider: Box::new(provider),
            extra_roots: Vec::new(),
            timeout: REVOKE_LIMIT,
        }
    }
}

impl Revocation {
    /// Revokes nothing: no provider is known.
    fn none() -> Self {
        Self {
            provider: Box::new(|_| None),
            extra_roots: Vec::new(),
            timeout: REVOKE_LIMIT,
        }
    }
}

/// Whether the database at `db_path` stores an account signing in at
/// `provider_id`, other than `except` (#2413 review, #2425): at Google it
/// may be the same user's, whose grant a revoke would end. Yes when it
/// can't tell, so that nothing is revoked.
fn stored_account_at(db_path: &str, provider_id: &str, except: Option<i64>) -> bool {
    let Ok(store) = Store::open(db_path) else {
        return true;
    };
    let Ok(accounts) = store.list_accounts() else {
        return true;
    };
    accounts
        .iter()
        .filter(|account| Some(account.id.0) != except)
        .any(|account| {
            store
                .oauth_provider(account.id)
                .map_or(true, |stored| stored.as_deref() == Some(provider_id))
        })
}

/// How long the revocation of a removed account's refresh token may take.
/// Removal never waits for it.
const REVOKE_LIMIT: std::time::Duration = std::time::Duration::from_secs(5);

/// [`remove_account_with`], revoking as `how` says. Returns the thread that
/// revokes the refresh token, if one was started: only tests wait for it.
pub(crate) fn remove_account_revoking(
    db_path: &str,
    secrets: &dyn SecretStore,
    account_id: i64,
    how: &Revocation,
) -> Result<Option<std::thread::JoinHandle<()>>, RemoveAccountFailure> {
    remove_account_hinted(db_path, secrets, account_id, how, false)
}

/// [`remove_account_revoking`], told by `shared_hint` that the grant is
/// shared when the caller found it so, and the access token in memory must
/// still be removed as shared (#2482 review). The removal quiets `how`
/// itself when the grant is shared.
fn remove_account_hinted(
    db_path: &str,
    secrets: &dyn SecretStore,
    account_id: i64,
    how: &Revocation,
    shared_hint: bool,
) -> Result<Option<std::thread::JoinHandle<()>>, RemoveAccountFailure> {
    let store = mailcrane_store::Store::open(db_path).map_err(|_| RemoveAccountFailure::Storage)?;
    let id = mailcrane_store::AccountId(account_id);
    if store
        .get_account(id)
        .map_err(|_| RemoveAccountFailure::Storage)?
        .is_none()
    {
        return Err(RemoveAccountFailure::NotFound);
    }
    // While its password is still there: stop the server pushing to this
    // phone for an account it no longer has (M4-27). Best effort; a
    // subscription the server isn't told about expires there.
    destroy_push_subscription(&store, id, None, PUSH_TEARDOWN_LIMIT);
    // Another account at this provider, or a sign-in at it, may be the same
    // user's, holding the same grant: Google ends the whole grant when any
    // of its refresh tokens is revoked, so then nothing is revoked and the
    // grant stays live (#2437). Counted as under way from before the check
    // and the token read until the revoke ends, so a sign-in that starts
    // meanwhile waits for it instead of getting a token it would end.
    let provider_id = store.oauth_provider(id).ok().flatten();
    let known = provider_id
        .as_deref()
        .and_then(|p| (how.provider)(p))
        .filter(|p| p.revocation_endpoint.is_some());
    let revoking = std::cell::Cell::new(known.as_ref().map(mailcrane_core::oauth::Revoking::start));
    let stored_shared = known.as_ref().is_some_and(|_| {
        provider_id
            .as_deref()
            .is_some_and(|p| stored_account_at(db_path, p, Some(account_id)))
    });
    let waiting_shared = known.as_ref().is_some_and(crate::oauth::sign_in_waiting);
    let shared = shared_hint || stored_shared || waiting_shared;
    // Shared only by a sign-in under way (#2525): nothing is revoked now,
    // but the token is kept in memory for a later sweep to revoke once
    // that sign-in is gone. Never when an account may hold the grant.
    let defer = shared && !stored_shared;
    let quiet = Revocation::none();
    let real_how = how;
    let how = if shared {
        tracing::info!(
            account = account_id,
            "removed account's token not revoked: grant may be in use"
        );
        &quiet
    } else {
        how
    };
    // From here a refresh or sign-in that finishes keeps nothing for this
    // account (#1508), and its access token (M3-02) goes from memory: this
    // database's only, never another's account with the same ID (#434).
    // Before the secrets are deleted, so a token written meanwhile is either
    // deleted below or dropped by `TokenCache::save`.
    let cache = mailcrane_core::oauth::token_cache();
    let scope = store.cache_scope().to_owned();
    cache.remove_account_sharing(&scope, account_id, shared);
    // After the tombstone, before anything is deleted: what revoking needs
    // (#1508). A refresh that kept its token before the tombstone left it
    // where this reads it; one that finishes after it keeps nothing, but
    // leaves its new token in memory for this removal (`tokens` below), or,
    // finishing after the removal, revokes it itself (#1881). Read before
    // the tombstone, a refresh finishing in between would rotate the token
    // read here away and keep the new one live at the provider.
    let (provider, read) =
        to_revoke(&store, secrets, id, how).map_or((None, None), |(p, t)| (Some(p), t));
    // What a deferred revoke needs, read as `to_revoke` does with the real
    // `how` (`how` is quiet when shared and finds nothing).
    let mut deferred = if defer {
        to_revoke(&store, secrets, id, real_how)
    } else {
        None
    };
    // The row is gone, deleted by another removal (a double tap) or some
    // other way: the last removal under way here takes what a refresh left
    // in memory and revokes it (#1881 review). The tombstone stays.
    let row_gone = |read: Option<Secret>| {
        let tokens = cache.removal_found_row_gone(&scope, account_id, read);
        // What a refresh left, for a later sweep when only a sign-in kept
        // this removal from revoking it (#2525).
        if let (true, Some(known), Some(provider_id)) = (defer, &known, &provider_id) {
            crate::oauth::defer_revoke(known, provider_id, &tokens);
        }
        if let Some(provider) = provider.clone() {
            // Not waited for: this removal reports `NotFound` or a failure.
            drop(revoke_later(
                Some(account_id),
                provider,
                tokens,
                how,
                revoking.take(),
            ));
        }
    };
    // A failed removal lifts the tombstone only while the row is still
    // there: another removal (a double tap) may have deleted it meanwhile.
    let failed = |read: Option<Secret>| {
        match store.get_account(id) {
            Ok(Some(_)) => cache.removal_failed(&scope, account_id),
            Ok(None) => row_gone(read),
            // Unknown: the tombstone stays, but this removal no longer
            // counts as under way, so another that fails lifts it.
            Err(_) => cache.removal_unsettled(&scope, account_id),
        }
        RemoveAccountFailure::Storage
    };
    if mailcrane_core::secrets::delete_account_secrets(secrets, account_id).is_err() {
        // The account stays, so it may keep tokens again.
        return Err(failed(read));
    }
    let tokens = match store.delete_account(id) {
        // Its messages' opened copies go from memory (#1514): this database's, all of them,
        // as the cache doesn't know which account a message was in.
        Ok(true) => {
            #[cfg(test)]
            ROW_DELETED.with(|hook| hook.borrow_mut().take().map(|run| run()));
            crate::opened_cache::forget_database(&scope);
            // Nor is a refresh token kept in memory (#1827) needed any
            // more: the newest one, if a refresh got one since the read
            // above, is revoked, and so is the one read (#1881).
            // A deferred revoke takes the stored token as the one read.
            let read = read.or_else(|| deferred.as_mut().and_then(|(_, t)| t.take()));
            cache.removal_succeeded(&scope, account_id, read)
        }
        // Already gone: the tombstone stays, and nothing is kept for it.
        Ok(false) => {
            row_gone(read);
            return Err(RemoveAccountFailure::NotFound);
        }
        Err(_) => return Err(failed(read)),
    };
    // A write that raced the first pass (a password update finishing its
    // check, #1416) is removed here. The row is gone, so a failure is only
    // logged: reporting it would invite a retry that gets `NotFound`.
    if mailcrane_core::secrets::delete_account_secrets(secrets, account_id).is_err() {
        tracing::warn!(
            account = account_id,
            "couldn't delete a removed account's secrets"
        );
    }
    // Its S/MIME keystore keys, found by alias prefix (#666). Best effort: logged by code, never
    // a failure of the removal, and the start-up sweep retries what's left.
    crate::smime_certs::delete_removed_account_keys(account_id);
    // Only once the local wipe succeeded: tell the provider (#1508), or
    // keep the tokens for a sweep when only a sign-in kept it from doing so
    // (#2525).
    if let (Some((deferred_provider, _)), Some(provider_id)) = (&deferred, &provider_id) {
        crate::oauth::defer_revoke(deferred_provider, provider_id, &tokens);
        return Ok(None);
    }
    Ok(provider.and_then(|provider| {
        revoke_later(Some(account_id), provider, tokens, how, revoking.take())
    }))
}

#[cfg(test)]
thread_local! {
    /// Run once, on this thread, right after a removal deleted the row and
    /// before it takes what a refresh left it: lets a test put another
    /// removal's end in that window (#1881 review).
    pub(crate) static ROW_DELETED: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

/// The provider and refresh token to revoke for `id`: only for a provider
/// Mailcrane knows that publishes an RFC 7009 endpoint. The token is the one
/// kept in memory if its write failed (#1827), as the provider may already
/// have taken back the stored one it replaced (#1872 review), otherwise the
/// stored one, if any: a refresh landing meanwhile may leave a newer one for
/// the removal to take when it succeeds (#1881), so the provider is returned
/// without a token too. A failed provider read revokes nothing.
fn to_revoke(
    store: &mailcrane_store::Store,
    secrets: &dyn SecretStore,
    id: mailcrane_store::AccountId,
    how: &Revocation,
) -> Option<(mailcrane_core::oauth::OAuthProvider, Option<Secret>)> {
    let stored = store.oauth_provider(id).ok().flatten()?;
    let provider = (how.provider)(&stored).filter(|p| p.revocation_endpoint.is_some())?;
    let unsaved =
        mailcrane_core::oauth::token_cache().unsaved_refresh_token(store.cache_scope(), id.0);
    let token = unsaved.or_else(|| {
        let key = mailcrane_core::secrets::SecretKey::oauth_refresh_token(id.0);
        secrets.get(&key).ok().flatten()
    });
    Some((provider, token))
}

/// Revokes `tokens` on a thread of its own, one after the other, each once
/// within `how.timeout` (RFC 7009 §2.1); the removal doesn't wait. Nothing
/// to revoke starts nothing. Failures are logged as an
/// error code only, never the token or the provider's answer. Best effort:
/// a refresh token rotated by a refresh still out is stale, and revoking it
/// may do nothing (RFC 7009 §2.2 answers 200 for an invalid token), though
/// Google revokes the whole grant for any of its refresh tokens. If the
/// process ends first, nothing is revoked: there is no retry queue.
/// `revoking`: the count the caller started before it checked whether the
/// grant is shared (#2437), held until the thread ends; `None` starts one.
/// `account_id`, for the log only: `None` for a sign-in no account kept
/// (#2414).
pub(crate) fn revoke_later(
    account_id: Option<i64>,
    provider: mailcrane_core::oauth::OAuthProvider,
    tokens: Vec<Secret>,
    how: &Revocation,
    revoking: Option<mailcrane_core::oauth::Revoking>,
) -> Option<std::thread::JoinHandle<()>> {
    if tokens.is_empty() {
        return None;
    }
    let roots = how.extra_roots.clone();
    let timeout = how.timeout;
    // Under way until the thread ends: a new sign-in at this provider waits
    // for it (#2413 review), or this revoke could end its grant.
    let revoking = revoking.unwrap_or_else(|| mailcrane_core::oauth::Revoking::start(&provider));
    let started = crate::worker::job_thread("mailcrane-revoke".into(), move || {
        let _revoking = revoking;
        for token in &tokens {
            revoke_now(account_id, &provider, token, &roots, timeout);
        }
    });
    match started {
        Ok(handle) => Some(handle),
        Err(_) => {
            tracing::info!(account = account_id, "refresh token not revoked: no thread");
            None
        }
    }
}

/// [`revoke_later`]'s work, on the calling thread.
fn revoke_now(
    account_id: Option<i64>,
    provider: &mailcrane_core::oauth::OAuthProvider,
    token: &Secret,
    roots: &[Vec<u8>],
    timeout: std::time::Duration,
) {
    let Ok(refresh) = std::str::from_utf8(token.expose()) else {
        return;
    };
    let Ok(runtime) = crate::sync::runtime() else {
        tracing::info!(
            account = account_id,
            "refresh token not revoked: no runtime"
        );
        return;
    };
    let done = runtime.block_on(mailcrane_core::oauth::revoke(
        provider, refresh, roots, timeout,
    ));
    match done {
        Ok(()) => tracing::info!(account = account_id, "refresh token revoked"),
        // The variant only: `OAuthError` never carries a token or server text.
        Err(e) => tracing::info!(account = account_id, error = ?e, "refresh token not revoked"),
    }
}

#[cfg(test)]
#[path = "account_removal_tests.rs"]
mod removal_tests;

/// How long removing an account waits for its server to drop the push
/// subscription. Best effort: a subscription the server isn't told about
/// expires there.
const PUSH_TEARDOWN_LIMIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Destroys the account's JMAP push subscription on its server, if it has
/// one, with `timeout` for each request; failures are only logged.
/// `extra_root` is a test server's certificate, and tests pass a longer
/// `timeout` than [`PUSH_TEARDOWN_LIMIT`] so a busy machine can't fail them
/// (#487).
pub(crate) fn destroy_push_subscription(
    store: &mailcrane_store::Store,
    id: mailcrane_store::AccountId,
    extra_root: Option<Vec<u8>>,
    timeout: std::time::Duration,
) {
    let Ok(Some(_)) = store.push_subscription(id) else {
        return;
    };
    let Ok(Some(mailcrane_store::Protocol::Jmap { session_url })) = store.account_protocol(id)
    else {
        return;
    };
    let Ok(auth) = crate::sync::jmap_auth(store, id) else {
        return;
    };
    let config = mailcrane_jmap::ClientConfig {
        timeout,
        extra_roots: extra_root.into_iter().collect(),
    };
    let Ok(runtime) = crate::sync::runtime() else {
        return;
    };
    let done = runtime.block_on(async {
        let session = mailcrane_jmap::discover(&session_url, &auth, &config).await?;
        mailcrane_core::sync::push::teardown(store, id, &session, &auth, &config).await
    });
    if let Err(e) = done {
        tracing::info!(account = id.0, kind = ?e.kind(), "push subscription left to expire");
    }
}
