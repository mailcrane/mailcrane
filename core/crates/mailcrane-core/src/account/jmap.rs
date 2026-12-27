//! Adding a JMAP account (M3-04): find and check its session, then save it.
//! Like IMAP setup, nothing is saved unless the server accepted the login.

use super::setup::{
    email_problem, name_has_invalid_characters, name_to_store, password_problem, AddAccountError,
    Field, FieldError, FieldProblem, Protocol,
};
use crate::secrets::{Secret, SecretKey, SecretStore};
use mailcrane_jmap::{Auth, ClientConfig, JmapError};
use mailcrane_store::{AccountId, NewAccount, Security, Store};
use std::time::Duration;

/// What the user typed for a JMAP account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JmapAccountConfig {
    pub email: String,
    pub display_name: String,
    /// A domain (`example.org`, for `https://example.org/.well-known/jmap`,
    /// RFC 8620 §2.2) or the session URL itself.
    pub server: String,
    pub username: String,
}

/// The start of Fastmail's API tokens (Settings, Privacy & Security, API
/// tokens): such a secret is tried as a Bearer token first (#1194). This
/// only orders the tries: one a server refuses is tried as a password too,
/// so the prefix never locks out another server's password. Not a
/// `ServerQuirk`: it changes no server behaviour we work around, only which
/// of two standard schemes is tried first.
const TOKEN_PREFIXES: &[&str] = &["fmu1-"];

/// Whether a JMAP secret looks like an API token rather than a password.
/// Spaces around a pasted token don't count (#1194 self-review).
pub fn looks_like_token(secret: &str) -> bool {
    let secret = secret.trim();
    TOKEN_PREFIXES.iter().any(|p| secret.starts_with(p))
}

/// One lock per account, held for reading while a JMAP request reads the
/// account's secret and how it signs in, and for writing while Update
/// password changes both (#1194 self-review): otherwise a sync could pair a
/// new token with the old password kind, be refused, and sign the account
/// out again. Keyed by account (#1854), so a swap on one account never holds
/// up another's reads. Both sides only read or write local storage under it,
/// never the network.
static SECRET_SWAPS: std::sync::Mutex<
    std::collections::BTreeMap<AccountId, std::sync::Arc<std::sync::RwLock<()>>>,
> = std::sync::Mutex::new(std::collections::BTreeMap::new());

/// `account`'s lock in [`SECRET_SWAPS`]. Locks no one holds are dropped on
/// the way, so the map only keeps those in use.
fn secret_swap(account: AccountId) -> std::sync::Arc<std::sync::RwLock<()>> {
    let mut locks = SECRET_SWAPS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    locks.retain(|_, lock| std::sync::Arc::strong_count(lock) > 1);
    std::sync::Arc::clone(locks.entry(account).or_default())
}

/// Runs `read`, which reads JMAP account `account`'s secret and its kind, so
/// that it sees both from before or both from after an Update password.
pub fn read_secret_and_kind<T>(account: AccountId, read: impl FnOnce() -> T) -> T {
    let lock = secret_swap(account);
    let _guard = lock
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    read()
}

/// Runs `swap`, which changes JMAP account `account`'s secret and its kind,
/// with no [`read_secret_and_kind`] for that account between its writes.
pub(crate) fn swap_secret_and_kind<T>(account: AccountId, swap: impl FnOnce() -> T) -> T {
    let lock = secret_swap(account);
    let _guard = lock
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    swap()
}

/// How a JMAP account signs in with its secret (#1194): an API token as a
/// Bearer token (RFC 6750 §2.1), trimmed, since a token has no spaces;
/// else the username and password as HTTP Basic (RFC 7617).
pub fn jmap_auth(username: &str, secret: &str, token: bool) -> Auth {
    if token {
        Auth::Bearer(secret.trim().to_owned())
    } else {
        Auth::Basic {
            username: username.trim().to_owned(),
            password: secret.to_owned(),
        }
    }
}

/// What [`check_jmap_account`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckedJmap {
    /// The session URL to save.
    pub session_url: String,
    /// The secret signed in as an API token (#1194), not as a password.
    pub signs_in_with_token: bool,
}

/// Options for the check; tests add their own root certificate.
#[derive(Debug, Clone)]
pub struct JmapSetupOptions {
    pub timeout: Duration,
    pub extra_roots: Vec<Vec<u8>>,
}

impl Default for JmapSetupOptions {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(30),
            extra_roots: Vec::new(),
        }
    }
}

/// Checks the form, then fetches the session with the credentials (which
/// proves the login works and the server offers mail). Returns the session
/// URL to save and how the secret signed in. Nothing is stored.
///
/// The user needn't know whether they typed a password or an API token
/// (#1194): a secret that looks like a token is sent as a Bearer token; any
/// other goes as Basic, and if the server refuses it while asking for a
/// Bearer token, the same secret is tried once as one, on the same URL and
/// under the same redirect rule (#1172).
pub async fn check_jmap_account(
    config: &JmapAccountConfig,
    password: &Secret,
    options: &JmapSetupOptions,
) -> Result<CheckedJmap, AddAccountError> {
    check_with(
        config,
        password,
        options,
        mailcrane_jmap::session::session_url,
    )
    .await
}

/// As [`check_jmap_account`], for an account's saved session URL: one
/// saved before setup refused a user name, password, query or fragment in
/// it (#2560, #2570 review) is read as sync reads it
/// ([`mailcrane_jmap::session::stored_session_url`]), so the account can
/// still take a new password.
pub(crate) async fn check_stored_jmap_account(
    config: &JmapAccountConfig,
    password: &Secret,
    options: &JmapSetupOptions,
) -> Result<CheckedJmap, AddAccountError> {
    check_with(
        config,
        password,
        options,
        mailcrane_jmap::session::stored_session_url,
    )
    .await
}

async fn check_with(
    config: &JmapAccountConfig,
    password: &Secret,
    options: &JmapSetupOptions,
    session_url: fn(&str) -> Result<url::Url, JmapError>,
) -> Result<CheckedJmap, AddAccountError> {
    let mut errors = Vec::new();
    if let Some(problem) = email_problem(&config.email) {
        errors.push(FieldError {
            field: Field::Email,
            problem,
        });
    }
    // The same sender-name check as IMAP setup and Your name (#1775).
    if name_has_invalid_characters(&config.display_name) {
        errors.push(FieldError {
            field: Field::DisplayName,
            problem: FieldProblem::InvalidCharacters,
        });
    }
    let server = config.server.trim();
    let url = session_url(server);
    if server.is_empty() {
        errors.push(FieldError {
            field: Field::ImapHost,
            problem: FieldProblem::Empty,
        });
    } else if url.is_err() {
        errors.push(FieldError {
            field: Field::ImapHost,
            problem: FieldProblem::InvalidCharacters,
        });
    }
    if config.username.trim().is_empty() {
        errors.push(FieldError {
            field: Field::Username,
            problem: FieldProblem::Empty,
        });
    }
    if let Some(problem) = password_problem(password) {
        errors.push(FieldError {
            field: Field::Password,
            problem,
        });
    }
    let password_text = std::str::from_utf8(password.expose()).map_err(|_| {
        AddAccountError::Invalid(vec![FieldError {
            field: Field::Password,
            problem: FieldProblem::InvalidCharacters,
        }])
    })?;
    if !errors.is_empty() {
        return Err(AddAccountError::Invalid(errors));
    }
    let url = url.map_err(|_| AddAccountError::CannotConnect {
        server: Protocol::Imap,
    })?;
    let client = ClientConfig {
        timeout: options.timeout,
        extra_roots: options.extra_roots.clone(),
    };
    let token = looks_like_token(password_text);
    let auth = jmap_auth(&config.username, password_text, token);
    let signs_in_with_token = match mailcrane_jmap::discover(url.as_str(), &auth, &client).await {
        Ok(_) => token,
        // Refused as a password by a server that takes only Bearer tokens:
        // tried once as a token. A server that takes passwords too gets no
        // second try, so a mistyped password costs one refused login, not
        // two, and never goes out as a token (#766, #1194 review).
        Err(JmapError::TokenRequired) => {
            let bearer = jmap_auth(&config.username, password_text, true);
            match mailcrane_jmap::discover(url.as_str(), &bearer, &client).await {
                Ok(_) => true,
                Err(JmapError::Unauthorized) => {
                    return Err(AddAccountError::TokenRequired {
                        server: Protocol::Imap,
                    })
                }
                Err(e) => return Err(map_error(e)),
            }
        }
        // A password that only looks like a token, on a server that takes
        // passwords: tried once as Basic. A server that takes only tokens
        // answers that with TokenRequired, which means the token was wrong.
        Err(JmapError::Unauthorized) if token => {
            let basic = jmap_auth(&config.username, password_text, false);
            match mailcrane_jmap::discover(url.as_str(), &basic, &client).await {
                Ok(_) => false,
                Err(JmapError::TokenRequired) => return Err(map_error(JmapError::Unauthorized)),
                Err(e) => return Err(map_error(e)),
            }
        }
        Err(e) => return Err(map_error(e)),
    };
    Ok(CheckedJmap {
        session_url: url.to_string(),
        signs_in_with_token,
    })
}

/// Saves a checked account: its details and how it signs in to the store,
/// the password or token only to `secrets`. If saving either fails, the
/// account row is removed.
pub fn save_jmap_account(
    store: &Store,
    secrets: &dyn SecretStore,
    config: &JmapAccountConfig,
    checked: &CheckedJmap,
    password: &Secret,
) -> Result<AccountId, AddAccountError> {
    let session_url = checked.session_url.as_str();
    let display_name = name_to_store(&config.display_name)?;
    // A JMAP account's IMAP/SMTP columns are unused (migration 0014).
    let account = NewAccount {
        display_name,
        email: config.email.trim().to_owned(),
        imap_host: String::new(),
        imap_port: 0,
        imap_security: Security::Tls,
        smtp_host: String::new(),
        smtp_port: 0,
        smtp_security: Security::Tls,
        username: config.username.trim().to_owned(),
    };
    super::setup::ensure_not_added(
        store,
        super::setup::IncomingServer::Jmap(session_url),
        &account.username,
        &account.email,
    )?;
    let id = store
        .insert_jmap_account(&account, session_url)
        .map_err(|_| AddAccountError::SaveFailed)?;
    if store
        .set_jmap_signs_in_with_token(id, checked.signs_in_with_token)
        .is_err()
        || secrets
            .put(&SecretKey::account_password(id.0), password)
            .is_err()
    {
        if store.delete_account(id).is_err() {
            tracing::warn!(
                account = id.0,
                "could not remove account after a failed save"
            );
        }
        return Err(AddAccountError::SaveFailed);
    }
    Ok(id)
}

/// JMAP errors as setup errors. The "incoming server" stands for the JMAP
/// server, which does both.
fn map_error(e: JmapError) -> AddAccountError {
    let server = Protocol::Imap;
    match e {
        JmapError::Unauthorized => AddAccountError::AuthFailed { server },
        JmapError::TokenRequired => AddAccountError::TokenRequired { server },
        JmapError::Forbidden => AddAccountError::AccountRefused { server },
        JmapError::Tls => AddAccountError::TlsFailure { server },
        JmapError::Timeout => AddAccountError::Timeout { server },
        _ => AddAccountError::CannotConnect { server },
    }
}
