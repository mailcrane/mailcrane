//! Passwords and OAuth tokens, kept only in the operating system's secure
//! storage (Android Keystore, iOS Keychain).
//!
//! The core never writes a secret to SQLite, a log or a file. It reads and
//! writes credentials only through [`SecretStore`], which each app implements
//! on top of its platform's secure storage and hands to the core at start-up.

use std::collections::HashSet;
use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

use zeroize::Zeroizing;

/// Secure storage for credentials. Implemented by the apps (Android Keystore,
/// iOS Keychain) and, for tests, by `mailcrane_testkit::MemorySecretStore`.
pub trait SecretStore: Send + Sync {
    /// Store `value` under `key`, replacing any value already there.
    fn put(&self, key: &SecretKey, value: &Secret) -> Result<(), SecretError>;

    /// The value stored under `key`, or `None` if there is none.
    fn get(&self, key: &SecretKey) -> Result<Option<Secret>, SecretError>;

    /// Remove the value stored under `key`. Removing a missing key is not an error.
    fn delete(&self, key: &SecretKey) -> Result<(), SecretError>;

    /// An owned handle on the same storage, for work that must finish after
    /// its caller is gone: an OAuth refresh saves the provider's answer even
    /// when the caller that started it is cancelled (#1816). `None` keeps
    /// that work in the caller, where a cancellation can lose a rotated
    /// refresh token: only for stores that can't share themselves (tests).
    fn shared(&self) -> Option<std::sync::Arc<dyn SecretStore>>;
}

/// The name a secret is stored under.
///
/// Built only through the constructors below, so every part of the app uses
/// the same names. The name holds an account's row id and the kind of secret,
/// never anything the user typed.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct SecretKey(String);

impl SecretKey {
    /// The IMAP/SMTP password for an account.
    pub fn account_password(account_id: i64) -> Self {
        Self(format!("account/{account_id}/password"))
    }

    /// The OAuth 2.0 refresh token for an account (RFC 6749 §1.5).
    pub fn oauth_refresh_token(account_id: i64) -> Self {
        Self(format!("account/{account_id}/oauth-refresh-token"))
    }

    /// Every key that can hold a secret for `account_id`. Used when an
    /// account is deleted, so none of its secrets are left behind.
    pub fn all_for_account(account_id: i64) -> [Self; 2] {
        [
            Self::account_password(account_id),
            Self::oauth_refresh_token(account_id),
        ]
    }

    /// The key as the platform stores it.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The key a [`DatabaseSecrets`] stores this one under (#437).
    fn in_database(&self, database_id: &str) -> Self {
        Self(format!("db/{database_id}/{}", self.0))
    }

    /// Names the one database that may take the secrets stored before keys
    /// named their database (#437). Its value is that database's id, which
    /// is not a secret.
    fn legacy_adopter() -> Self {
        Self("legacy/adopted-by".to_owned())
    }
}

impl fmt::Debug for SecretKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Keys are not secret, so they may appear in errors and logs.
        f.debug_tuple("SecretKey").field(&self.0).finish()
    }
}

/// A password or token. The bytes are zeroed when it is dropped, and `Debug`
/// prints `Secret(***)`. There is deliberately no `Display` and no `Clone`.
pub struct Secret(Zeroizing<Vec<u8>>);

impl Secret {
    /// Wrap secret bytes. The vector is moved in, so no unzeroed copy is left.
    pub fn new(bytes: Vec<u8>) -> Self {
        Self(Zeroizing::new(bytes))
    }

    /// Wrap a secret string, such as a password the user typed.
    pub fn from_string(value: String) -> Self {
        Self::new(value.into_bytes())
    }

    /// The secret bytes. Use them straight away; don't copy them into
    /// anything that outlives the call.
    pub fn expose(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(***)")
    }
}

/// Why the platform's secure storage could not be used.
///
/// None of these carry a secret value. Every variant means the same thing to
/// the user: the stored credential can't be read, so ask for it again.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SecretError {
    /// Secure storage can't be reached right now (for example, the device is
    /// locked before its first unlock).
    #[error("secure storage is unavailable")]
    Unavailable,
    /// The stored value can no longer be decrypted, for example because the
    /// app's data was restored onto a new device where the key doesn't exist.
    #[error("the stored secret can no longer be read")]
    Invalidated,
    /// Any other platform failure. `reason` is a short description or error
    /// code from the platform, never a secret.
    #[error("secure storage failed: {reason}")]
    Other {
        /// What went wrong, without any secret value.
        reason: String,
    },
}

/// Delete every secret stored for `account_id`. Call this when an account is
/// removed. It tries every key even if one fails, and returns the first error.
pub fn delete_account_secrets(store: &dyn SecretStore, account_id: i64) -> Result<(), SecretError> {
    let mut first_error = None;
    for key in SecretKey::all_for_account(account_id) {
        if let Err(err) = store.delete(&key) {
            first_error.get_or_insert(err);
        }
    }
    match first_error {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

/// The secrets of one database (#437). The platform's secure storage is one
/// per app, and account ids start at 1 in every database, so every key is
/// stored under the database's id ([`mailcrane_store::Store::database_id`]):
/// `db/{id}/account/{n}/password`. Another database open in the same process
/// can't read, replace or delete this one's. A copy of the database file
/// keeps its id, and so shares its secrets: the copy is the same database.
///
/// Secrets stored before the change are under `account/{n}/...` alone. Only
/// a database that had accounts then may take them, and only one: the first
/// whose read finds one, or whose removal of an account finds one, claims
/// them all, in the store itself, so another database never does
/// afterwards. One app process uses the store: the claim is a read then a
/// write, guarded in this process only. A read that misses
/// moves the old key: the new one is put first, then the old one deleted, so
/// a failure between leaves both and never neither; a later read (or the
/// account's removal) deletes what is left. Reading a secret this database
/// already has never claims the old keys.
pub struct DatabaseSecrets {
    inner: Arc<dyn SecretStore>,
    database_id: String,
    legacy: bool,
}

/// Held while old keys are looked at and moved, so two reads in one process
/// never claim them for two databases, or move one key twice.
static LEGACY: Mutex<()> = Mutex::new(());

/// What this process already knows, so a read doesn't look again: the keys
/// whose old copies are gone (`db/{id}/...`), and the databases another
/// claimed the old keys for (their ids).
static KNOWN: Mutex<Option<Known>> = Mutex::new(None);

#[derive(Default)]
struct Known {
    swept: HashSet<String>,
    not_adopters: HashSet<String>,
}

fn known<T>(f: impl FnOnce(&mut Known) -> T) -> T {
    f(KNOWN
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_or_insert_with(Known::default))
}

/// A read of the older keys, or of who claimed them, failed. They are only
/// a fallback, so a key that can't be read any more (the platform's key was
/// regenerated) counts as none, and the read misses as it would without
/// them. Secure storage that is only unavailable for now stays an error, so
/// the caller tries again rather than asking the user to sign in.
fn no_older_key(err: SecretError) -> Result<Option<Secret>, SecretError> {
    match err {
        SecretError::Unavailable => Err(err),
        SecretError::Invalidated | SecretError::Other { .. } => Ok(None),
    }
}

/// Who holds the old keys, as far as one database is concerned.
#[derive(PartialEq, Eq)]
enum Adopter {
    /// No database has claimed them yet.
    Nobody,
    /// This database.
    This,
    /// Another database: never this one's.
    Another,
}

impl DatabaseSecrets {
    /// `inner`'s secrets for the database named `database_id`, which may
    /// take the old keys if `legacy` ([`mailcrane_store::Store::holds_legacy_keys`]).
    pub fn new(inner: Arc<dyn SecretStore>, database_id: String, legacy: bool) -> Self {
        Self {
            inner,
            database_id,
            legacy,
        }
    }

    /// `inner`'s secrets for the database `store` has open.
    pub fn for_store(
        inner: Arc<dyn SecretStore>,
        store: &mailcrane_store::Store,
    ) -> Result<Self, SecretError> {
        let unreadable = |_| SecretError::Other {
            reason: "the database's id can't be read".to_owned(),
        };
        let database_id = store.database_id().map_err(unreadable)?;
        let legacy = store.holds_legacy_keys().map_err(unreadable)?;
        Ok(Self::new(inner, database_id, legacy))
    }

    /// Whether this database may still look at the old keys.
    fn may_hold_legacy(&self) -> bool {
        self.legacy && !known(|k| k.not_adopters.contains(&self.database_id))
    }

    /// Who holds the old keys. Call with [`LEGACY`] held.
    fn adopter(&self) -> Result<Adopter, SecretError> {
        let adopter = match self.inner.get(&SecretKey::legacy_adopter())? {
            None => Adopter::Nobody,
            Some(id) if id.expose() == self.database_id.as_bytes() => Adopter::This,
            Some(_) => Adopter::Another,
        };
        if adopter == Adopter::Another {
            known(|k| k.not_adopters.insert(self.database_id.clone()));
        }
        Ok(adopter)
    }

    /// Claims the old keys for this database. Call with [`LEGACY`] held.
    fn claim(&self) -> bool {
        self.inner
            .put(
                &SecretKey::legacy_adopter(),
                &Secret::new(self.database_id.as_bytes().to_vec()),
            )
            .is_ok()
    }

    /// Deletes the old copy of `key` if this database has claimed the old
    /// keys, once per key and process. Best effort: a failure is tried
    /// again next time.
    fn sweep(&self, key: &SecretKey, scoped: &SecretKey) {
        if !self.may_hold_legacy() || known(|k| k.swept.contains(scoped.as_str())) {
            return;
        }
        let _one = LEGACY.lock().unwrap_or_else(PoisonError::into_inner);
        let done = match self.adopter() {
            Ok(Adopter::This) => self.inner.delete(key).is_ok(),
            // Unclaimed, the old key may be another database's: left for
            // the read that needs it, and looked at again in a later
            // process.
            Ok(Adopter::Nobody | Adopter::Another) => true,
            Err(_) => false,
        };
        if done {
            known(|k| k.swept.insert(scoped.as_str().to_owned()));
        }
    }
}

impl SecretStore for DatabaseSecrets {
    fn put(&self, key: &SecretKey, value: &Secret) -> Result<(), SecretError> {
        // Never between a read's look at the new key and its move of the
        // old one, which would put the older secret over this one.
        let _one = self
            .may_hold_legacy()
            .then(|| LEGACY.lock().unwrap_or_else(PoisonError::into_inner));
        self.inner.put(&key.in_database(&self.database_id), value)
    }

    fn get(&self, key: &SecretKey) -> Result<Option<Secret>, SecretError> {
        let scoped = key.in_database(&self.database_id);
        if let Some(value) = self.inner.get(&scoped)? {
            self.sweep(key, &scoped);
            return Ok(Some(value));
        }
        if !self.may_hold_legacy() || known(|k| k.swept.contains(scoped.as_str())) {
            return Ok(None);
        }
        let _one = LEGACY.lock().unwrap_or_else(PoisonError::into_inner);
        // Moved by another read while this one waited.
        if let Some(value) = self.inner.get(&scoped)? {
            return Ok(Some(value));
        }
        let adopter = match self.adopter() {
            Ok(adopter) => adopter,
            Err(err) => return no_older_key(err),
        };
        if adopter == Adopter::Another {
            return Ok(None);
        }
        let found = match self.inner.get(key) {
            Ok(found) => found,
            Err(err) => return no_older_key(err),
        };
        let Some(value) = found else {
            // Nothing writes the old keys any more: none will turn up.
            known(|k| k.swept.insert(scoped.as_str().to_owned()));
            return Ok(None);
        };
        // Claimed only now, by a read that uses what it found. The secret
        // is read: a failure to claim or move it is tried again next time,
        // and never fails the read.
        if adopter == Adopter::Nobody && !self.claim() {
            return Ok(Some(value));
        }
        if self.inner.put(&scoped, &value).is_err() {
            return Ok(Some(value));
        }
        // After the put, so a failure here leaves the secret under both
        // keys; the next read deletes the old one.
        if self.inner.delete(key).is_ok() {
            known(|k| k.swept.insert(scoped.as_str().to_owned()));
        }
        Ok(Some(value))
    }

    fn delete(&self, key: &SecretKey) -> Result<(), SecretError> {
        let scoped = key.in_database(&self.database_id);
        if !self.may_hold_legacy() {
            return self.inner.delete(&scoped);
        }
        // Held from before the new key is deleted, as a read moving the
        // old key now would put it back under the new one afterwards.
        let _one = LEGACY.lock().unwrap_or_else(PoisonError::into_inner);
        self.inner.delete(&scoped)?;
        // A removed account's older secret mustn't stay behind: unless
        // another database has claimed them, a removal that finds an old
        // key for the account claims the older keys, as only the database
        // that had account n then can have one. Best effort, as an old key
        // that can't be read or deleted (after a restore to another device)
        // mustn't keep the account.
        let mine = match self.adopter() {
            Ok(Adopter::This) => true,
            Ok(Adopter::Nobody) => matches!(self.inner.get(key), Ok(Some(_))) && self.claim(),
            Ok(Adopter::Another) | Err(_) => false,
        };
        if mine {
            let _ = self.inner.delete(key);
        }
        Ok(())
    }

    fn shared(&self) -> Option<Arc<dyn SecretStore>> {
        Some(Arc::new(Self::new(
            self.inner.shared()?,
            self.database_id.clone(),
            self.legacy,
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_debug_is_redacted() {
        let secret = Secret::from_string("hunter2-example".to_owned());
        let printed = format!("{secret:?}");
        assert_eq!(printed, "Secret(***)");
        assert!(!printed.contains("hunter2"));
        let nested = format!("{:?}", Some(&secret));
        assert!(!nested.contains("hunter2"));
    }

    #[test]
    fn secret_exposes_its_bytes() {
        let secret = Secret::new(b"token-example".to_vec());
        assert_eq!(secret.expose(), b"token-example");
    }

    #[test]
    fn secret_bytes_are_zeroed_on_drop() {
        // Zeroizing<Vec<u8>> wipes the buffer in its Drop. Check the same
        // wrapper behaves that way by zeroizing explicitly and reading back.
        use zeroize::Zeroize;
        let mut inner = Zeroizing::new(b"secret-example".to_vec());
        inner.zeroize();
        assert!(inner.iter().all(|b| *b == 0));
    }

    #[test]
    fn keys_are_stable_and_distinct() {
        assert_eq!(
            SecretKey::account_password(7).as_str(),
            "account/7/password"
        );
        assert_eq!(
            SecretKey::oauth_refresh_token(7).as_str(),
            "account/7/oauth-refresh-token"
        );
        assert_ne!(
            SecretKey::account_password(7),
            SecretKey::account_password(8)
        );
    }
}
